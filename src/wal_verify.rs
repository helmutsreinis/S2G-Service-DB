//! A proof belongs to one open store and one verified pair of manifests.
//! Only observed appends by the WAL owner may extend a verified prefix.
use super::*;
use blob_refs::{Builder, Id, Stamp};
use std::sync::Weak;

#[derive(Default)]
pub(in crate::storage) struct Watch(Option<(Weak<()>, Stamp, Instant)>);
const MAX_IDLE: Duration = Duration::from_secs(30);
pub(super) type Ticket = (Arc<()>, Stamp);

impl Watch {
    pub(super) fn capture(&mut self, file: &File, bytes: u64) -> Option<Ticket> {
        let stamp = Stamp::read(file).filter(|s| s.len == bytes)?;
        let token = self
            .0
            .as_ref()
            .filter(|(_, s, time)| *s == stamp && time.elapsed() < MAX_IDLE)
            .and_then(|(w, _, _)| w.upgrade())
            .unwrap_or_default();
        self.0 = Some((Arc::downgrade(&token), stamp.clone(), Instant::now()));
        Some((token, stamp))
    }

    // No metadata calls on the ordinary commit path without a live sweep.
    pub(in crate::storage) fn before_append(&mut self, f: &File) {
        if let Some((weak, stamp, time)) = &self.0
            && (weak.strong_count() == 0
                || time.elapsed() >= MAX_IDLE
                || Stamp::read(f).as_ref() != Some(stamp))
        {
            self.0 = None;
        }
    }

    pub(in crate::storage) fn after_sync(&mut self, file: &File, bytes: u64) {
        if let Some((weak, _, time)) = self.0.take() {
            self.0 = Stamp::read(file)
                .filter(|s| s.len == bytes)
                .map(|s| (weak, s, time));
        }
    }
}

pub(super) struct Proof {
    stamp: Stamp,
    owner: Option<Arc<()>>,
    seq: u64,
    footer: [u8; 8],
    ids: Box<[Id]>,
}

pub(super) struct LogCheck<'a> {
    pub head: Option<(u64, u64)>,
    pub ticket: Option<&'a Ticket>,
    pub cut: u64,
    pub prior: Option<Proof>,
    pub budget: usize,
}

impl LogCheck<'_> {
    pub fn verify(
        self,
        dir: &Path,
        m: &Marker,
        io: &mut Verify,
        sweep: &mut Sweep,
    ) -> Result<Option<Proof>> {
        let path = dir.join(format!("{}.wal", m.stem));
        let len = regular(&path)?.ok_or_else(|| invalid("missing retained WAL"))?;
        let limit = self.head.map_or(len, |h| h.0);
        if limit < 8 || limit > len {
            fail!("truncated retained WAL")
        }
        let mut file = File::open(path)?;
        let start = io.stats.verified_bytes;
        let stamp = Stamp::read(&file).filter(|s| {
            s.len == limit
                && (self.head.is_none() || self.ticket.is_some_and(|(_, seen)| seen == s))
        });
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        if &magic != MAGIC {
            fail!("invalid retained WAL")
        }
        io.account(8);
        let mut offset = 8;
        let mut footer = magic;
        let mut seq = m.seq;
        let mut ids = Vec::new();
        if let Some(old) = self.prior {
            let valid = stamp
                .as_ref()
                .is_some_and(|now| match (&old.owner, self.ticket) {
                    (Some(token), Some((current, _))) => {
                        Arc::ptr_eq(token, current)
                            && old.stamp.len <= limit
                            && self.head.is_some_and(|(_, end)| old.seq <= end)
                    }
                    (None, None) if self.head.is_none() => &old.stamp == now,
                    _ => false,
                });
            if valid {
                offset = old.stamp.len;
                seq = old.seq;
                if offset > 8 {
                    file.seek(SeekFrom::Start(offset - 8))?;
                    file.read_exact(&mut footer)?;
                    if footer != old.footer {
                        fail!("changed retained WAL boundary")
                    }
                    io.account(8);
                }
                io.stats.wal_hits += 1;
                io.stats.wal_skipped_bytes += offset.saturating_sub(16);
                sweep.mark_summary(&old.ids);
                ids = old.ids.into_vec();
            } else {
                io.stats.wal_fallbacks += 1;
            }
        }
        if stamp.is_some() && self.budget >= 512 + ids.len() * size_of::<Id>() {
            sweep.builder = Some(Builder::for_log(self.budget, ids));
        }
        // Never allow buffered reads past the committed cut, even while
        // another writer is appending a frame or waiting for its sync.
        let mut remaining = limit - offset;
        let mut reader = BufReader::new((&mut file).take(remaining));
        while remaining > 0 {
            let mut h = [0; 20];
            // A crash during mirrored append may leave an incomplete frame
            // beyond the durable cut on the older WAL. Never trim that file,
            // reuse a proof for it or excuse a missing frame through the cut.
            if remaining < 20 && self.head.is_none() && seq >= self.cut {
                let n = remaining as usize;
                reader.read_exact(&mut h[..n])?;
                let next = seq
                    .checked_add(1)
                    .ok_or_else(|| invalid("sequence overflow"))?;
                let k = n.saturating_sub(8).min(8);
                if h[..n.min(4)] != b"TX01"[..n.min(4)]
                    || h[8..8 + k] != next.to_le_bytes()[..k]
                    || n >= 8 && number(&h[4..8])? as usize > MAX
                    || n > 16 && h[16..n] != crc32fast::hash(&h[..16]).to_le_bytes()[..n - 16]
                {
                    fail!("invalid retained WAL tail")
                }
                io.account(n);
                sweep.builder.take();
                break;
            }
            reader.read_exact(&mut h)?;
            let size = number(&h[4..8])? as usize;
            seq = seq
                .checked_add(1)
                .ok_or_else(|| invalid("sequence overflow"))?;
            if &h[..4] != b"TX01"
                || number(&h[16..])? != crc32fast::hash(&h[..16])
                || h[8..16] != seq.to_le_bytes()
                || size > MAX
            {
                fail!("invalid retained WAL frame")
            }
            if remaining < size as u64 + 28 {
                if self.head.is_some() || seq <= self.cut {
                    fail!("truncated retained WAL frame")
                }
                seq -= 1;
                io.account(20);
                sweep.builder.take();
                break;
            }
            sweep.boundary();
            io.account(28);
            io.stats.wal_frames += 1;
            let mut left = size;
            let mut crc = crc32fast::Hasher::new();
            while left > 0 {
                let n = left.min(io.buf.len());
                reader.read_exact(&mut io.buf[..n])?;
                crc.update(&io.buf[..n]);
                sweep.mark(&io.buf[..n]);
                io.account(n);
                left -= n;
            }
            reader.read_exact(&mut footer)?;
            if &footer[4..] != b"DONE" || number(&footer[..4])? != crc.finalize() {
                fail!("retained WAL checksum mismatch")
            }
            remaining -= size as u64 + 28;
        }
        if self.head.is_some_and(|h| h.1 != seq) || seq < self.cut {
            fail!("retained WAL sequence mismatch")
        }
        io.stats.wal_verified_bytes += io.stats.verified_bytes - start;
        if let (Some(builder), Some(stamp)) = (sweep.builder.take(), stamp)
            && Stamp::read(&file).as_ref() == Some(&stamp)
        {
            let ids = builder.finish_log();
            io.stats.wal_summary_bytes += 512 + size_of_val(&*ids);
            return Ok(Some(Proof {
                stamp,
                owner: self.ticket.map(|(t, _)| t.clone()),
                seq,
                footer,
                ids,
            }));
        }
        if self.budget > 0 {
            io.stats.wal_fallbacks += 1;
        }
        Ok(None)
    }
}

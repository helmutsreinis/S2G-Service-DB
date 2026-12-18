//! Online retirement operates only on files named by generated manifests.
//! Rotation is excluded for the pass. Ordinary commits can extend the head
//! log after we capture its immutable prefix.
use super::*;
use crate::model::invalid;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::BufReader,
};

const BATCH: usize = 64;

struct Marker {
    seq: u64,
    stem: String,
    digest: String,
    format: String,
    bytes: u64,
}
fn marker_path(dir: &Path, seq: u64, retired: bool) -> PathBuf {
    dir.join(format!(
        "gen-{seq:020}.{}",
        if retired { "retired" } else { "active" }
    ))
}
fn regular(path: &Path) -> Result<Option<u64>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some(m.len())),
        Ok(_) => fail!("expected regular generation file"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn marker(dir: &Path, seq: u64, retired: bool, expected: Option<&str>) -> Result<Marker> {
    let path = marker_path(dir, seq, retired);
    let bytes = regular(&path)?
        .filter(|n| *n <= 256)
        .ok_or_else(|| invalid("missing or oversized manifest"))?;
    let text = fs::read_to_string(path)?;
    if expected.is_some_and(|e| e != text) {
        fail!("active generation changed")
    }
    let parts = text.split_whitespace().collect::<Vec<_>>();
    let [version, stem, hash] = parts.as_slice() else {
        fail!("invalid retirement manifest")
    };
    if !matches!(*version, "PC01" | "PC02" | "PC03" | "PC04")
        || generation(stem)? != seq
        || hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        fail!("invalid generation identity")
    }
    Ok(Marker {
        seq,
        stem: stem.to_string(),
        digest: hash.to_string(),
        format: version.to_string(),
        bytes,
    })
}

#[derive(Deserialize)]
struct Identity {
    seq: u64,
}
#[derive(Deserialize)]
struct Dependencies {
    depth: u8,
    parents: BTreeMap<String, Parent>,
}
#[derive(Deserialize)]
struct Parent {
    digest: String,
    end: u64,
}

// Parse only the generation identity and direct dependency map. Avoid
// constructing duplicate row directories, change histories or indexes.
fn protect(dir: &Path, m: &Marker, keep: &mut BTreeSet<String>) -> Result<()> {
    let path = dir.join(format!("{}.seg", m.stem));
    let bytes = regular(&path)?.ok_or_else(|| invalid("missing retained segment"))?;
    let mut f = checkpoint::checked_file(&path, &m.digest)?;
    keep.insert(m.stem.clone());
    if m.format != "PC04" {
        fail!("reclamation requires two PC04 checkpoints")
    }
    f.seek(SeekFrom::End(-12))?;
    let mut tail = [0; 12];
    f.read_exact(&mut tail)?;
    let len = u64::from_le_bytes(
        tail[..8]
            .try_into()
            .map_err(|_| invalid("catalog length"))?,
    );
    if &tail[8..] != b"PC04" || len > 256 << 20 || len > bytes.saturating_sub(12) {
        fail!("invalid retained segment")
    }
    f.seek(SeekFrom::Start(bytes - 12 - len))?;
    let (state, layout): (Identity, Dependencies) =
        serde_json::from_reader(BufReader::new(f.take(len)))?;
    if state.seq != m.seq
        || layout.depth > crate::pages::MAX_DEPTH
        || layout.parents.len() > layout.depth as usize
    {
        fail!("invalid retained layout")
    }
    for (stem, parent) in layout.parents {
        if generation(&stem)? >= m.seq {
            fail!("invalid retained dependency")
        }
        let path = dir.join(format!("{stem}.seg"));
        if regular(&path)?.is_none_or(|n| n < parent.end) {
            fail!("missing retained dependency")
        }
        checkpoint::checked_file(&path, &parent.digest)?;
        keep.insert(stem);
    }
    Ok(())
}

// The active WAL can grow during verification. Read exactly the captured
// prefix. Verify the prior generation up to its own recorded file length.
fn verify_log(dir: &Path, m: &Marker, head: Option<(u64, u64)>, cut: u64) -> Result<()> {
    let path = dir.join(format!("{}.wal", m.stem));
    let len = regular(&path)?.ok_or_else(|| invalid("missing retained WAL"))?;
    let limit = head.map_or(len, |h| h.0);
    if limit < 8 || limit > len {
        fail!("truncated retained WAL")
    }
    let mut reader = BufReader::new(File::open(path)?.take(limit));
    let mut magic = [0; 8];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        fail!("invalid retained WAL")
    }
    let mut remaining = limit - 8;
    let mut seq = m.seq;
    let mut buf = vec![0; checkpoint::CHUNK];
    while remaining > 0 {
        let mut h = [0; 20];
        reader.read_exact(&mut h)?;
        let size = number(&h[4..8])? as usize;
        seq = seq
            .checked_add(1)
            .ok_or_else(|| invalid("sequence overflow"))?;
        if &h[..4] != b"TX01"
            || number(&h[16..])? != crc32fast::hash(&h[..16])
            || h[8..16] != seq.to_le_bytes()
            || size > MAX
            || remaining < size as u64 + 28
        {
            fail!("invalid retained WAL frame")
        }
        let mut left = size;
        let mut crc = crc32fast::Hasher::new();
        while left > 0 {
            let n = left.min(buf.len());
            reader.read_exact(&mut buf[..n])?;
            crc.update(&buf[..n]);
            left -= n;
        }
        let mut tail = [0; 8];
        reader.read_exact(&mut tail)?;
        if &tail[4..] != b"DONE" || number(&tail[..4])? != crc.finalize() {
            fail!("retained WAL checksum mismatch")
        }
        remaining -= size as u64 + 28;
    }
    if head.is_some_and(|h| h.1 != seq) || seq < cut {
        fail!("retained WAL sequence mismatch")
    }
    Ok(())
}

pub(crate) struct Reclaim {
    head: Option<String>,
    bytes: u64,
    seq: u64,
}
impl Reclaim {
    pub fn capture(log: &Log) -> Result<Self> {
        if log.poisoned {
            return Err(Error::Unknown);
        }
        Ok(Self {
            head: log.head.clone(),
            bytes: log.bytes,
            seq: log.seq,
        })
    }
    pub fn run(
        self,
        dir: &Path,
        pinned: &BTreeSet<String>,
        apply: bool,
        authorize: impl Fn() -> Result<()>,
        after_mark: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        // Bound planning memory. Remaining active manifests have lower
        // sequences and therefore cannot depend on the selected newer files.
        let mut roots = BTreeSet::new();
        let mut more = false;
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(id) = name
                .strip_prefix("gen-")
                .and_then(|v| v.strip_suffix(".active"))
            else {
                continue;
            };
            if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
                fail!("invalid manifest name")
            }
            roots.insert(
                id.parse::<u64>()
                    .map_err(|_| invalid("manifest sequence"))?,
            );
            if roots.len() > BATCH + 2 {
                roots.pop_first();
                more = true;
            }
        }
        let Some(latest) = roots.pop_last() else {
            if self.head.is_some() {
                fail!("active manifest missing")
            }
            return Ok(empty(apply));
        };
        let expected = self
            .head
            .as_deref()
            .ok_or_else(|| invalid("unexpected active manifest"))?;
        let current = marker(dir, latest, false, Some(expected))?;
        let Some(previous) = roots.pop_last() else {
            return Ok(empty(apply));
        };
        let prior = marker(dir, previous, false, None)?;
        let mut keep = BTreeSet::new();
        protect(dir, &current, &mut keep)?;
        protect(dir, &prior, &mut keep)?;
        verify_log(dir, &current, Some((self.bytes, self.seq)), latest)?;
        verify_log(dir, &prior, None, latest)?;
        let floor = if more {
            *roots.first().ok_or(Error::Unknown)?
        } else {
            0
        };
        let mut old = Vec::new();
        for seq in roots {
            let m = marker(dir, seq, false, None)?;
            if regular(&marker_path(dir, seq, true))?.is_some() {
                fail!("ambiguous retired generation")
            }
            if regular(&dir.join(format!("{}.seg", m.stem)))?.is_none()
                || regular(&dir.join(format!("{}.wal", m.stem)))?.is_none()
            {
                fail!("incomplete generation")
            }
            old.push(m);
        }
        // First remove recovery visibility. No data file can be removed
        // before publication of the two newer generations and this barrier.
        if apply {
            authorize()?;
            for m in &old {
                fs::rename(
                    marker_path(dir, m.seq, false),
                    marker_path(dir, m.seq, true),
                )?;
            }
            sync_dir(dir)?;
            after_mark()?;
        }
        let mut count = Counts::default();
        if !apply {
            for m in &old {
                count.visit(dir, m, &keep, pinned, false)?;
            }
        }
        // Resume interrupted passes. A retired marker stays until both
        // associated files have gone. Unknown or orphan names are untouched.
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("gen-"))
                .and_then(|s| s.strip_suffix(".retired"))
            else {
                continue;
            };
            if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let seq = id
                .parse::<u64>()
                .map_err(|_| invalid("retirement sequence"))?;
            if seq < floor || seq >= previous {
                continue;
            }
            if regular(&marker_path(dir, seq, false))?.is_some() {
                fail!("generation remains active")
            }
            let m = marker(dir, seq, true, None)?;
            if apply {
                authorize()?;
            }
            count.visit(dir, &m, &keep, pinned, apply)?;
        }
        if apply {
            sync_dir(dir)?;
        }
        Ok(
            json!({"applied":apply,"latest":latest,"previous":previous,"more":more,
            "retiring":old.len(),"eligible_bytes":count.bytes,"eligible_files":count.files,
            "removed_bytes":if apply{count.bytes}else{0},
            "pinned_bytes":count.pinned,"dependency_bytes":count.dependencies}),
        )
    }
}

fn empty(apply: bool) -> Value {
    json!({"applied":apply,"more":false,"retiring":0,"eligible_bytes":0,"eligible_files":0,"removed_bytes":0,"pinned_bytes":0,"dependency_bytes":0})
}
#[derive(Default)]
struct Counts {
    bytes: u64,
    files: u64,
    pinned: u64,
    dependencies: u64,
}
impl Counts {
    fn visit(
        &mut self,
        dir: &Path,
        m: &Marker,
        keep: &BTreeSet<String>,
        pinned: &BTreeSet<String>,
        apply: bool,
    ) -> Result<()> {
        let seg = dir.join(format!("{}.seg", m.stem));
        let wal = dir.join(format!("{}.wal", m.stem));
        let s = regular(&seg)?;
        let w = regular(&wal)?;
        let total = m.bytes + s.unwrap_or(0) + w.unwrap_or(0);
        if keep.contains(&m.stem) {
            self.dependencies += total;
            return Ok(());
        }
        if pinned.contains(&m.stem) {
            self.pinned += total;
            return Ok(());
        }
        if s.is_some() {
            checkpoint::checked_file(&seg, &m.digest)?;
        }
        if w.is_some() {
            let mut magic = [0; 8];
            File::open(&wal)?.read_exact(&mut magic)?;
            if &magic != MAGIC {
                fail!("invalid retired WAL")
            }
        }
        self.bytes += total;
        self.files += 1 + u64::from(w.is_some()) + u64::from(s.is_some());
        if apply {
            if w.is_some() {
                fs::remove_file(wal)?;
            }
            if s.is_some() {
                fs::remove_file(seg)?;
            }
            sync_dir(dir)?;
            fs::remove_file(marker_path(dir, m.seq, true))?;
        }
        Ok(())
    }
}

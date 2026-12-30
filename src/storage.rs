#[path = "checkpoint.rs"]
mod checkpoint;
#[cfg(feature = "decoder-checks")]
pub use checkpoint::check_segment;
#[path = "reclaim.rs"]
mod reclaim;
#[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
#[path = "wal_space.rs"]
mod wal_space;
pub(crate) use checkpoint::{CHUNK, Checkpoint, CheckpointStats};
pub use reclaim::ReclaimOptions;
pub(crate) use reclaim::{BlobWriter, Blobs, Reclaim};

use crate::{
    Error, Result,
    commit::{WriteStats, nanos},
    fail,
};
use std::time::Instant;

#[cfg(test)]
#[derive(Clone)]
pub(crate) enum Fault {
    MirrorSync,
    PartialFrame,
    SyncError,
    AfterSync,
    CancelAfterSync(crate::Statement),
    BeforeManifest,
    ManifestDirectory,
    AfterManifest,
    ContinuationFull,
    ExitBeforeManifest,
    ExitAfterManifest,
    ExitAfterRename,
}
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"PULSE01\0";
pub(crate) const SPLIT_MIN: usize = 4096;
pub(crate) const MAX: usize = 16 << 20;
pub(crate) struct Log {
    pub head: Option<String>,
    pub cut: u64,
    owner: Option<File>,
    #[cfg(target_os = "linux")]
    opener: u32,
    pub readonly: bool,
    wal: File,
    #[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
    space: wal_space::Reservation,
    // Both recovery paths must contain every acknowledged publication-window write.
    pub(crate) mirror: Option<File>,
    pub(crate) last_sync_us: u64,
    watch: reclaim::Watch,
    pub checkpoint_stats: CheckpointStats,
    pub dir: PathBuf,
    pub seq: u64,
    pub bytes: u64,
    pub poisoned: bool,
    pub writes: WriteStats,
    pub buffer: Vec<u8>,
    #[cfg(test)]
    pub fault: Option<Fault>,
}
// Parse a complete generated file stem before using it as a relative path.
// PC18 adds a view catalog. Stores without views retain their prior encoding.
const FORMATS: [&str; 18] = [
    "PC01", "PC02", "PC03", "PC04", "PC05", "PC06", "PC07", "PC08", "PC09", "PC10", "PC11", "PC12",
    "PC13", "PC14", "PC15", "PC16", "PC17", "PC18",
];
fn generation(name: &str) -> Result<u64> {
    let bad = || Error::Invalid("invalid generation name".into());
    let (seq, nonce) = name
        .strip_prefix("gen-")
        .and_then(|s| s.split_once('-'))
        .ok_or_else(bad)?;
    if seq.len() != 20
        || !seq.bytes().all(|c| c.is_ascii_digit())
        || nonce.len() != 16
        || !nonce.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(bad());
    }
    seq.parse().map_err(|_| bad())
}
fn number(b: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.try_into().map_err(|_| Error::Invalid("frame".into()))?,
    ))
}
// On Linux an inherited descriptor can outlive close() in this process
// until another thread's fork/exec completes. Release the original lock
// explicitly at final Log teardown, never from a forked copy.
#[cfg(target_os = "linux")]
impl Drop for Log {
    fn drop(&mut self) {
        if self.opener == std::process::id() {
            let _ = self.owner.as_ref().unwrap_or(&self.wal).unlock();
        }
    }
}

impl Log {
    pub(crate) fn finish(&mut self) -> Result<()> {
        if self.poisoned {
            return Err(Error::Unknown);
        }
        if !self.readonly {
            self.wal.sync_all()?;
        }
        Ok(())
    }
    pub fn open(path: &Path, create: bool) -> Result<Self> {
        Self::access(path, create, false)
    }
    pub fn access(path: &Path, create: bool, readonly: bool) -> Result<Self> {
        if create {
            fs::create_dir(path)?;
        }
        let mut wal = OpenOptions::new()
            .read(true)
            .write(!readonly)
            .create_new(create)
            .open(path.join("pulse.wal"))?;
        match wal.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => fail!("directory locked"),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        if create {
            wal.write_all(MAGIC)?;
            wal.sync_all()?;
            sync_created_store(path, sync_dir)?;
        }
        let mut magic = [0u8; 8];
        wal.rewind()?;
        wal.read_exact(&mut magic)?;
        if &magic != MAGIC {
            fail!("unknown database format")
        }
        let bytes = wal.metadata()?.len();
        Ok(Self {
            head: None,
            cut: 0,
            owner: None,
            #[cfg(target_os = "linux")]
            opener: std::process::id(),
            readonly,
            wal,
            #[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
            space: Default::default(),
            mirror: None,
            last_sync_us: 0,
            watch: Default::default(),
            checkpoint_stats: CheckpointStats::default(),
            dir: path.into(),
            seq: 0,
            bytes,
            poisoned: false,
            writes: WriteStats::default(),
            buffer: Vec::new(),
            #[cfg(test)]
            fault: None,
        })
    }
    fn activate(&mut self, wal: File, seq: u64) -> Result<()> {
        let bytes = wal.metadata()?.len();
        let old = std::mem::replace(&mut self.wal, wal);
        if self.owner.is_none() {
            self.owner = Some(old);
        }
        self.seq = seq;
        self.bytes = bytes;
        #[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
        {
            self.space = Default::default();
        }
        self.watch = Default::default();
        Ok(())
    }
    pub fn load_checkpoint(
        &mut self,
        pool: std::sync::Arc<crate::pool::Pool>,
    ) -> Result<crate::model::State> {
        let mut last = None;
        for file in fs::read_dir(&self.dir)? {
            let file = file?.file_name();
            let n = file.to_string_lossy();
            if let Some(seq) = n
                .strip_prefix("gen-")
                .and_then(|v| v.strip_suffix(".active"))
            {
                let seq = seq
                    .parse::<u64>()
                    .map_err(|_| Error::Invalid("manifest name".into()))?;
                if n != format!("gen-{seq:020}.active") {
                    fail!("noncanonical manifest name")
                }
                last = Some(last.unwrap_or(0u64).max(seq));
            }
        }
        let Some(seq) = last else {
            return Ok(crate::model::State {
                pool,
                ..Default::default()
            });
        };
        let mut manifest = String::new();
        // Never replay or repair the WAL behind an ambiguous publication.
        let active = self.dir.join(format!("gen-{seq:020}.active"));
        let metadata = active.symlink_metadata()?;
        let retired = active.with_extension("retired");
        if !metadata.is_file()
            || metadata.len() > 256
            || !matches!(retired.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            fail!("invalid or ambiguous active manifest")
        }
        File::open(active)?
            .take(256)
            .read_to_string(&mut manifest)?;
        let pieces: Vec<_> = manifest.split_whitespace().collect();
        if pieces.len() != 3 || !FORMATS.contains(&pieces[0]) || generation(pieces[1])? != seq {
            fail!("invalid manifest")
        }
        let prefix = pieces[1];
        let state = checkpoint::read_segment(
            &self.dir.join(format!("{prefix}.seg")),
            pieces[2],
            pieces[0],
            pool,
        )?;
        if !matches!(
            pieces[0],
            "PC03"
                | "PC04"
                | "PC05"
                | "PC06"
                | "PC07"
                | "PC08"
                | "PC09"
                | "PC10"
                | "PC11"
                | "PC12"
                | "PC13"
                | "PC14"
                | "PC15"
                | "PC16"
                | "PC17"
                | "PC18"
        ) && state.manifest_version() != pieces[0]
        {
            fail!("checkpoint version mismatch")
        }
        if state.seq != seq {
            fail!("checkpoint sequence mismatch")
        }
        let mut wal = OpenOptions::new()
            .read(true)
            .write(!self.readonly)
            .open(self.dir.join(format!("{prefix}.wal")))?;
        let mut magic = [0; 8];
        wal.read_exact(&mut magic)?;
        if &magic != MAGIC {
            fail!("invalid generation WAL")
        }
        self.activate(wal, seq)?;
        self.cut = seq;
        self.head = Some(manifest);
        Ok(state)
    }
    // A previous process may have exited after writing a complete frame or
    // moving a manifest but before flushing it. Receipt retries can return
    // success without another append. Make all recovered successes durable
    // before exposing them or discarding any private generation.
    pub fn seal_recovery(&self) -> Result<()> {
        self.wal.sync_all()?;
        #[cfg(windows)]
        if self.head.is_some() {
            OpenOptions::new()
                .write(true)
                .open(self.dir.join(format!("gen-{:020}.active", self.cut)))?
                .sync_all()?;
        }
        sync_dir(&self.dir)
    }
    pub fn replay<T: DeserializeOwned>(
        &mut self,
        apply: impl FnMut(T, u64) -> Result<()>,
    ) -> Result<()> {
        self.replay_inner(false, apply, None).map(|_| ())
    }

    pub fn replay_with_progress<T: DeserializeOwned>(
        &mut self,
        apply: impl FnMut(T, u64) -> Result<()>,
        notify: &mut dyn FnMut(crate::OpenProgress) -> Result<()>,
    ) -> Result<()> {
        let start = self.seq;
        let checkpoint = self.head.is_some();
        let total = self.bytes.saturating_sub(8);
        let mut report = |pos: u64, seq: u64| {
            notify(crate::OpenProgress::Replay {
                bytes: pos.saturating_sub(8),
                total,
                frames: seq - start,
                checkpoint,
            })
        };
        report(8, start)?;
        let mut last = std::time::Instant::now();
        self.replay_inner(
            false,
            apply,
            Some(&mut |pos, seq| {
                if last.elapsed().as_millis() >= 125 {
                    report(pos, seq)?;
                    last = std::time::Instant::now();
                }
                Ok(())
            }),
        )?;
        report(self.bytes, self.seq)
    }

    // Explicit offline salvage only. Never change the physical length or
    // teach normal recovery to interpret zero padding as a valid WAL.
    pub fn replay_for_recovery<T: DeserializeOwned>(
        &mut self,
        apply: impl FnMut(T, u64) -> Result<()>,
    ) -> Result<u64> {
        if !self.readonly {
            fail!("recovery requires a read-only source")
        }
        self.replay_inner(true, apply, None)
    }

    fn zero_suffix(&mut self, pos: u64) -> Result<u64> {
        self.wal.seek(SeekFrom::Start(pos))?;
        let mut buf = [0; 8192];
        let mut remaining = self.bytes - pos;
        while remaining != 0 {
            let n = remaining.min(buf.len() as u64) as usize;
            self.wal.read_exact(&mut buf[..n])?;
            if buf[..n].iter().any(|&v| v != 0) {
                fail!("nonzero data in damaged WAL suffix at {pos}")
            }
            remaining -= n as u64;
        }
        if self.wal.metadata()?.len() != self.bytes {
            fail!("WAL changed during recovery")
        }
        Ok(self.bytes - pos)
    }

    fn replay_inner<T: DeserializeOwned>(
        &mut self,
        recover: bool,
        mut apply: impl FnMut(T, u64) -> Result<()>,
        mut report: Option<&mut dyn FnMut(u64, u64) -> Result<()>>,
    ) -> Result<u64> {
        let mut pos = 8;
        while pos < self.bytes {
            if self.bytes - pos < 20 {
                if recover {
                    return self.zero_suffix(pos);
                }
                break;
            }
            let mut h = [0; 20];
            self.wal.read_exact(&mut h)?;
            if recover && h == [0; 20] {
                return self.zero_suffix(pos);
            }
            if &h[..4] != b"TX01" || number(&h[16..])? != crc32fast::hash(&h[..16]) {
                fail!("invalid frame header at {pos}")
            }
            let len = number(&h[4..8])? as usize;
            if len > MAX || h[8..16] != (self.seq + 1).to_le_bytes() {
                fail!("invalid length or sequence at {pos}")
            }
            if self.bytes - pos < 28 + len as u64 {
                break;
            }
            let mut body = vec![0; len];
            self.wal.read_exact(&mut body)?;
            let mut tail = [0u8; 8];
            self.wal.read_exact(&mut tail)?;
            if &tail[4..] != b"DONE" || number(&tail[..4])? != crc32fast::hash(&body) {
                fail!("checksum or footer mismatch at {pos}")
            }
            self.seq += 1;
            apply(serde_json::from_slice(&body)?, self.seq)?;
            pos += 28 + len as u64;
            if let Some(notify) = &mut report {
                notify(pos, self.seq)?;
            }
        }
        if pos < self.bytes {
            if self.readonly {
                fail!("incomplete log tail at {pos}")
            }
            let mut evidence = OpenOptions::new().create_new(true).write(true).open(
                self.dir
                    .join(format!("tail-{pos}-{:016x}.bin", rand::random::<u64>())),
            )?;
            self.wal.seek(SeekFrom::Start(pos))?;
            std::io::copy(&mut self.wal, &mut evidence)?;
            evidence.sync_all()?;
            sync_dir(&self.dir)?;
            self.wal.set_len(pos)?;
            self.wal.sync_all()?;
            self.bytes = pos;
        }
        self.wal.seek(SeekFrom::End(0))?;
        Ok(0)
    }
    pub fn commit(&mut self, changes: &impl Serialize) -> Result<u64> {
        let mut frame = std::mem::take(&mut self.buffer);
        frame.clear();
        let seq = self.seq + 1;
        let result =
            Self::encode_into(&mut frame, seq, changes).and_then(|_| self.append(&frame, seq));
        if frame.capacity() <= 1 << 20 {
            self.buffer = frame;
        }
        let (append, sync) = result?;
        self.writes.direct_sync_histogram.observe(sync);
        self.writes.direct_commits += 1;
        self.writes.direct_append_ns += append;
        self.writes.direct_sync_ns += sync;
        Ok(self.seq)
    }
    // Append directly into a group buffer, restoring its last complete boundary
    // on every encoding failure. The byte format is unchanged.
    pub fn encode_into(frame: &mut Vec<u8>, seq: u64, changes: &impl Serialize) -> Result<()> {
        let start = frame.len();
        frame.resize(start + 20, 0);
        let body = frame.len();
        if let Err(e) = serde_json::to_writer(&mut *frame, changes) {
            frame.truncate(start);
            return Err(e.into());
        }
        let len = frame.len() - body;
        if len > MAX {
            frame.truncate(start);
            fail!("transaction too large")
        }
        let header = &mut frame[start..body];
        header[..4].copy_from_slice(b"TX01");
        header[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        header[8..16].copy_from_slice(&seq.to_le_bytes());
        let crc = crc32fast::hash(&header[..16]);
        header[16..].copy_from_slice(&crc.to_le_bytes());
        let crc = crc32fast::hash(&frame[body..]);
        frame.extend(crc.to_le_bytes());
        frame.extend(b"DONE");
        Ok(())
    }
    pub fn append(&mut self, frame: &[u8], seq: u64) -> Result<(u64, u64)> {
        if self.poisoned || self.readonly {
            return Err(Error::Unknown);
        }
        self.poisoned = true;
        self.watch.before_append(&self.wal);
        let begin = Instant::now();
        #[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
        self.space.prepare(&self.wal, self.bytes, frame.len())?;
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::PartialFrame)) {
            self.wal.write_all(&frame[..frame.len() - 1])?;
            return Err(Error::Unknown);
        }
        self.wal.write_all(frame).map_err(|_| Error::Unknown)?;
        if let Some(other) = &mut self.mirror {
            other.write_all(frame).map_err(|_| Error::Unknown)?;
        }
        let append = nanos(begin.elapsed());
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::SyncError)) {
            return Err(Error::Unknown);
        }
        let begin = Instant::now();
        // The WAL name and initial contents already passed full barriers.
        // Linux fdatasync also persists the new length required for replay.
        #[cfg(all(target_os = "linux", feature = "linux-wal-reserve"))]
        self.wal.sync_data().map_err(|_| Error::Unknown)?;
        #[cfg(not(all(target_os = "linux", feature = "linux-wal-reserve")))]
        self.wal.sync_all().map_err(|_| Error::Unknown)?;
        if let Some(other) = &self.mirror {
            #[cfg(test)]
            if matches!(self.fault, Some(Fault::MirrorSync)) {
                return Err(Error::Unknown);
            }
            other.sync_data().map_err(|_| Error::Unknown)?;
            self.writes.mirrored_flushes += 1;
        }
        let sync = nanos(begin.elapsed());
        self.last_sync_us = sync / 1000;
        #[cfg(test)]
        if let Some(Fault::CancelAfterSync(s)) = &self.fault {
            assert!(!s.cancel(), "late cancellation won after sync");
        }
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::AfterSync)) {
            return Err(Error::Unknown);
        }
        self.seq = seq;
        self.bytes += frame.len() as u64;
        self.watch.after_sync(&self.wal, self.bytes);
        self.poisoned = false;
        Ok((append, sync))
    }
}
// A new store (including a backup) adds one name to each directory.
// Persist pulse.wal inside the store, then the store in its existing parent.
fn sync_created_store(path: &Path, mut sync: impl FnMut(&Path) -> Result<()>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    sync(path)?;
    sync(parent)
}

#[cfg(unix)]
pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}
#[cfg(windows)]
pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    pulsedb_winfs::sync_dir(path)?;
    Ok(())
}
#[cfg(not(any(unix, windows)))]
pub(crate) fn sync_dir(_: &Path) -> Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into())
}

// All callers flush the contents before publication and sync the directory
// before making the new name authoritative. Never overwrite an existing name.
pub(crate) fn publish_file(temp: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // keep clears FILE_ATTRIBUTE_TEMPORARY. Re-arm cleanup of the
        // original name only until the no-replace move succeeds.
        let (file, source) = temp.keep().map_err(|e| e.error)?;
        let mut guard = tempfile::TempPath::try_from_path(source)?;
        pulsedb_winfs::rename_new(&guard, path)?;
        guard.disable_cleanup(true);
        file.sync_all()?;
    }
    #[cfg(not(windows))]
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn digest(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
pub fn save_blob(dir: &Path, data: &[u8]) -> Result<String> {
    stage_blob(dir, data, None)
}
pub fn stage_blob(dir: &Path, data: &[u8], writer: Option<&BlobWriter>) -> Result<String> {
    if data.len() > MAX {
        fail!("payload too large")
    }
    let id = digest(data);
    if let Some(writer) = writer {
        writer.touch(&id)?;
    }
    let path = dir.join(&id);
    if path.exists() {
        verify_payload(dir, &id)?;
        return Ok(id);
    }
    let watch = writer.and_then(|w| w.watch(dir));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    publish_file(tmp, &path)?;
    if let Some(watch) = watch {
        watch.installed(dir);
    }
    if writer.is_none() {
        sync_dir(dir)?;
    }
    Ok(id)
}
pub fn verify_payload(dir: &Path, id: &str) -> Result<()> {
    let mut f = open_payload(dir, id)?.take(MAX as u64 + 1);
    let mut hash = Sha256::new();
    let mut buf = [0; 8192];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if f.limit() == 0 || hex::encode(hash.finalize()) != id {
        fail!("payload corrupt")
    }
    Ok(())
}
fn open_payload(dir: &Path, id: &str) -> Result<File> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        fail!("bad payload id")
    }
    Ok(File::open(dir.join(id))?)
}
pub fn read_member(dir: &Path, id: &str, offset: u64, size: u64, member: &str) -> Result<Vec<u8>> {
    let mut f = open_payload(dir, id)?;
    let len = f.metadata()?.len();
    if !(SPLIT_MIN as u64..=32768).contains(&size)
        || offset == 0
        || len > MAX as u64
        || offset.checked_add(size).is_none_or(|end| end >= len)
    {
        fail!("invalid payload range")
    }
    f.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; size as usize];
    f.read_exact(&mut bytes)?;
    if digest(&bytes) != member {
        fail!("packed field corrupt")
    }
    Ok(bytes)
}
pub fn read_blob(dir: &Path, id: &str) -> Result<Vec<u8>> {
    let f = open_payload(dir, id)?;
    let mut bytes = Vec::new();
    f.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX || digest(&bytes) != id {
        fail!("payload corrupt")
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    #[test]
    fn new_store_checks_both_directory_barriers_in_order() {
        for (dir, parent) in [("store", "."), ("parent/store", "parent")] {
            for fail_at in [1, 2, 3] {
                let mut seen = Vec::new();
                let result = sync_created_store(Path::new(dir), |p| {
                    seen.push(p.to_owned());
                    if seen.len() == fail_at {
                        return Err(std::io::Error::other("barrier failed").into());
                    }
                    Ok(())
                });
                assert_eq!(seen, [Path::new(dir), Path::new(parent)][..fail_at.min(2)]);
                assert_eq!(result.is_ok(), fail_at == 3);
            }
        }
    }

    #[test]
    fn directory_barrier_requires_a_real_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("test δ");
        assert!(sync_dir(&path).is_err());
        fs::create_dir(&path)?;
        sync_dir(&path)?;
        #[cfg(windows)]
        {
            let ordinary = path.join("plain");
            fs::write(&ordinary, b"still here")?;
            assert!(sync_dir(&ordinary).is_err());
            assert_eq!(fs::read(ordinary)?, b"still here");
        }
        Ok(())
    }

    #[test]
    fn directory_lock_tracks_original_wal_across_rotation() -> Result<()> {
        for rotate in [false, true] {
            let root = tempfile::tempdir()?;
            let dir = root.path().join("store");
            let mut log = Log::open(&dir, true)?;
            #[cfg(target_os = "linux")]
            // A duplicate models the shared open file description during fork.
            let inherited = log.wal.try_clone()?;
            if rotate {
                log.activate(File::create(dir.join("next.wal"))?, 0)?;
            }
            assert!(
                matches!(Log::open(&dir,false),Err(Error::Invalid(s)) if s=="directory locked")
            );
            drop(log);
            let reopened = Log::open(&dir, false)?;
            #[cfg(target_os = "linux")]
            drop(inherited);
            assert!(Log::access(&dir, false, true).is_err());
            drop(reopened);
            Log::access(&dir, false, true)?;
        }
        Ok(())
    }

    #[test]
    fn publication_preserves_existing_names_and_cleans_up_on_error() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("store ē");
        fs::create_dir(&dir)?;
        let name = dir.join("manifest.active");
        for (contents, ok) in [("original", true), ("replacement", false)] {
            let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
            let old = temp.path().to_path_buf();
            temp.write_all(contents.as_bytes())?;
            temp.as_file().sync_all()?;
            assert_eq!(publish_file(temp, &name).is_ok(), ok);
            sync_dir(&dir)?;
            assert!(!old.try_exists()?);
            assert_eq!(fs::read_to_string(&name)?, "original");
        }
        Ok(())
    }

    #[test]
    fn direct_frames_reuse_bounded_storage() -> Result<()> {
        let t = tempfile::tempdir()?;
        let mut log = Log::open(&t.path().join("db"), true)?;
        log.commit(&"a".repeat(8192))?;
        let ptr = log.buffer.as_ptr();
        log.commit(&42)?;
        assert_eq!(log.buffer.as_ptr(), ptr);
        assert_eq!(log.buffer.len(), 30);
        log.commit(&"b".repeat(1 << 20))?;
        assert_eq!(log.buffer.capacity(), 0);
        assert_eq!(log.writes.direct_commits, 3);
        Ok(())
    }

    #[test]
    #[ignore = "explicit durable log smoke benchmark"]
    fn smoke_log() -> Result<()> {
        for full in [false, true] {
            let t = tempfile::tempdir()?;
            let mut log = Log::open(&t.path().join("db"), true)?;
            let value = if full {
                json!({"id":1,"status":"new","body":"a".repeat(102400)})
            } else {
                json!({"id":1,"status":"new"})
            };
            for _ in 0..10 {
                log.commit(&value)?;
            }
            let before = log.bytes;
            let mut us = Vec::new();
            let start = std::time::Instant::now();
            for _ in 0..200 {
                let begin = std::time::Instant::now();
                log.commit(&value)?;
                us.push(begin.elapsed().as_micros());
            }
            let elapsed = start.elapsed().as_secs_f64();
            us.sort();
            println!(
                "full={full} ops=200 bytes={} ops_sec={:.1} p50_us={} p95_us={} p99_us={}",
                log.bytes - before,
                200. / elapsed,
                us[99],
                us[189],
                us[197]
            );
        }
        Ok(())
    }
    #[test]
    fn patch_restart() -> Result<()> {
        let t = tempfile::tempdir()?;
        let path = t.path().join("store");
        let mut db = Log::open(&path, true)?;
        assert!(Log::open(&path, false).is_err());
        let id = save_blob(&path, &vec![12; 102400])?;
        db.commit(&json!({"id":1,"status":"new","file":id}))?;
        let before = db.bytes;
        db.commit(&json!({"status":"paid"}))?;
        assert!(db.bytes - before < 100);
        db.wal.write_all(b"TX01")?;
        drop(db);
        let mut db = Log::open(&path, false)?;
        let mut row = json!({});
        db.replay(|patch: Value, _| {
            for (k, v) in patch.as_object().unwrap() {
                row[k] = v.clone()
            }
            Ok(())
        })?;
        assert_eq!(db.seq, 2);
        assert_eq!(row["status"], "paid");
        assert_eq!(
            read_blob(&path, row["file"].as_str().unwrap())?,
            vec![12; 102400]
        );
        db.wal.seek(SeekFrom::Start(30))?;
        db.wal.write_all(&[255])?;
        drop(db);
        assert!(
            Log::open(&path, false)?
                .replay(|_: Value, _| Ok(()))
                .is_err()
        );
        Ok(())
    }
}
#[test]
fn fuzz_wal_decoder() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut log = Log::access(&root.path().join("store"), true, false)?;
    let value = serde_json::json!([{"id":17,"payload":"data"}]);
    let mut seed = Vec::new();
    Log::encode_into(&mut seed, 1, &value)?;
    log.readonly = true; // reject incomplete tails without repairing the test image
    for (i, b) in crate::decoder_cases::cases(&seed).enumerate() {
        log.wal.set_len(8)?;
        log.wal.seek(SeekFrom::Start(8))?;
        log.wal.write_all(&b)?;
        log.wal.seek(SeekFrom::Start(8))?;
        log.seq = 0;
        log.bytes = 8 + b.len() as u64;
        let mut seen = Vec::new();
        let ok = log
            .replay(|v: serde_json::Value, n| {
                seen.push((n, v));
                Ok(())
            })
            .is_ok();
        assert_eq!(ok, b.is_empty() || b == seed, "case {i}");
        assert_eq!(seen.len(), usize::from(b.starts_with(&seed)), "case {i}");
        if !seen.is_empty() {
            assert_eq!(seen[0], (1, value.clone()));
        }
    }
    Ok(())
}

// Exercise the real read-only replay path without making malformed inputs durable.
#[cfg(feature = "decoder-checks")]
pub fn check_wal(input: &[u8]) {
    use serde_json::Value;
    thread_local! {
        static FIXTURE:std::cell::RefCell<(tempfile::TempDir,Log)>={
            let tmp=tempfile::tempdir().unwrap();
            let mut log=Log::access(&tmp.path().join("store"),true,false).unwrap();
            log.readonly=true;
            std::cell::RefCell::new((tmp,log))
        };
    }
    FIXTURE.with(|cell| {
        let log = &mut cell.borrow_mut().1;
        let payload = Value::String(hex::encode(input));
        let mut frame = Vec::new();
        Log::encode_into(&mut frame, 1, &payload).unwrap();
        let mut run = |bytes: &[u8]| {
            log.wal.set_len(8).unwrap();
            log.wal.seek(SeekFrom::Start(8)).unwrap();
            log.wal.write_all(bytes).unwrap();
            log.wal.seek(SeekFrom::Start(8)).unwrap();
            log.seq = 0;
            log.bytes = 8 + bytes.len() as u64;
            let mut rows = Vec::new();
            let result = log.replay(|v: Value, n| {
                rows.push((n, v));
                Ok(())
            });
            assert_eq!(rows.len() as u64, log.seq);
            (result, rows)
        };
        let (ok, rows) = run(&frame);
        ok.unwrap();
        assert_eq!(rows, [(1, payload)]);
        let n = 1 + usize::from(input.first().copied().unwrap_or(0)) % (frame.len() - 1);
        let (ok, rows) = run(&frame[..n]);
        assert!(ok.is_err() && rows.is_empty());
        let _ = run(input);
    });
}

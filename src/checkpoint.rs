//! A generation is visible only after the durable manifest is published.
//! The caller serializes checkpoint jobs, not foreground commits.
use super::*;
use crate::model::State;
use std::io::{BufReader, BufWriter};
use tempfile::{NamedTempFile, TempPath};

pub(crate) const CHUNK: usize = 128 << 10;
const LIMIT: u64 = 256 << 20;

// Buffer outside the checksum adapter so the digest sees large chunks.
struct Segment<T> {
    file: T,
    hash: Sha256,
    bytes: u64,
}
impl<T> Segment<T> {
    fn new(file: T) -> Self {
        Self {
            file,
            hash: Sha256::new(),
            bytes: 0,
        }
    }
    fn account(&mut self, data: &[u8]) {
        self.bytes += data.len() as u64;
        self.hash.update(data);
    }
}
impl<W: Write> Write for Segment<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() as u64 > LIMIT - self.bytes {
            return Err(std::io::Error::other("checkpoint exceeds 256 MiB"));
        }
        let n = self.file.write(data)?;
        self.account(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl<R: Read> Read for Segment<R> {
    fn read(&mut self, data: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(data)?;
        self.account(&data[..n]);
        Ok(n)
    }
}

pub(super) fn read_segment(path: &Path, expected: &str) -> Result<State> {
    let file = File::open(path)?;
    if file.metadata()?.len() > LIMIT {
        fail!("checkpoint exceeds 256 MiB")
    }
    let mut input = Segment::new(file.take(LIMIT + 1));
    let state = serde_json::from_reader(BufReader::with_capacity(CHUNK, &mut input))?;
    if input.bytes > LIMIT || hex::encode(input.hash.finalize()) != expected {
        fail!("checkpoint checksum mismatch")
    }
    Ok(state)
}

#[derive(Default, Serialize, Clone)]
pub(crate) struct CheckpointStats {
    pub seq: u64,
    pub published_seq: u64,
    pub elapsed_ns: u64,
    pub lock_ns: u64,
    pub segment_bytes: u64,
    pub copied_bytes: u64,
    pub final_copy_bytes: u64,
}

pub(crate) struct Checkpoint {
    seq: u64,
    wal: File,
    staged: [TempPath; 2],
    manifest: NamedTempFile,
    pub segment_bytes: u64,
    #[cfg(test)]
    pub disk_full: bool,
}
impl Checkpoint {
    pub fn stage(dir: &Path, s: &State) -> Result<Self> {
        let prefix = format!("gen-{:020}-{:016x}", s.seq, rand::random::<u64>());
        let mut temp = NamedTempFile::new_in(dir)?;
        let mut segment = Segment::new(temp.as_file_mut());
        {
            let mut writer = BufWriter::with_capacity(CHUNK, &mut segment);
            serde_json::to_writer(&mut writer, s)?;
            writer.flush()?;
        }
        segment.file.sync_all()?;
        let segment_bytes = segment.bytes;
        let digest = hex::encode(segment.hash.finalize());
        let segment_path = dir.join(format!("{prefix}.seg"));
        temp.persist_noclobber(&segment_path).map_err(|e| e.error)?;
        let segment_guard = TempPath::try_from_path(segment_path)?;
        let path = dir.join(format!("{prefix}.wal"));
        let mut wal = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let wal_guard = TempPath::try_from_path(path)?;
        wal.write_all(MAGIC)?;
        let mut manifest = NamedTempFile::new_in(dir)?;
        write!(manifest, "{} {prefix} {digest}", s.manifest_version())?;
        manifest.as_file().sync_all()?;
        Ok(Self {
            seq: s.seq,
            wal,
            staged: [segment_guard, wal_guard],
            manifest,
            segment_bytes,
            #[cfg(test)]
            disk_full: false,
        })
    }
    pub fn append(&mut self, data: &[u8]) -> Result<()> {
        #[cfg(test)]
        if self.disk_full && !data.is_empty() {
            self.wal.write_all(&data[..data.len() / 2])?;
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        }
        self.wal.write_all(data)?;
        Ok(())
    }
    pub fn sync_files(&self, dir: &Path) -> Result<()> {
        self.wal.sync_all()?;
        sync_dir(dir)
    }
    pub fn install(mut self, log: &mut Log, latest: u64) -> Result<()> {
        if log.readonly || log.poisoned {
            return Err(Error::Unknown);
        }
        // Past this boundary a failed call may already have published.
        // Stop accepting writes until recovery selects the active generation.
        // A pre-publication I/O error may discard our own staged files.
        // Once publication starts, recovery must be able to access both.
        for file in &mut self.staged {
            file.disable_cleanup(true);
        }
        log.poisoned = true;
        #[cfg(test)]
        if matches!(log.fault, Some(Fault::BeforeManifest)) {
            return Err(Error::Unknown);
        }
        #[cfg(test)]
        if matches!(log.fault, Some(Fault::ExitBeforeManifest)) {
            std::process::exit(86);
        }
        self.manifest
            .persist_noclobber(log.dir.join(format!("gen-{:020}.active", self.seq)))
            .map_err(|e| e.error)?;
        sync_dir(&log.dir)?;
        #[cfg(test)]
        if matches!(log.fault, Some(Fault::AfterManifest)) {
            return Err(Error::Unknown);
        }
        #[cfg(test)]
        if matches!(log.fault, Some(Fault::ExitAfterManifest)) {
            std::process::exit(87);
        }
        log.activate(self.wal, latest)?;
        log.poisoned = false;
        Ok(())
    }
}

impl Log {
    // The Windows lock on the original WAL excludes a second read handle.
    // Use the writer's file cursor under the log mutex and restore its append
    // position on every exit. A failed restore requires reopening the log.
    pub fn read_committed(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if self.poisoned || offset > self.bytes {
            return Err(Error::Unknown);
        }
        let len = (self.bytes - offset).min(buf.len() as u64) as usize;
        if len > 0 {
            let result = self
                .wal
                .seek(SeekFrom::Start(offset))
                .and_then(|_| self.wal.read_exact(&mut buf[..len]));
            if self.wal.seek(SeekFrom::Start(self.bytes)).is_err() {
                self.poisoned = true;
                return Err(Error::Unknown);
            }
            result?;
        }
        Ok(len)
    }
    // Backups have an empty destination log and no concurrent writers.
    pub fn checkpoint(&mut self, state: &State) -> Result<()> {
        if self.readonly || self.poisoned || self.seq != 0 {
            return Err(Error::Unknown);
        }
        let stage = Checkpoint::stage(&self.dir, state)?;
        stage.sync_files(&self.dir)?;
        stage.install(self, state.seq)
    }
}

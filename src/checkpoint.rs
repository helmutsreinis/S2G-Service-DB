//! A generation is visible only after the durable manifest is published.
//! The caller serializes checkpoint jobs, not foreground commits.
use super::*;
use crate::{
    model::State,
    pages::{self, Directory},
    pool::Pool,
};
use std::io::{BufReader, BufWriter};
use std::sync::Arc;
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
        let n = self.file.write(data)?;
        self.account(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
// Keep a fast slice decoder for small catalogs. Large catalogs and legacy
// snapshots use the bounded reader. Neither path buffers the row region.
fn decode<T: serde::de::DeserializeOwned>(file: &mut File, len: u64) -> Result<T> {
    if len > LIMIT {
        fail!("checkpoint catalog exceeds 256 MiB")
    }
    if len <= 32 << 20 {
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    } else {
        Ok(serde_json::from_reader(BufReader::with_capacity(
            CHUNK,
            file.take(len),
        ))?)
    }
}

pub(super) fn read_segment(
    path: &Path,
    expected: &str,
    version: &str,
    pool: Arc<Pool>,
) -> Result<State> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if version != "PC03" && len > LIMIT {
        fail!("legacy checkpoint exceeds 256 MiB")
    }
    // Preserve fail-closed open on corruption anywhere in a committed file.
    let mut hash = Sha256::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
    }
    if hex::encode(hash.finalize()) != expected {
        fail!("checkpoint checksum mismatch")
    }
    if version != "PC03" {
        file.rewind()?;
        let mut state: State = decode(&mut file, len)?;
        state.pool = pool;
        for table in state.tables.values_mut() {
            let table = Arc::make_mut(table);
            let old = table
                .legacy_rows
                .take()
                .ok_or_else(|| crate::model::invalid("missing legacy rows"))?;
            for (k, r) in old {
                table.rows.put(&k, false, Some(r), state.seq, &state.pool)?;
            }
        }
        return Ok(state);
    }
    if len < 12 {
        fail!("missing checkpoint trailer")
    }
    file.seek(SeekFrom::End(-12))?;
    let mut trailer = [0; 12];
    file.read_exact(&mut trailer)?;
    let size = u64::from_le_bytes(trailer[..8].try_into().unwrap());
    if &trailer[8..] != b"PC03" || size > len - 12 {
        fail!("bad checkpoint trailer")
    }
    let start = len - 12 - size;
    file.seek(SeekFrom::Start(start))?;
    let (mut state, directory): (State, Directory) = decode(&mut file, size)?;
    state.pool = pool;
    pages::attach(&mut state, file, directory, start)?;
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
    pub view: State,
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
        let (directory, offset) = pages::write_pages(s, &mut segment)?;
        {
            let mut writer = BufWriter::with_capacity(CHUNK, &mut segment);
            serde_json::to_writer(&mut writer, &(s, &directory))?;
            writer.flush()?;
        }
        let size = segment.bytes - offset;
        if size > LIMIT {
            fail!("checkpoint catalog exceeds 256 MiB")
        }
        segment.write_all(&size.to_le_bytes())?;
        segment.write_all(b"PC03")?;
        segment.file.sync_all()?;
        let segment_bytes = segment.bytes;
        let digest = hex::encode(segment.hash.finalize());
        let segment_path = dir.join(format!("{prefix}.seg"));
        temp.persist_noclobber(&segment_path).map_err(|e| e.error)?;
        let segment_guard = TempPath::try_from_path(segment_path)?;
        let mut view = s.clone();
        for table in view.tables.values_mut() {
            Arc::make_mut(table).rows = Default::default();
        }
        pages::attach(&mut view, File::open(&segment_guard)?, directory, offset)?;
        let path = dir.join(format!("{prefix}.wal"));
        let mut wal = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let wal_guard = TempPath::try_from_path(path)?;
        wal.write_all(MAGIC)?;
        let mut manifest = NamedTempFile::new_in(dir)?;
        write!(manifest, "PC03 {prefix} {digest}")?;
        manifest.as_file().sync_all()?;
        Ok(Self {
            seq: s.seq,
            view,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PageOptions,
        model::{Schema, Table},
    };
    use serde_json::json;
    #[test]
    fn legacy_manifest_migrates_with_continuation_and_retention() -> Result<()> {
        for version in ["PC01", "PC02"] {
            let dir = tempfile::tempdir()?;
            let mut s = State {
                seq: 9,
                ..Default::default()
            };
            if version == "PC02" {
                s.streams.limit = Some(5)
            }
            s.tables.insert(
                "d.t".into(),
                Arc::new(Table::new(Schema {
                    pk: "id".into(),
                    ..Default::default()
                })),
            );
            let mut old = serde_json::to_value(&s)?;
            old["tables"]["d.t"]["rows"] = json!({"7":{"id":7,"data":"row"}});
            let bytes = serde_json::to_vec(&old)?;
            let path = dir.path().join("store");
            let mut log = Log::open(&path, true)?;
            let prefix = format!("gen-{:020}-0000111122223333", s.seq);
            fs::write(path.join(format!("{prefix}.seg")), &bytes)?;
            fs::write(path.join(format!("{prefix}.wal")), MAGIC)?;
            fs::write(
                path.join(format!("gen-{:020}.active", s.seq)),
                format!("{version} {prefix} {}", digest(&bytes)),
            )?;
            let pool = Pool::new(PageOptions {
                dirty_bytes: 0,
                cache_bytes: 0,
            });
            let mut recovered = log.load_checkpoint(pool.clone())?;
            assert_eq!(recovered.streams.limit, s.streams.limit);
            assert_eq!(
                recovered.get("d.t")?.rows.get("7")?.unwrap().get("data"),
                Some(&json!("row"))
            );
            recovered.seq = log.commit(&json!([]))?;
            let stage = Checkpoint::stage(&path, &recovered)?;
            stage.sync_files(&path)?;
            stage.install(&mut log, recovered.seq)?;
            drop(log);
            let mut log = Log::open(&path, false)?;
            let latest = log.load_checkpoint(pool)?;
            assert_eq!(latest.seq, 10);
            assert_eq!(latest.streams.limit, s.streams.limit);
            assert_eq!(latest.get("d.t")?.rows.pages(), 1);
            assert_eq!(
                latest.get("d.t")?.rows.get("7")?.unwrap().get("data"),
                Some(&json!("row"))
            );
        }
        Ok(())
    }

    #[test]
    fn invalid_trailer_length_and_directory_rejected_even_with_matching_digest() -> Result<()> {
        let mut f = NamedTempFile::new()?;
        for size in [0, u64::MAX, LIMIT + 1] {
            let bytes = [size.to_le_bytes().as_slice(), b"PC03"].concat();
            f.as_file_mut().rewind()?;
            f.write_all(&bytes)?;
            assert!(read_segment(f.path(), &digest(&bytes), "PC03", Arc::default()).is_err());
        }
        Ok(())
    }
}

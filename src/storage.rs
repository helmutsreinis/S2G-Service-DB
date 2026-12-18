use crate::{
    Error, Result,
    commit::{WriteStats, nanos},
    fail,
};
use std::time::Instant;

#[cfg(test)]
pub(crate) enum Fault {
    PartialFrame,
    SyncError,
    AfterSync,
    BeforeManifest,
    AfterManifest,
}
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"PULSE01\0";
const MAX: usize = 16 << 20;
pub(crate) struct Log {
    owner: Option<File>,
    pub readonly: bool,
    wal: File,
    pub dir: PathBuf,
    pub seq: u64,
    pub bytes: u64,
    pub poisoned: bool,
    pub writes: WriteStats,
    pub buffer: Vec<u8>,
    #[cfg(test)]
    pub fault: Option<Fault>,
}
fn number(b: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.try_into().map_err(|_| Error::Invalid("frame".into()))?,
    ))
}
impl Log {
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
        wal.try_lock()
            .map_err(|_| Error::Invalid("directory locked".into()))?;
        if create {
            wal.write_all(MAGIC)?;
            wal.sync_all()?;
            sync_dir(path)?;
        }
        let mut magic = [0u8; 8];
        wal.rewind()?;
        wal.read_exact(&mut magic)?;
        if &magic != MAGIC {
            fail!("unknown database format")
        }
        let bytes = wal.metadata()?.len();
        Ok(Self {
            owner: None,
            readonly,
            wal,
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
        Ok(())
    }
    // A generation is considered published only after the manifest appears.
    // Earlier files are retained so interrupted publication never overwrites a recovery point.
    pub fn checkpoint(&mut self, s: &crate::model::State) -> Result<()> {
        if self.readonly || self.poisoned {
            return Err(Error::Unknown);
        }
        let prefix = format!("gen-{:020}-{:016x}", s.seq, rand::random::<u64>());
        let body = serde_json::to_vec(s)?;
        if body.len() > 256 << 20 {
            fail!("checkpoint exceeds 256 MiB")
        }
        let mut segment = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.dir.join(format!("{prefix}.seg")))?;
        segment.write_all(&body)?;
        segment.sync_all()?;
        let mut next = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(self.dir.join(format!("{prefix}.wal")))?;
        next.write_all(MAGIC)?;
        next.sync_all()?;
        sync_dir(&self.dir)?;
        let mut manifest = tempfile::NamedTempFile::new_in(&self.dir)?;
        write!(
            manifest,
            "{} {prefix} {}",
            s.manifest_version(),
            digest(&body)
        )?;
        manifest.as_file().sync_all()?;
        self.poisoned = true;
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::BeforeManifest)) {
            return Err(Error::Unknown);
        }
        manifest
            .persist_noclobber(self.dir.join(format!("gen-{:020}.active", s.seq)))
            .map_err(|e| e.error)?;
        sync_dir(&self.dir)?;
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::AfterManifest)) {
            return Err(Error::Unknown);
        }
        self.activate(next, s.seq)?;
        self.poisoned = false;
        Ok(())
    }
    pub fn load_checkpoint(&mut self) -> Result<crate::model::State> {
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
                last = Some(last.unwrap_or(0u64).max(seq));
            }
        }
        let Some(seq) = last else {
            return Ok(Default::default());
        };
        let mut manifest = String::new();
        File::open(self.dir.join(format!("gen-{seq:020}.active")))?
            .take(256)
            .read_to_string(&mut manifest)?;
        let pieces: Vec<_> = manifest.split_whitespace().collect();
        if pieces.len() != 3
            || !matches!(pieces[0], "PC01" | "PC02")
            || !pieces[1]
                .strip_prefix(&format!("gen-{seq:020}-"))
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            fail!("invalid manifest")
        }
        let prefix = pieces[1];
        let mut bytes = Vec::new();
        File::open(self.dir.join(format!("{prefix}.seg")))?
            .take((256 << 20) + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 256 << 20 || digest(&bytes) != pieces[2] {
            fail!("checkpoint checksum mismatch")
        }
        let state: crate::model::State = serde_json::from_slice(&bytes)?;
        if state.manifest_version() != pieces[0] {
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
        Ok(state)
    }
    pub fn replay<T: DeserializeOwned>(
        &mut self,
        mut apply: impl FnMut(T, u64) -> Result<()>,
    ) -> Result<()> {
        let mut pos = 8;
        while pos < self.bytes {
            if self.bytes - pos < 20 {
                break;
            }
            let mut h = [0; 20];
            self.wal.read_exact(&mut h)?;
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
            self.wal.set_len(pos)?;
            self.wal.sync_all()?;
            self.bytes = pos;
        }
        self.wal.seek(SeekFrom::End(0))?;
        Ok(())
    }
    pub fn commit(&mut self, changes: &impl Serialize) -> Result<u64> {
        let mut frame = Vec::new();
        Self::encode_into(&mut frame, self.seq + 1, changes)?;
        self.append(&frame, self.seq + 1)?;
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
        let begin = Instant::now();
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::PartialFrame)) {
            self.wal.write_all(&frame[..frame.len() - 1])?;
            return Err(Error::Unknown);
        }
        self.wal.write_all(frame).map_err(|_| Error::Unknown)?;
        let append = nanos(begin.elapsed());
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::SyncError)) {
            return Err(Error::Unknown);
        }
        let begin = Instant::now();
        self.wal.sync_all().map_err(|_| Error::Unknown)?;
        let sync = nanos(begin.elapsed());
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::AfterSync)) {
            return Err(Error::Unknown);
        }
        self.seq = seq;
        self.bytes += frame.len() as u64;
        self.poisoned = false;
        Ok((append, sync))
    }
}
#[cfg(unix)]
fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}
#[cfg(not(unix))]
fn sync_dir(_: &Path) -> Result<()> {
    Ok(())
}

pub fn digest(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
pub fn save_blob(dir: &Path, data: &[u8]) -> Result<String> {
    if data.len() > MAX {
        fail!("payload too large")
    }
    let id = digest(data);
    let path = dir.join(&id);
    if path.exists() {
        read_blob(dir, &id)?;
        return Ok(id);
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    sync_dir(dir)?;
    Ok(id)
}
pub fn read_blob(dir: &Path, id: &str) -> Result<Vec<u8>> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        fail!("bad payload id")
    }
    let f = File::open(dir.join(id))?;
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

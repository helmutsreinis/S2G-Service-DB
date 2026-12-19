//! The WAL orders audit decisions and acknowledgements. Never do archive
//! file I/O while holding the writer lock.
use super::*;
use imbl::Vector;
use serde::{Deserialize, Serialize};
use std::io::{BufWriter, Read, Write};

const MAX_RECORDS: usize = 65_536;
const BATCH: usize = 256;
const BATCH_BYTES: usize = 1 << 20;

// Deliberately exclude nested objects, index build details, request data,
// credentials, URLs, keys and error messages. Keep this projection stable
// for WAL replay, including after a publish with a missing acknowledgement.
fn project(entry: &V) -> V {
    let mut record = json!({});
    for key in [
        "action",
        "user",
        "agent",
        "tenant",
        "time",
        "seq",
        "correlation_id",
        "outcome",
        "table",
        "rows",
        "account",
        "role",
        "mask",
        "denial",
        "scope",
        "procedure",
        "hook",
        "revision",
        "target_tenant",
        "expires",
        "column",
        "enabled",
        "previous",
        "denied",
    ] {
        if let Some(v) = entry.get(key)
            && !v.is_array()
            && !v.is_object()
        {
            record[key] = v.clone();
        }
    }
    record
}

#[derive(Serialize)]
struct Line<'a> {
    version: u8,
    stream: &'a str,
    position: u64,
    record: &'a V,
}
impl Line<'_> {
    fn write(&self, out: &mut impl Write) -> Result<()> {
        serde_json::to_writer(&mut *out, self)?;
        out.write_all(b"\n")?;
        Ok(())
    }
    fn charge(&self) -> Result<u64> {
        let mut size = crate::snapshots::Count(0);
        self.write(&mut size)?;
        Ok(size.0)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outbox {
    stream: String,
    max_bytes: u64,
    through: u64,
    bytes: u64,
    pending: Vector<(Arc<V>, u64)>,
}
impl Outbox {
    pub(crate) fn new(stream: String, max_bytes: u64) -> Result<Self> {
        if stream.len() != 64 || !stream.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
            fail!("invalid export stream")
        }
        if !(4096..=64 << 20).contains(&max_bytes) {
            fail!("audit export budget must be 4096..67108864 bytes")
        }
        Ok(Self {
            stream,
            max_bytes,
            through: 0,
            bytes: 0,
            pending: Vector::new(),
        })
    }
    fn line<'a>(&'a self, index: usize, record: &'a V) -> Result<Line<'a>> {
        let position = self
            .through
            .checked_add(index as u64 + 1)
            .ok_or(Error::Unknown)?;
        Ok(Line {
            version: 1,
            stream: &self.stream,
            position,
            record,
        })
    }
    pub(super) fn validate(&self) -> Result<()> {
        Self::new(self.stream.clone(), self.max_bytes)?;
        if self.pending.len() > MAX_RECORDS || self.bytes > self.max_bytes {
            fail!("invalid audit export queue")
        }
        let mut total = 0;
        for (i, (record, size)) in self.pending.iter().enumerate() {
            if **record != project(record)
                || *size > BATCH_BYTES as u64
                || self.line(i, record)?.charge()? != *size
            {
                fail!("invalid audit export record")
            }
            total += size;
        }
        if total != self.bytes {
            fail!("invalid audit export charge")
        }
        Ok(())
    }
    pub(crate) fn push(&mut self, entry: &V) -> Result<()> {
        let record = project(entry);
        let size = self.line(self.pending.len(), &record)?.charge()?;
        if self.pending.len() >= MAX_RECORDS
            || size > BATCH_BYTES as u64
            || size + self.bytes > self.max_bytes
        {
            return Err(Error::AuditFull);
        }
        self.pending.push_back((Arc::new(record), size));
        self.bytes += size;
        Ok(())
    }
    pub(crate) fn ack(&mut self, start: u64, count: u64) -> Result<()> {
        if self.through.checked_add(1) != Some(start)
            || !(1..=BATCH as u64).contains(&count)
            || count > self.pending.len() as u64
        {
            fail!("invalid audit export acknowledgement")
        }
        for _ in 0..count {
            let (_, size) = self.pending.pop_front().ok_or(Error::Unknown)?;
            self.bytes -= size;
        }
        self.through += count;
        Ok(())
    }
    fn batch(&self) -> Result<(String, u64, Vec<u8>)> {
        let mut body = Vec::new();
        for (i, (record, size)) in self.pending.iter().take(BATCH).enumerate() {
            if body.len() + *size as usize > BATCH_BYTES {
                break;
            }
            self.line(i, record)?.write(&mut body)?;
        }
        let start = self.through.checked_add(1).ok_or(Error::Unknown)?;
        Ok((
            format!("audit-{}-{start:020}.jsonl", self.stream),
            start,
            body,
        ))
    }
}

#[derive(Default)]
pub(super) struct Archive {
    directory: Option<PathBuf>,
    writer: Mutex<()>,
    stats: Mutex<Stats>,
}
#[derive(Default, Serialize)]
struct Stats {
    batches: u64,
    failures: u64,
    last_error: Option<&'static str>,
}
impl Archive {
    pub(super) fn report(&self, state: &State) -> V {
        let Some(q) = &state.export else {
            return V::Null;
        };
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        json!({"attached":self.directory.is_some(),"through":q.through,"pending":q.pending.len(),
            "bytes":q.bytes,"max_bytes":q.max_bytes,"max_records":MAX_RECORDS,"worker":*stats})
    }
}
fn outside(dir: &Path, store: &Path) -> Result<PathBuf> {
    if !dir.symlink_metadata()?.is_dir() {
        fail!("expected a private archive directory")
    }
    let path = dir.canonicalize()?;
    let db = store.canonicalize()?;
    if path.starts_with(&db) || db.starts_with(&path) {
        fail!("choose a separate audit directory outside the database")
    }
    Ok(path)
}
fn publish(dir: &Path, name: &str, temp: tempfile::NamedTempFile) -> Result<()> {
    temp.as_file().sync_all()?;
    publish_file(temp, &dir.join(name))?;
    sync_dir(dir)
}
fn deliver(dir: &Path, name: &str, body: &[u8]) -> Result<u64> {
    let dest = dir.join(name);
    let count = |bytes: &[u8]| bytes.iter().filter(|&&b| b == b'\n').count() as u64;
    match dest.symlink_metadata() {
        Ok(meta) => {
            // A crash after publication but before WAL ack may leave a
            // shorter batch, even when new decisions have arrived since.
            if !meta.is_file() || meta.len() > body.len() as u64 {
                fail!("archive collision")
            }
            let mut existing = Vec::new();
            std::fs::File::open(dest)?
                .take(body.len() as u64 + 1)
                .read_to_end(&mut existing)?;
            if !existing.ends_with(b"\n") || !body.starts_with(&existing) {
                fail!("archive collision")
            }
            sync_dir(dir)?;
            Ok(count(&existing))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(body)?;
            publish(dir, name, temp)?;
            Ok(count(body))
        }
        Err(e) => Err(e.into()),
    }
}

impl Database {
    pub fn audit_export_enabled(&self) -> bool {
        self.snapshot().export.is_some()
    }

    /// Start a forward-only stream or attach an existing stream. Only the
    /// host supplies an archive path. The byte limit persists with the store.
    pub fn with_audit_export(
        mut self,
        directory: impl AsRef<Path>,
        max_bytes: Option<u64>,
    ) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        if inner.readonly {
            fail!("read-only inspection")
        }
        let dir = outside(directory.as_ref(), &inner.dir)?;
        // Probe creation and the directory barrier before enabling durable capture.
        tempfile::NamedTempFile::new_in(&dir)?.close()?;
        sync_dir(&dir)?;
        inner.archive.directory = Some(dir);
        let state = self.snapshot();
        if let Some(q) = &state.export {
            if max_bytes.is_some_and(|n| n != q.max_bytes) {
                fail!("audit export budget differs from stored limit")
            }
        } else {
            self.commit_export(&[
                Change::EnableExport(token(),max_bytes.unwrap_or(16<<20)),
                Change::Audit(json!({"action":"enable_audit_export","user":"[operator]","agent":false,"time":now(),
                    "outcome":"committed","seq":state.seq+1,"correlation_id":token()})),
            ])?;
        }
        Ok(self)
    }
    fn commit_export(&self, changes: &[Change]) -> Result<()> {
        let mut log = self.0.log_or_halt();
        let mut next = self.snapshot();
        if log.poisoned || log.seq != next.seq {
            return Err(Error::Unknown);
        }
        let state = Arc::make_mut(&mut next);
        for change in changes {
            state.change(change)?
        }
        state.seq = log.commit(&changes)?;
        self.0.publish_view(&mut log, next)
    }
    /// Export one durable prefix. Run on a blocking thread.
    pub fn export_step(&self) -> Result<u64> {
        let _admitted = self.enter()?;
        self.export_inner()
    }
    fn export_inner(&self) -> Result<u64> {
        let archive = &self.0.archive;
        let dir = archive
            .directory
            .as_ref()
            .ok_or_else(|| invalid("audit export not attached"))?;
        let _writer = archive.writer.lock().map_err(|_| Error::Unknown)?;
        let result = (|| -> Result<u64> {
            let (name, start, body) = {
                let state = self.snapshot();
                let q = state.export.as_ref().ok_or(Error::Unknown)?;
                if q.pending.is_empty() {
                    return Ok(0);
                }
                q.batch()?
            };
            if &outside(dir, &self.0.dir)? != dir {
                fail!("archive path changed")
            }
            let count = deliver(dir, &name, &body)?;
            self.commit_export(&[Change::Exported(start, count)])?;
            Ok(count)
        })();
        let mut stats = archive.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.last_error = result.as_ref().err().map(Error::code);
        if result.is_err() {
            stats.failures += 1
        } else if !matches!(result, Ok(0)) {
            stats.batches += 1
        }
        result
    }
    pub(super) fn finish_export(&self) -> Result<()> {
        if self.0.archive.directory.is_some() {
            while self.export_inner()? > 0 {}
        }
        Ok(())
    }
}

impl Session {
    /// Offline, administrative, retained history only. This never changes
    /// the continuous stream cursor or acknowledges queued records.
    pub fn export_audit_snapshot(&self, directory: impl AsRef<Path>) -> Result<V> {
        let _permit = self.db.enter()?;
        if !self.db.0.readonly {
            fail!("open the source with Database::inspect for offline export")
        }
        let state = self.authorized_admin()?;
        let dir = outside(directory.as_ref(), &self.db.0.dir)?;
        let stream = token();
        let name = format!("snapshot-{stream}.jsonl");
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        let mut writer = BufWriter::new(&mut temp);
        for (i, entry) in state.audit.iter().enumerate() {
            Line {
                version: 1,
                stream: &stream,
                position: i as u64 + 1,
                record: &project(entry),
            }
            .write(&mut writer)?;
        }
        writer.flush()?;
        drop(writer);
        publish(&dir, &name, temp)?;
        Ok(json!({"file":name,"records":state.audit.len(),"seq":state.seq}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PW: &str = "isolated fixture only";

    #[test]
    fn recover_after_publish_on_both_sides_of_ack_sync() -> Result<()> {
        for acknowledged in [false, true] {
            let tmp = tempfile::tempdir()?;
            let store = tmp.path().join("store");
            let archive = tempfile::tempdir()?;
            let db = Database::create(&store, PW)?.with_audit_export(archive.path(), None)?;
            db.0.log.lock().unwrap().fault = Some(if acknowledged {
                Fault::AfterSync
            } else {
                Fault::PartialFrame
            });
            assert!(matches!(db.export_step(), Err(Error::Unknown)));
            assert_eq!(db.write_stats()?["halted"], true);
            drop(db);
            let db = Database::open(&store)?.with_audit_export(archive.path(), None)?;
            db.login("admin", PW)?
                .sql("create database shop", V::Null)?;
            assert_eq!(
                db.write_stats()?["audit_export"]["pending"],
                if acknowledged { 1 } else { 2 }
            );
            // A retry can cover fewer lines than the current batch.
            assert_eq!(db.export_step()?, 1);
            db.shutdown()?;
            assert_eq!(db.write_stats()?["audit_export"]["through"], 2);
            assert_eq!(std::fs::read_dir(archive.path())?.count(), 2);
        }
        Ok(())
    }

    #[test]
    fn prefix_checks_fail_closed_and_payload_is_projected() -> Result<()> {
        assert!(Outbox::new("../bad".into(), 4096).is_err());
        let mut q = Outbox::new(token(), 4096)?;
        q.push(
            &json!({"action":"get","key":"private","build":{"a":"private"},"table":["private"]}),
        )?;
        let (_, _, body) = q.batch()?;
        assert!(!String::from_utf8_lossy(&body).contains("private"));
        assert_eq!(q.bytes, body.len() as u64);
        q.validate()?;
        assert!(q.ack(0, 1).is_err());
        assert!(q.ack(1, 2).is_err());
        assert!(q.ack(1, 0).is_err());
        q.bytes += 1;
        assert!(q.validate().is_err());
        Ok(())
    }

    #[test]
    fn ack_and_new_decisions_survive_checkpoint_copy() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = tmp.path().join("store");
        let archive = tempfile::tempdir()?;
        let db = Database::create(&store, PW)?.with_audit_export(archive.path(), None)?;
        let session = db.login("admin", PW)?;
        session.checkpoint_inner(
            || {
                assert_eq!(db.export_step()?, 1);
                db.login("admin", PW)?.sql("create database d", V::Null)?;
                Ok(())
            },
            || Ok(()),
        )?;
        drop((session, db));
        let db = Database::open(&store)?.with_audit_export(archive.path(), None)?;
        let report = db.write_stats()?;
        assert_eq!(report["audit_export"]["through"], 1);
        assert_eq!(db.export_step()?, 1);
        assert_eq!(db.export_step()?, 0);
        Ok(())
    }
}

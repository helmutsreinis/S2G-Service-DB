//! External values are immutable, content-addressed JSON. A file can be
//! unlinked only after both recovery points have been marked and no older
//! view or new writer can still introduce a reference to that file.
use super::*;
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(crate) struct Blobs {
    gate: Mutex<Gate>,
    pub(super) continuation: Mutex<Option<Continuation>>,
    pub(super) limit: usize,
}
#[derive(Default)]
struct Gate {
    old: Vec<Weak<()>>,
    writers: usize,
    version: u64,
}
pub(crate) struct BlobWriter(Arc<Blobs>);
impl Drop for BlobWriter {
    fn drop(&mut self) {
        self.0
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writers -= 1;
    }
}
impl Blobs {
    pub fn new(cache_bytes: usize) -> Self {
        Self {
            limit: (cache_bytes / 8).min(1 << 20),
            ..Default::default()
        }
    }
    // All states published between two successful checkpoints share an
    // epoch. This includes implicit reads and backups, not only BEGIN.
    pub fn rotate(&self, epoch: &Arc<()>) {
        self.continuation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        gate.old.retain(|p| p.strong_count() != 0);
        gate.old.push(Arc::downgrade(epoch));
    }
    // Register before even looking for an existing file. A reused hash is
    // just as important as a newly created one. Explicit transactions keep
    // the guard through commit. Group preparation holds the WAL mutex until
    // the entire batch has been made visible or discarded.
    pub fn writer(self: &Arc<Self>) -> Result<BlobWriter> {
        let mut gate = self.gate.lock().map_err(|_| Error::Unknown)?;
        gate.version = gate.version.checked_add(1).ok_or(Error::Unknown)?;
        gate.writers += 1;
        Ok(BlobWriter(self.clone()))
    }
}

pub(super) fn valid_id(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    pub requested: bool,
    pub deferred: Option<&'static str>,
    pub next_after: Option<String>,
    pub examined: usize,
    pub referenced: usize,
    pub eligible_files: u64,
    pub eligible_bytes: u64,
    pub removed_bytes: u64,
}

pub(super) struct Sweep {
    pub(super) tracker: Arc<Blobs>,
    pub(super) builder: Option<blob_refs::Builder>,
    pub(super) version: u64,
    ids: BTreeSet<String>,
    carry: Vec<u8>,
    pub report: Report,
}
impl Sweep {
    // Called with the log locked, in the same critical section as capture
    // of the committed prefix. A later write invalidates this ticket.
    pub fn begin(tracker: &Arc<Blobs>, requested: bool) -> Result<Self> {
        let mut report = Report {
            requested,
            ..Default::default()
        };
        let mut gate = tracker.gate.lock().map_err(|_| Error::Unknown)?;
        gate.old.retain(|p| p.strong_count() != 0);
        if requested {
            if !gate.old.is_empty() {
                report.deferred = Some("older snapshot");
            } else if gate.writers != 0 {
                report.deferred = Some("staged blob write");
            }
        }
        Ok(Self {
            tracker: tracker.clone(),
            builder: None,
            version: gate.version,
            ids: BTreeSet::new(),
            carry: Vec::new(),
            report,
        })
    }
    pub fn defer(&mut self, reason: &'static str) {
        if self.report.requested {
            self.report.deferred = Some(reason);
            self.report.next_after = None;
            self.ids.clear();
        }
    }
    pub fn candidate(&mut self, id: &str, options: &ReclaimOptions) {
        if self.report.requested
            && self.report.deferred.is_none()
            && valid_id(id)
            && options.after_blob.as_deref().is_none_or(|after| id > after)
        {
            self.ids.insert(id.into());
            if self.ids.len() > options.max_blobs {
                self.ids.pop_last();
                self.report.next_after = self.ids.last().cloned();
            }
            self.report.examined = self.ids.len();
        }
    }
    pub fn pending(&self) -> bool {
        !self.ids.is_empty()
    }
    pub fn boundary(&mut self) {
        self.carry.clear();
    }

    pub fn mark_summary(&mut self, ids: &[[u8; 32]]) {
        self.ids.retain(|name| {
            let mut id = [0; 32];
            hex::decode_to_slice(name, &mut id).is_err() || ids.binary_search(&id).is_err()
        });
        self.report.referenced = self.report.examined - self.ids.len();
    }

    // PC04 rows, catalogs and TX01 changes all use compact serde_json with
    // literal ASCII reference keys and lowercase hex IDs. Scan the verified
    // bytes, including whole parent segments and overwritten WAL versions.
    // Extra matches (for example unused parent pages) only delay collection.
    pub fn mark(&mut self, chunk: &[u8]) {
        if self.ids.is_empty() && self.builder.is_none() {
            return;
        }
        const TAG: &[u8] = b"\"$pulse\":\"";
        const WIDTH: usize = TAG.len() + 64;
        fn scan(ids: &mut BTreeSet<String>, builder: &mut Option<blob_refs::Builder>, buf: &[u8]) {
            if buf.len() < WIDTH || !buf.contains(&b'$') {
                return;
            }
            for w in buf.windows(WIDTH) {
                if w[1] == b'$'
                    && w.starts_with(TAG)
                    && let Ok(id) = std::str::from_utf8(&w[TAG.len()..])
                {
                    ids.remove(id);
                    if builder.as_mut().is_some_and(|b| !b.record(id)) {
                        *builder = None;
                    }
                }
            }
        }
        if !self.carry.is_empty() {
            self.carry
                .extend_from_slice(&chunk[..chunk.len().min(WIDTH - 1)]);
            scan(&mut self.ids, &mut self.builder, &self.carry);
        }
        scan(&mut self.ids, &mut self.builder, chunk);
        if chunk.len() >= WIDTH - 1 {
            self.carry.clear();
            self.carry
                .extend_from_slice(&chunk[chunk.len() - (WIDTH - 1)..]);
        } else if self.carry.len() >= WIDTH {
            self.carry.drain(..self.carry.len() - (WIDTH - 1));
        } else if self.carry.is_empty() {
            self.carry.extend_from_slice(chunk);
        }
        self.report.referenced = self.report.examined - self.ids.len();
    }

    pub fn preflight(&self, dir: &Path, io: &mut Verify) -> Result<Vec<(PathBuf, u64)>> {
        let mut files = Vec::new();
        for id in &self.ids {
            let path = dir.join(id);
            let Some(len) = regular(&path)? else { continue };
            if len <= 32768 || len > MAX as u64 {
                continue;
            }
            // Reject damage or a misleading filename. Never follow symlinks.
            let mut f = io.checked_file(&path, id, None)?;
            f.rewind()?;
            let mut first = [0];
            f.read_exact(&mut first)?;
            if !matches!(first[0], b'"' | b'[' | b'{') {
                continue;
            }
            files.push((path, len));
        }
        Ok(files)
    }
    pub fn finish(
        &mut self,
        files: Vec<(PathBuf, u64)>,
        apply: bool,
        authorize: &impl Fn() -> Result<()>,
    ) -> Result<()> {
        for (path, len) in files {
            if apply {
                authorize()?;
            }
            // Never take the WAL lock under the blob gate. No hashing or
            // directory flush happens while a new blob writer is waiting.
            let gate = self.tracker.gate.lock().map_err(|_| Error::Unknown)?;
            if gate.version != self.version || gate.writers != 0 {
                self.report.deferred = Some("concurrent blob write");
                self.report.next_after = None;
                break;
            }
            if apply {
                fs::remove_file(&path)?;
                self.report.removed_bytes += len;
            }
            self.report.eligible_files += 1;
            self.report.eligible_bytes += len;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn references_survive_every_chunk_boundary() -> Result<()> {
        let id = "ab".repeat(32);
        let data = serde_json::to_vec(&json!({"body":{"$pulse":id,"bytes":40960}}))?;
        let tracker = Arc::new(Blobs::default());
        let opts = ReclaimOptions {
            blobs: true,
            ..Default::default()
        };
        for width in 1..=data.len() {
            let mut sweep = Sweep::begin(&tracker, true)?;
            sweep.candidate(&id, &opts);
            for chunk in data.chunks(width) {
                sweep.mark(chunk);
            }
            assert_eq!(sweep.report.referenced, 1, "width {width}");
        }
        Ok(())
    }
}

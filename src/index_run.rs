//! Disposable sorted runs. A large committed index can reuse its final run
//! on restart. The WAL always contains the complete logical CREATE INDEX.
//! PR01 and PR02 files are optional and never referenced by a PC04 manifest.
use super::*;
use crate::model::Change;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufReader, BufWriter, Write},
    path::Path,
};
use tempfile::TempPath;

const PREFIX: &str = "pulse-index-";
const SUFFIX: &str = ".pidx";
const NONCE: usize = 24;
const MAX_DIRECTORY: u64 = 256 << 20;
const MAGIC: &[u8; 4] = b"PR01";
const DICTIONARY: &[u8; 4] = b"PR02";

#[derive(Serialize, Deserialize)]
struct Hint {
    file: String,
    sha256: String,
    bytes: u64,
}

fn reserved(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|n| n.strip_suffix(SUFFIX))
        .is_some_and(|id| id.len() == NONCE && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

// TempPath unlinks an abandoned build. Only publication can leave its name
// for the next process. Pinned readers own the open file, not its name.
pub(super) struct Run {
    usage: crate::pool::IndexScratch,
    backwards: bool,
    hint: Option<Hint>,
    pending: Mutex<Option<TempPath>>,
}
impl Run {
    pub(super) fn end(&self, pages: &[Page], i: usize, file_end: u64) -> u64 {
        let next = if self.backwards {
            i.checked_sub(1)
        } else {
            Some(i + 1)
        };
        next.and_then(|n| pages.get(n))
            .map_or(file_end, |p| p.offset)
    }
}

struct Output {
    denied: bool,
    file: File,
    hash: Option<Sha256>,
    usage: crate::pool::IndexScratch,
}
impl Write for Output {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.usage.grow(data.len() as u64).map_err(|e| {
            self.denied = true;
            std::io::Error::other(e)
        })?;
        self.file.write_all(data)?;
        if let Some(hash) = &mut self.hash {
            hash.update(data);
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl Output {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let r = self.write_all(bytes);
        if self.denied {
            return Err(Error::TempLimit);
        }
        Ok(r?)
    }
    fn directory(&mut self, pages: &[Page]) -> Result<()> {
        let result = (|| -> Result<()> {
            let mut writer = BufWriter::with_capacity(TARGET, &mut *self);
            serde_json::to_writer(&mut writer, pages)?;
            writer.flush()?;
            Ok(())
        })();
        if self.denied {
            return Err(Error::TempLimit);
        }
        result
    }
}

pub(super) fn write(
    keys: impl Iterator<Item = Result<String>>,
    pool: &Arc<Pool>,
    seq: u64,
    merge: bool,
    last_run: bool,
) -> Result<Rows> {
    // Intermediate files and replay fallbacks remain anonymous. Create the
    // final file in place, avoiding a second copy or a cross-volume rename.
    let named = if last_run {
        pool.run_dir.get().and_then(|dir| {
            tempfile::Builder::new()
                .prefix(PREFIX)
                .suffix(SUFFIX)
                .rand_bytes(NONCE)
                .tempfile_in(dir)
                .ok()
        })
    } else {
        None
    };
    let (file, mut pending) = match named {
        Some(f) => {
            let (file, p) = f.into_parts();
            (file, Some(p))
        }
        None => (tempfile::tempfile()?, None),
    };
    let mut out = Output {
        denied: false,
        file,
        hash: pending.as_ref().map(|_| Sha256::new()),
        usage: pool.index_scratch(0)?,
    };
    let target = if last_run { TARGET } else { TARGET / 2 };
    let _buffers = pool.transient.transient(6 * TARGET)?;
    // Initial batches arrive in descending order. Preserve ascending keys
    // inside each page and place the lowest page at the end of the file.
    // A merge can then release entire suffixes as it consumes the run.
    let backwards = !merge && !last_run;
    let mut reverse = Vec::new();
    let mut staged = 0;
    let mut raw = Vec::with_capacity(target + 2048);
    let mut packed = Vec::new();
    let mut pages = Vec::new();
    let mut count = 0u32;
    let mut logical = 0;
    let mut skip_codec = 0;
    let mut input = keys.peekable();
    while let Some(entry) = input.next() {
        let mut key = entry?;
        if key.len() > MAX_INDEX {
            fail!("index key too large")
        }
        if backwards {
            staged += 4 + key.len();
            reverse.push(key);
            if staged < target && input.peek().is_some() {
                continue;
            }
            staged = 0;
            key = reverse.pop().ok_or(Error::Unknown)?;
        }
        loop {
            raw.extend((key.len() as u32).to_le_bytes());
            raw.extend_from_slice(key.as_bytes());
            count += 1;
            let Some(next) = reverse.pop() else { break };
            key = next;
        }
        if raw.len() < target && input.peek().is_some() {
            continue;
        }
        let length = raw.len() as u32;
        logical += length as u64;
        // Bound codec workspace and never store a block larger than its input.
        let mut compressed = 0;
        if skip_codec > 0 {
            skip_codec -= 1;
        } else if raw.len() <= 2 * TARGET {
            packed.resize(lz4_flex::block::get_maximum_output_size(raw.len()), 0);
            let n = lz4_flex::block::compress_into(&raw, &mut packed)
                .map_err(|_| invalid("index compression failed"))?;
            // Sample again after a short stretch of incompressible data.
            if n * 20 >= raw.len() * 19 {
                skip_codec = 15;
            } else {
                compressed = n;
            }
        }
        let dictionary =
            compressed == 0 && raw.len() <= 2 * TARGET && alphabet::pack(&raw, &mut packed);
        let key = HighKey::new(key);
        pages.push(Page {
            charge: Page::reserve(pool, &key)?,
            packed: dictionary,
            file: None,
            offset: out.usage.bytes,
            length,
            count,
            last: key,
            crc: crc32fast::hash(&raw),
        });
        if dictionary {
            out.append(&packed)?;
        } else if compressed != 0 {
            out.append(&packed[..compressed])?;
        } else {
            out.append(&raw)?;
        }
        raw.clear();
        count = 0;
    }
    if backwards {
        pages.reverse();
    }
    let end = out.usage.bytes;
    let hint = if let Some(path) = &pending {
        out.directory(&pages)?;
        let size = out.usage.bytes - end;
        out.append(&size.to_le_bytes())?;
        out.append(if pages.iter().any(|p| p.packed) {
            DICTIONARY
        } else {
            MAGIC
        })?;
        if size <= MAX_DIRECTORY {
            Some(Hint {
                file: path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| reserved(s))
                    .ok_or_else(|| invalid("invalid run name"))?
                    .to_owned(),
                sha256: hex::encode(out.hash.take().ok_or(Error::Unknown)?.finalize()),
                bytes: out.usage.bytes,
            })
        } else {
            // An unusually large high-key directory can still be used locally.
            pending = None;
            None
        }
    } else {
        None
    };
    let segment = Segment::open(out.file, pool.clone(), seq, String::new(), end)?;
    out.usage.complete(logical, merge);
    let run = Run {
        usage: out.usage,
        backwards,
        hint,
        pending: Mutex::new(pending),
    };
    bind(segment, pages, run)
}

fn bind(segment: Arc<Segment>, mut pages: Vec<Page>, run: Run) -> Result<Rows> {
    let mut len = 0usize;
    for (i, p) in pages.iter().enumerate() {
        let end = run.end(&pages, i, segment.end);
        let first = if run.backwards {
            i + 1 == pages.len()
        } else {
            i == 0
        };
        if p.file.is_some()
            || (first && p.offset != 0)
            || end <= p.offset
            || end - p.offset > p.length as u64
            || p.length as usize > MAX_INDEX + TARGET + 4
            || p.count == 0
            || p.count > p.length / 7
            || p.last.len() == 0
            || p.last.len() > MAX_INDEX
            || i > 0 && !pages[i - 1].last.before(&p.last.text())
        {
            fail!("invalid run directory")
        }
        len = len
            .checked_add(p.count as usize)
            .ok_or_else(|| invalid("run count overflow"))?;
    }
    if pages.is_empty() {
        fail!("empty index run")
    }
    pages.shrink_to_fit();
    if !run.backwards {
        HighKey::share(&mut pages, &segment.pool.metadata);
    }
    let base = Base {
        pass: Default::default(),
        files: Arc::new(Files::from([(String::new(), segment)])),
        scratch: Some(run),
        index: true,
        pages,
    };
    Ok(Rows {
        base: Some(Arc::new(base)),
        len,
        ..Default::default()
    })
}

fn reopen(dir: &Path, hint: Hint, pool: &Arc<Pool>, seq: u64) -> Result<Rows> {
    if !reserved(&hint.file) || hint.bytes < 12 {
        fail!("invalid run hint")
    }
    let path = dir.join(&hint.file);
    if !path.symlink_metadata()?.is_file() {
        fail!("invalid run file")
    }
    let mut file = File::open(path)?;
    if file.metadata()?.len() != hint.bytes {
        fail!("run length mismatch")
    }
    // Verify the exact bytes recorded at build time before trusting
    // the footer or allocating directory entries. Keep the same open handle.
    let mut hash = Sha256::new();
    let mut buf = vec![0; TARGET];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if hex::encode(hash.finalize()) != hint.sha256 {
        fail!("run checksum mismatch")
    }
    file.seek(SeekFrom::End(-12))?;
    let mut size = [0; 8];
    let mut format = [0; 4];
    file.read_exact(&mut size)?;
    file.read_exact(&mut format)?;
    let size = u64::from_le_bytes(size);
    if (&format != MAGIC && &format != DICTIONARY)
        || size > MAX_DIRECTORY
        || size >= hint.bytes - 12
    {
        fail!("invalid run footer")
    }
    let end = hint.bytes - 12 - size;
    file.seek(SeekFrom::Start(end))?;
    let pages: Vec<Page> = decode_directory(pool, || {
        Ok(serde_json::from_reader(BufReader::new(
            (&mut file).take(size),
        ))?)
    })?;
    if pages.iter().any(|p| p.packed) != (&format == DICTIONARY) {
        fail!("wrong index codec")
    }
    let segment = Segment::open(file, pool.clone(), seq, String::new(), end)?;
    let run = Run {
        usage: pool.index_scratch(hint.bytes)?,
        backwards: false,
        hint: Some(hint),
        pending: Mutex::new(None),
    };
    bind(segment, pages, run)
}

impl Rows {
    // Take exclusive ownership before shrinking anything. Only an unpublished
    // intermediate run is eligible. A failed merge discards all its inputs.
    pub(super) fn merge_keys(self) -> Result<impl Iterator<Item = Result<String>>> {
        let mut base = self
            .base
            .and_then(Arc::into_inner)
            .ok_or_else(|| invalid("shared merge input"))?;
        if base.scratch.as_ref().is_none_or(|r| r.hint.is_some()) || !self.delta.is_empty() {
            fail!("invalid merge input")
        }
        let mut block: Option<Arc<Block>> = None;
        let (mut i, mut j) = (0, 0);
        Ok(std::iter::from_fn(move || {
            if block.as_ref().is_none_or(|b| j == b.offsets.len()) {
                let page = base.pages.get(i)?;
                let b = match base.load(i, true) {
                    Ok(b) => b,
                    Err(e) => return Some(Err(e)),
                };
                if let Some(run) = &mut base.scratch
                    && run.backwards
                    && run.usage.bytes.saturating_sub(page.offset) >= 256 << 10
                    && let Some(source) = base.files.get(page.stem())
                    && let Ok(file) = source.file.lock()
                    && file.set_len(page.offset).is_ok()
                {
                    run.usage.trim(page.offset);
                }
                block = Some(b);
                i += 1;
                j = 0;
            }
            let key = block.as_ref()?.frame(j).0.to_owned();
            j += 1;
            Some(Ok(key))
        }))
    }

    fn run(&self) -> Option<&Run> {
        self.base.as_ref()?.scratch.as_ref()
    }
    // A concurrent checkpoint may replace the table layout at the same
    // sequence. Reapply later mutations to the original sorted base exactly once.
    pub(crate) fn initial_run(&self) -> Option<Self> {
        self.run()?;
        let base = self.base.as_ref()?;
        Some(Self {
            base: Some(base.clone()),
            len: base.pages.iter().map(|p| p.count as usize).sum(),
            ..Default::default()
        })
    }
}
impl State {
    // The existing index action and its adjacent audit are in one checked
    // WAL frame. Older readers ignore the optional build details and rebuild.
    pub(crate) fn index_audit(&self, t: &str, c: &str) -> Result<Value> {
        let idx = self
            .get(t)?
            .idx
            .get(c)
            .ok_or_else(|| invalid("missing index"))?;
        Ok(json!({"table":t,"columns":c,"entries":idx.len(),
            "run":idx.run().and_then(|r|r.hint.as_ref())}))
    }
    pub(crate) fn replay_frame(&mut self, changes: &[Change], dir: &Path, seq: u64) -> Result<()> {
        for (i, change) in changes.iter().enumerate() {
            if let Change::Index(t, c) = change {
                let info = match changes.get(i + 1) {
                    Some(Change::Audit(a)) if a["action"] == "index" && a["seq"] == seq => {
                        &a["build"]
                    }
                    _ => &Value::Null,
                };
                if info["table"] == *t
                    && info["columns"] == *c
                    && let Ok(hint) = serde_json::from_value(info["run"].clone())
                    && let Some(idx) = match reopen(dir, hint, &self.pool, seq) {
                        Ok(idx) => Some(idx),
                        Err(e @ (Error::TempLimit | Error::MetadataLimit)) => return Err(e),
                        Err(_) => None,
                    }
                    && info["entries"] == idx.len()
                    && idx.len() <= self.get(t)?.rows.len()
                {
                    self.create_index(t, c, Some(idx))?;
                    continue;
                }
                self.pool.rebuild();
            }
            self.change(change)?;
        }
        self.seq = seq;
        Ok(())
    }
    pub(crate) fn published_runs(&self, changes: &[Change]) {
        for change in changes {
            if let Change::Index(t, c) = change
                && let Some(run) = self
                    .tables
                    .get(t)
                    .and_then(|tab| tab.idx.get(c))
                    .and_then(Rows::run)
                && let Some(mut pending) =
                    run.pending.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                pending.disable_cleanup(true);
            }
        }
    }
    fn run_names(&self) -> impl Iterator<Item = &str> {
        self.tables
            .values()
            .flat_map(|t| t.idx.values())
            .filter_map(|idx| Some(idx.run()?.hint.as_ref()?.file.as_str()))
    }
    pub(crate) fn retire_runs(&self, dir: &Path) {
        for file in self.run_names() {
            let _ = fs::remove_file(dir.join(file));
        }
    }
    // Only the exclusive writer does orphan cleanup, after successful recovery
    // and before accepting clients. Never follow symlinks or sweep other files.
    pub(crate) fn clean_runs(&self, dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let active = self.run_names().collect::<std::collections::BTreeSet<_>>();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && reserved(name)
                && !active.contains(name)
                && entry.file_type().is_ok_and(|f| f.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

//! Immutable sorted row and membership pages plus a persistent overlay of later writes.
//! The sparse directory has one high key per block. Point reads and index probes enter
//! the shared cache. Scans recheck the underlying bytes even on cache hits.
use crate::{
    Error, Result, fail,
    model::{Record, State, invalid},
    pool::{Body, Pool},
};
use imbl::{OrdMap, ordmap::DiffItem};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Bound::{self, Excluded, Included, Unbounded},
    sync::{Arc, Mutex},
};

pub(crate) const MAX_ROW: usize = 32 << 20;
const MAX_INDEX: usize = MAX_ROW + 2048;
const TARGET: usize = 64 << 10;
const HEADER: usize = 14;
#[path = "alphabet.rs"]
mod alphabet;
#[path = "high_key.rs"]
mod high_key;
use high_key::HighKey;

#[derive(Serialize, Deserialize)]
#[serde(remote = "Self")]
pub(crate) struct Page {
    #[serde(skip)]
    charge: Option<crate::budget::Lease>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    packed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<Arc<str>>,
    offset: u64,
    length: u32,
    count: u32,
    last: HighKey,
    crc: u32,
}
impl Page {
    fn reserve(pool: &Pool, last: &HighKey) -> Result<Option<crate::budget::Lease>> {
        Ok(Some(pool.metadata.lease(Self::cost(last))?))
    }
    fn cost(last: &HighKey) -> usize {
        size_of::<Page>() + last.stored()
    }
    fn stem(&self) -> &str {
        self.file.as_deref().unwrap_or_default()
    }
}

// Serde builds nested maps and vectors before binding a directory. Reserve
// each entry during synchronous decode so a small quota can stop a large
// catalog early. Scope the store to this decoder, including on unwind.
struct DecodeBudget {
    budget: Arc<crate::budget::Budget>,
    denied: bool,
}
thread_local! {
    static DECODER: std::cell::RefCell<Option<DecodeBudget>> = const { std::cell::RefCell::new(None) };
}
pub(crate) fn decode_directory<T>(pool: &Pool, f: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Restore(Option<DecodeBudget>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DECODER.replace(self.0.take());
        }
    }
    let _guard = Restore(DECODER.replace(Some(DecodeBudget {
        budget: pool.metadata.clone(),
        denied: false,
    })));
    let result = f();
    if DECODER.with_borrow(|slot| slot.as_ref().is_some_and(|d| d.denied)) {
        return Err(Error::MetadataLimit);
    }
    result
}
impl Serialize for Page {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        Page::serialize(self, s)
    }
}
impl<'de> Deserialize<'de> for Page {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut page = Page::deserialize(d)?;
        DECODER.with_borrow_mut(|slot| {
            let scope = slot
                .as_mut()
                .ok_or_else(|| serde::de::Error::custom("unscoped page directory"))?;
            page.charge = Some(scope.budget.lease(Page::cost(&page.last)).map_err(|e| {
                scope.denied = true;
                serde::de::Error::custom(e)
            })?);
            Ok(page)
        })
    }
}
pub(crate) type Directory = BTreeMap<String, Vec<Page>>;
pub(crate) struct Segment {
    digest: String,
    end: u64,
    file: Mutex<File>,
    pub file_bytes: u64,
    pool: Arc<Pool>,
    id: u64,
    seq: u64,
}
type Files = BTreeMap<String, Arc<Segment>>;
fn source_file<'a>(files: &'a Files, name: &str) -> Result<&'a Arc<Segment>> {
    files
        .get(name)
        .ok_or_else(|| invalid("unknown page source"))
}
// A caller may use a successful pass only if that pass began after it
// requested verification. Arrivals during I/O need the next pass. The
// mutex serializes only verification, never predicate or aggregate work.
#[derive(Default)]
struct ScanPass {
    started: std::sync::atomic::AtomicU64,
    progress: Mutex<(u64, std::sync::Weak<Mutex<()>>)>,
}
impl ScanPass {
    fn arrive(&self) -> u64 {
        self.started.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn run(&self, seen: u64, verify: impl FnOnce() -> Result<()>) -> Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        // Wait on a particular pass. Later passes must not delay readers
        // whose verification already succeeded.
        loop {
            let mut progress = self.progress.lock().map_err(|_| Error::Unknown)?;
            if progress.0 > seen {
                return Ok(());
            }
            if let Some(pass) = progress.1.upgrade() {
                drop(progress);
                drop(pass.lock().map_err(|_| Error::Unknown)?);
                continue;
            }
            let pass = Arc::new(Mutex::new(()));
            let _guard = pass.lock().map_err(|_| Error::Unknown)?;
            progress.1 = Arc::downgrade(&pass);
            let ticket = self.started.fetch_add(1, SeqCst) + 1;
            drop(progress);
            let result = verify();
            let mut progress = self.progress.lock().map_err(|_| Error::Unknown)?;
            progress.1 = Default::default();
            if result.is_ok() {
                progress.0 = ticket;
            }
            return result;
        }
    }
}

struct Base {
    pass: ScanPass,
    // A sorted CREATE INDEX run is never a durable checkpoint dependency.
    scratch: Option<index_run::Run>,
    files: Arc<Files>,
    index: bool,
    pages: Vec<Page>,
}

pub(crate) struct Block {
    pub transient: Option<crate::budget::Lease>,
    transient_budget: Arc<crate::budget::Budget>,
    decoded_budget: Option<Arc<crate::budget::Budget>>,
    directory: Option<Arc<std::path::PathBuf>>,
    pub charge: Option<crate::budget::Lease>,
    pub data: Box<[u8]>,
    offsets: Box<[u32]>,
    index: bool,
}
impl Block {
    pub fn size(&self) -> usize {
        self.data.len() + 4 * self.offsets.len()
    }
    // Keep verification identical for materialized pages and borrowed scan buffers.
    fn validate(
        data: &[u8],
        page: &Page,
        lower: Option<&str>,
        seq: u64,
        index: bool,
        mut on_frame: impl FnMut(u32),
    ) -> Result<()> {
        if crc32fast::hash(data) != page.crc {
            fail!("page checksum mismatch at {}", page.offset)
        }
        let minimum = if index { 7 } else { HEADER + 3 };
        if page.count == 0 || page.count as usize > data.len() / minimum {
            fail!("impossible page count")
        }
        let mut count = 0;
        let mut pos = 0;
        let mut previous = lower;
        while pos < data.len() {
            let frame = &data[pos..];
            let (header, k, n) = if index {
                if frame.len() < 4 {
                    fail!("short index frame")
                }
                let k = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
                if !(3..=MAX_INDEX).contains(&k) {
                    fail!("invalid membership size")
                }
                (4, k, 0)
            } else {
                if frame.len() < HEADER {
                    fail!("short page frame")
                }
                let k = u16::from_le_bytes(frame[..2].try_into().unwrap()) as usize;
                let n = u32::from_le_bytes(frame[2..6].try_into().unwrap()) as usize;
                let version = u64::from_le_bytes(frame[6..HEADER].try_into().unwrap());
                if !(1..=1024).contains(&k) || !(2..=MAX_ROW).contains(&n) || version > seq {
                    fail!("invalid row frame")
                }
                (HEADER, k, n)
            };
            if header + k + n > frame.len() {
                fail!("truncated page frame")
            }
            let key = std::str::from_utf8(&frame[header..header + k])
                .map_err(|_| invalid("invalid key encoding"))?;
            if index
                && !key.split_once('\0').is_some_and(|(v, k)| {
                    !v.is_empty() && (1..=1024).contains(&k.len()) && !k.contains('\0')
                })
            {
                fail!("invalid membership")
            }
            if previous.is_some_and(|p| p >= key) {
                fail!("unsorted page")
            }
            previous = Some(key);
            on_frame(pos as u32);
            count += 1;
            pos += header + k + n;
        }
        if previous != Some(page.last.text().as_ref()) || count != page.count {
            fail!("page directory mismatch")
        }
        Ok(())
    }
    fn parse(
        data: Vec<u8>,
        page: &Page,
        lower: Option<&str>,
        seq: u64,
        index: bool,
    ) -> Result<Self> {
        let mut offsets = Vec::new();
        Self::validate(&data, page, lower, seq, index, |offset| {
            if offset == 0 {
                offsets.reserve_exact(page.count as usize);
            }
            offsets.push(offset)
        })?;
        Ok(Self {
            directory: None,
            transient: None,
            transient_budget: Arc::default(),
            decoded_budget: None,
            charge: None,
            data: data.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
            index,
        })
    }
    fn key_bytes(&self, offset: u32) -> &[u8] {
        let b = &self.data[offset as usize..];
        let (header, n) = if self.index {
            (4, u32::from_le_bytes(b[..4].try_into().unwrap()) as usize)
        } else {
            (
                HEADER,
                u16::from_le_bytes(b[..2].try_into().unwrap()) as usize,
            )
        };
        &b[header..header + n]
    }
    pub(crate) fn frame(&self, index: usize) -> (&str, u64, &[u8]) {
        let start = self.offsets[index];
        // parse validated every key before constructing this immutable block.
        let key = std::str::from_utf8(self.key_bytes(start)).expect("validated key");
        if self.index {
            return (key, 0, &[]);
        }
        let end = self
            .offsets
            .get(index + 1)
            .map_or(self.data.len(), |p| *p as usize);
        let b = &self.data[start as usize..end];
        let seq = u64::from_le_bytes(b[6..HEADER].try_into().unwrap());
        (key, seq, &b[HEADER + key.len()..])
    }
}
// A range reader can own a cursor on its current segment. A failed
// reopen simply uses the original, locked handle for that segment.
#[derive(Default)]
struct RangeReader {
    #[cfg(windows)]
    private: bool,
    #[cfg(windows)]
    cursor: Option<(u64, Option<File>)>,
}
impl RangeReader {
    fn new(_private: bool) -> Self {
        Self {
            #[cfg(windows)]
            private: _private,
            #[cfg(windows)]
            cursor: None,
        }
    }
    fn read(&mut self, s: &Segment, offset: u64, buf: &mut [u8]) -> Result<()> {
        #[cfg(windows)]
        if self.private {
            if self.cursor.as_ref().is_none_or(|(id, _)| *id != s.id) {
                let locked = s.file.lock().map_err(|_| Error::Unknown)?;
                self.cursor = Some((s.id, pulsedb_winfs::scan_reader(&locked).ok()));
            }
            if let Some((_, Some(file))) = &mut self.cursor {
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(buf)?;
                return Ok(());
            }
        }
        let mut file = s.file.lock().map_err(|_| Error::Unknown)?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)?;
        Ok(())
    }
}
pub(crate) static SCAN_WORKERS: Mutex<()> = Mutex::new(());
impl Base {
    // Overlap page validation with reading the next range on large scans.
    // Only one scan can enlist helpers process-wide. Other callers proceed
    // serially without waiting. Windows helpers have independent cursors.
    fn verify(&self, mut check: impl FnMut() -> Result<()>) -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        let n = self.pages.len();
        if n < 128 {
            return self.verify_range(0..n, check);
        }
        let bytes = self.pages.iter().map(|p| u64::from(p.length)).sum::<u64>();
        let max = if cfg!(windows) { 8 } else { 2 };
        let lanes = (bytes / (4 << 20)).min(max) as usize;
        if lanes < 2 {
            return self.verify_range(0..n, check);
        }
        let Ok(_slot) = SCAN_WORKERS.try_lock() else {
            return self.verify_range(0..n, check);
        };
        let stop = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut end = n;
            for lane in (1..lanes).rev() {
                let start = n * lane / lanes;
                let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                    self.verify_range(start..end, || {
                        if stop.load(Relaxed) {
                            Err(Error::Unknown)
                        } else {
                            Ok(())
                        }
                    })
                });
                // A failed spawn leaves the unassigned prefix to the caller.
                let Ok(worker) = worker else { break };
                workers.push(worker);
                end = start;
            }
            let mut result = self.verify_range(0..end, &mut check);
            for worker in workers.into_iter().rev() {
                if result.is_err() {
                    stop.store(true, Relaxed);
                }
                result = result.and(worker.join().unwrap_or(Err(Error::Unknown)));
            }
            result?;
            check()
        })
    }
    // Only the typed scan path uses this. Read contiguous plain pages once
    // per window, then validate each against its own directory entry.
    fn verify_range(
        &self,
        range: std::ops::Range<usize>,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        const WINDOW: usize = 512 << 10;
        let mut buf = Vec::new();
        let mut i = range.start;
        let mut reader = RangeReader::new(range.start != 0);
        while i < range.end {
            check()?;
            let first = &self.pages[i];
            if self.scratch.is_some() || first.packed || first.length as usize > WINDOW {
                self.load(i, true)?;
                i += 1;
                continue;
            }
            let s = source_file(&self.files, first.stem())?;
            let mut size = first.length as usize;
            let mut end = i + 1;
            for page in &self.pages[end..range.end] {
                if page.packed
                    || page.stem() != first.stem()
                    || page.length as usize > WINDOW - size
                    || first.offset.checked_add(size as u64) != Some(page.offset)
                {
                    break;
                }
                size += page.length as usize;
                end += 1;
            }
            if buf.len() < size {
                buf.resize(size, 0);
            }
            reader.read(s, first.offset, &mut buf[..size])?;
            s.pool.record_page_read(size);
            let mut start = 0;
            for j in i..end {
                let page = &self.pages[j];
                let next = start + page.length as usize;
                Block::validate(
                    &buf[start..next],
                    page,
                    j.checked_sub(1)
                        .map(|p| self.pages[p].last.text())
                        .as_deref(),
                    s.seq,
                    self.index,
                    |_| {},
                )?;
                start = next;
            }
            i = end;
        }
        Ok(())
    }
    fn load(&self, i: usize, scan: bool) -> Result<Arc<Block>> {
        self.load_with(i, scan, &mut RangeReader::default())
    }
    fn load_with(&self, i: usize, scan: bool, reader: &mut RangeReader) -> Result<Arc<Block>> {
        let page = self
            .pages
            .get(i)
            .ok_or_else(|| invalid("page number outside directory"))?;
        let s = source_file(&self.files, page.stem())?;
        s.pool.block((s.id, page.offset), self.index, scan, || {
            // Only private runs can have compressed pages. Directory lengths
            // and page CRCs always describe the uncompressed frames.
            let stored = if let Some(run) = &self.scratch {
                run.end(&self.pages, i, s.end)
                    .checked_sub(page.offset)
                    .filter(|n| *n > 0 && *n <= page.length as u64)
                    .ok_or_else(|| invalid("invalid run offset"))? as usize
            } else {
                page.length as usize
            };
            let charge = s
                .pool
                .transient
                .transient(page.length as usize + page.count as usize * 4)?;
            let _compressed = if page.packed || stored < page.length as usize {
                s.pool.transient.transient(stored)?
            } else {
                None
            };
            let mut data = vec![0; stored];
            reader.read(s, page.offset, &mut data)?;
            if page.packed {
                let mut raw = vec![0; page.length as usize];
                if !alphabet::unpack(&data, &mut raw) {
                    fail!("invalid dictionary page")
                }
                data = raw;
            } else if stored < page.length as usize {
                let mut raw = vec![0; page.length as usize];
                if lz4_flex::block::decompress_into(&data, &mut raw).ok() != Some(raw.len()) {
                    fail!("invalid compressed index page")
                }
                data = raw;
            }
            let mut block = Block::parse(
                data,
                page,
                i.checked_sub(1)
                    .map(|p| self.pages[p].last.text())
                    .as_deref(),
                s.seq,
                self.index,
            )?;
            block.directory = s.pool.directory.get().cloned();
            block.transient = charge;
            block.transient_budget = s.pool.transient.clone();
            block.decoded_budget = s.pool.memory.as_ref().map(|g| g.decoded.clone());
            Ok(block)
        })
    }
    fn find(&self, key: &str) -> Result<Option<(Arc<Block>, usize)>> {
        let i = self.pages.partition_point(|p| p.last.before(key));
        if i == self.pages.len() {
            return Ok(None);
        }
        let block = self.load(i, false)?;
        let j = block
            .offsets
            .partition_point(|pos| block.key_bytes(*pos) < key.as_bytes());
        Ok((j < block.offsets.len() && block.frame(j).0 == key).then_some((block, j)))
    }
}

#[derive(Clone)]
enum Payload {
    Record(Arc<Body>),
    Member,
}
#[derive(Clone)]
struct Version {
    _charge: Arc<crate::budget::Lease>,
    seq: u64,
    body: Option<Payload>,
}
impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.seq == other.seq
    }
}
#[derive(Default, Clone)]
pub(crate) struct Rows {
    pub(crate) scan_columns: crate::query::scan::Columns,
    shape: layout::Shape,
    split: bool,
    pub(crate) pending_version: Option<String>,
    base: Option<Arc<Base>>,
    delta: OrdMap<String, Version>,
    len: usize,
}
impl State {
    pub fn page_stats(&self) -> Result<serde_json::Value> {
        let mut stats = self.pool.stats()?;
        stats["directory_pages"] =
            serde_json::json!(self.tables.values().map(|t| t.rows.pages()).sum::<usize>());
        stats["small_page_tables"] =
            serde_json::json!(self.tables.values().filter(|t| t.rows.shape.small).count());
        stats["overlay_keys"] = serde_json::json!(
            self.tables
                .values()
                .map(|t| t.rows.pending())
                .sum::<usize>()
        );
        let indexes = || {
            self.tables
                .values()
                .flat_map(|t| t.idx.values().chain(t.composites.values().map(|i| &i.rows)))
        };
        stats["index_pages"] = serde_json::json!(indexes().map(Rows::pages).sum::<usize>());
        stats["index_overlay_keys"] =
            serde_json::json!(indexes().map(Rows::pending).sum::<usize>());
        stats["index_memberships"] = serde_json::json!(indexes().map(Rows::len).sum::<usize>());
        stats["legacy_composite_ranks"] = serde_json::json!(
            self.tables
                .values()
                .flat_map(|t| t.composites.values())
                .filter(|i| !i.compact)
                .count()
        );
        stats["incremental_depth"] = serde_json::json!(self.generation);
        Ok(stats)
    }
}
type Item = (String, u64, Arc<Record>);
pub(crate) enum RowRef<'a> {
    Member,
    Disk(Arc<Block>, usize),
    Recent(&'a Body),
}
impl RowRef<'_> {
    fn read(self) -> Result<Arc<Record>> {
        match self {
            Self::Disk(block, i) => block.record(i, false),
            Self::Recent(body) => body.read(),
            Self::Member => fail!("expected row"),
        }
    }
    fn append(self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Disk(block, i) => out.extend_from_slice(block.frame(i).2),
            Self::Recent(body) => body.append(out)?,
            Self::Member => fail!("expected row"),
        }
        Ok(())
    }
}
impl Rows {
    // Older row frames are immutable. Expose a reserved initial version until
    // the background job or an ordinary writer materializes a positive token.
    fn visible(&self, row: Arc<Record>) -> Arc<Record> {
        if let Some(c) = &self.pending_version
            && row.get(c).is_none()
        {
            return Arc::new(Record::patch(
                Some(&row),
                &BTreeMap::from([(c.clone(), serde_json::json!(0))]),
            ));
        }
        row
    }
    pub(crate) fn after(&self, key: &str) -> impl Iterator<Item = Result<Arc<Record>>> + '_ {
        let start = self
            .base
            .as_ref()
            .map_or(0, |b| b.pages.partition_point(|p| p.last.before(key)));
        self.range(
            Excluded(key.to_owned()),
            Unbounded,
            start..self.pages(),
            true,
        )
        .map(|item| Ok(self.visible(item?.2.read()?)))
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn pages(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.pages.len())
    }
    pub fn pending(&self) -> usize {
        self.delta.len()
    }
    pub fn get(&self, key: &str) -> Result<Option<Arc<Record>>> {
        self.point(key, false)
    }
    pub fn point(&self, key: &str, defer: bool) -> Result<Option<Arc<Record>>> {
        if let Some(v) = self.delta.get(key) {
            return match &v.body {
                Some(Payload::Record(b)) => Ok(Some(self.visible(b.read()?))),
                Some(Payload::Member) => fail!("expected row"),
                None => Ok(None),
            };
        }
        let Some(base) = &self.base else {
            return Ok(None);
        };
        let Some((block, j)) = base.find(key)? else {
            return Ok(None);
        };
        Ok(Some(self.visible(block.record(j, defer)?)))
    }
    pub fn version(&self, key: &str) -> Result<Option<u64>> {
        if let Some(v) = self.delta.get(key) {
            return Ok(v.body.as_ref().map(|_| v.seq));
        }
        let Some(base) = &self.base else {
            return Ok(None);
        };
        Ok(base.find(key)?.map(|(b, j)| b.frame(j).1))
    }
    pub fn contains_key(&self, key: &str) -> Result<bool> {
        Ok(self.version(key)?.is_some())
    }
    pub fn put(
        &mut self,
        key: &str,
        old: bool,
        new: Option<Arc<Record>>,
        seq: u64,
        pool: &Arc<Pool>,
    ) -> Result<()> {
        let _charge = pool
            .metadata
            .metadata(size_of::<(String, Version)>() + key.len())?;
        let body = new
            .as_ref()
            .map(|r| pool.store(r.clone()))
            .transpose()?
            .map(Payload::Record);
        self.scan_columns.change(key, old, new.as_deref(), pool);
        self.len = self.len - usize::from(old) + usize::from(body.is_some());
        // Retain every deletion through the next switch, even for an insert
        // made after the last checkpoint. A checkpoint may include the insert.
        self.delta
            .insert(key.into(), Version { seq, body, _charge });
        Ok(())
    }
    pub fn integrity_rows(&self) -> impl Iterator<Item = Result<(Item, Vec<String>)>> + '_ {
        self.entries().map(|entry| {
            let (key, seq, body) = entry?;
            let mut ids = Vec::new();
            if let RowRef::Disk(block, i) = &body
                && block.split(*i)
            {
                let (_, refs): (serde::de::IgnoredAny, crate::model::Row) =
                    serde_json::from_slice(block.frame(*i).2)?;
                for marker in refs.values() {
                    ids.push(crate::model::text(marker, "$pulse")?.to_owned());
                }
            }
            Ok(((key, seq, self.visible(body.read()?)), ids))
        })
    }
    pub fn iter(&self) -> impl Iterator<Item = Result<Item>> + '_ {
        self.entries().map(|entry| {
            let (key, seq, body) = entry?;
            Ok((key, seq, self.visible(body.read()?)))
        })
    }
    // Serialized JSON cannot contain an unescaped NUL. Each pair sorts by
    // value, then by the original primary key, including string quotes.
    pub fn member(
        &mut self,
        value: &str,
        pk: &str,
        add: bool,
        seq: u64,
        pool: &Pool,
    ) -> Result<()> {
        let mut key = String::with_capacity(value.len() + 1 + pk.len());
        key.push_str(value);
        key.push('\0');
        key.push_str(pk);
        self.member_key(key, add, seq, pool)
    }
    pub(crate) fn member_key(
        &mut self,
        key: String,
        add: bool,
        seq: u64,
        pool: &Pool,
    ) -> Result<()> {
        if key.len() > MAX_INDEX {
            fail!("index key too large")
        }
        let _charge = pool
            .metadata
            .metadata(size_of::<(String, Version)>() + key.len())?;
        if add {
            self.len += 1;
        } else {
            self.len = self
                .len
                .checked_sub(1)
                .ok_or_else(|| invalid("missing membership"))?;
        }
        let body = add.then_some(Payload::Member);
        self.scan_columns = Default::default();
        self.delta.insert(key, Version { seq, body, _charge });
        Ok(())
    }
    // A non-null key on a fully unique index can have only one live
    // membership. Tombstones alone cannot rule out a base hit.
    pub(crate) fn recent_member(&self, value: &str) -> Option<String> {
        self.base.as_ref()?;
        let low = format!("{value}\0");
        let skip = low.len();
        self.delta
            .range::<_, String>((Included(low), Excluded(format!("{value}\x01"))))
            .take(8)
            .find_map(|(k, v)| v.body.as_ref().map(|_| k[skip..].to_owned()))
    }
    pub fn members(&self, value: String) -> impl Iterator<Item = Result<String>> + '_ {
        self.members_after(value, None)
    }
    pub(crate) fn members_after<'a>(
        &'a self,
        value: String,
        after: Option<&str>,
    ) -> impl Iterator<Item = Result<String>> + use<'a> {
        let low = format!("{value}\0");
        let skip = low.len();
        let low = if let Some(pk) = after {
            format!("{low}{pk}")
        } else {
            low
        };
        let high = format!("{value}\x01");
        let disk = self
            .base
            .as_ref()
            .map_or(0..0, |b| HighKey::range(&b.pages, &low, &high));
        let start = if after.is_some() {
            Excluded(low)
        } else {
            Included(low)
        };
        self.range(start, Excluded(high), disk, false)
            .map(move |entry| {
                let (k, _, _) = entry?;
                Ok(k[skip..].to_owned())
            })
    }
    // The directory alone cannot distinguish a hot key from a singleton
    // inside one page. Permit a bounded number of exact edge counts.
    pub(crate) fn estimate_window(&self, low: &str, high: &str, samples: &mut usize) -> usize {
        let disk = self.base.as_ref().map_or(0, |base| {
            let range = HighKey::range(&base.pages, low, high);
            let pages = range.len();
            if pages == 1 && *samples > 0 {
                *samples -= 1;
                // Sampling is optional. Actual reads still propagate storage errors.
                if let Ok(block) = base.load(range.start, false) {
                    let before = |key: &str| {
                        block
                            .offsets
                            .partition_point(|p| block.key_bytes(*p) < key.as_bytes())
                    };
                    return before(high) - before(low);
                }
            }
            if pages == 0 {
                return 0;
            }
            let density = self.len.div_ceil(base.pages.len());
            1 + pages.saturating_sub(1) * density
        });
        let recent = self
            .delta
            .range::<_, str>((Included(low), Excluded(high)))
            .take(65)
            .count();
        let delta = if recent > 64 {
            recent.max(self.delta.len() / 8)
        } else {
            recent
        };
        (disk + delta).min(self.len)
    }
    fn window(
        &self,
        low: String,
        high: String,
    ) -> impl Iterator<Item = Result<(String, u64, RowRef<'_>)>> + '_ {
        let disk = self
            .base
            .as_ref()
            .map_or(0..0, |b| HighKey::range(&b.pages, &low, &high));
        self.range(Included(low), Excluded(high), disk, false)
    }
    pub(crate) fn row_window(
        &self,
        low: String,
        high: String,
    ) -> impl Iterator<Item = Result<Arc<Record>>> + '_ {
        self.window(low, high)
            .map(|entry| Ok(self.visible(entry?.2.read()?)))
    }
    pub(crate) fn member_window(
        &self,
        low: String,
        high: String,
    ) -> impl Iterator<Item = Result<String>> + '_ {
        self.window(low, high).map(|entry| {
            let (key, _, _) = entry?;
            let (_, pk) = key
                .split_once('\0')
                .ok_or_else(|| invalid("invalid index member"))?;
            Ok(pk.to_owned())
        })
    }

    pub(crate) fn rank_keys<'a>(
        &'a self,
        low: &str,
    ) -> impl Iterator<Item = Result<String>> + use<'a> {
        let start = self
            .base
            .as_ref()
            .map_or(0, |b| b.pages.partition_point(|p| p.last.before(low)));
        self.range(Included(low.into()), Unbounded, start..self.pages(), false)
            .map(|e| Ok(e?.0))
    }
    pub(crate) fn primary_keys(&self) -> impl Iterator<Item = Result<String>> + '_ {
        self.entries().map(|e| Ok(e?.0))
    }
    pub(crate) fn index_values(&self) -> impl Iterator<Item = Result<String>> + '_ {
        self.entries().map(|e| {
            let (mut k, _, _) = e?;
            let end = k
                .find('\0')
                .ok_or_else(|| invalid("missing membership separator"))?;
            k.truncate(end);
            Ok(k)
        })
    }
    pub fn verify_members(&self) -> Result<usize> {
        let mut count = 0;
        for entry in self.entries() {
            entry?;
            count += 1;
        }
        if count != self.len {
            fail!("index count mismatch")
        }
        Ok(count)
    }
    pub(crate) fn entries(&self) -> impl Iterator<Item = Result<(String, u64, RowRef<'_>)>> + '_ {
        self.range(Unbounded, Unbounded, 0..self.pages(), true)
    }
    fn range(
        &self,
        low: Bound<String>,
        high: Bound<String>,
        disk: std::ops::Range<usize>,
        scan: bool,
    ) -> impl Iterator<Item = Result<(String, u64, RowRef<'_>)>> + '_ {
        let mut delta = self
            .delta
            .range::<_, String>((low.clone(), high.clone()))
            .peekable();
        let mut reader =
            RangeReader::new(scan && disk.start != 0 && low == Unbounded && high == Unbounded);
        let mut pages = disk;
        let mut block: Option<Arc<Block>> = None;
        let mut j = 0;
        let mut failed = false;
        std::iter::from_fn(move || {
            if failed {
                return None;
            }
            loop {
                if block.as_ref().is_none_or(|b| j == b.offsets.len()) {
                    block = if let Some(i) = pages.next() {
                        let next = self
                            .base
                            .as_ref()
                            .ok_or_else(|| invalid("disk range without a page base"))
                            .and_then(|base| base.load_with(i, scan, &mut reader));
                        let b = match next {
                            Ok(b) => b,
                            Err(e) => {
                                // Never resume the merge with part of its input missing.
                                failed = true;
                                return Some(Err(e));
                            }
                        };
                        j = match &low {
                            Included(k) => b
                                .offsets
                                .partition_point(|p| b.key_bytes(*p) < k.as_bytes()),
                            Excluded(k) => b
                                .offsets
                                .partition_point(|p| b.key_bytes(*p) <= k.as_bytes()),
                            Unbounded => 0,
                        };
                        if j == b.offsets.len() {
                            continue;
                        }
                        Some(b)
                    } else {
                        None
                    };
                }
                if let Some(b) = &block {
                    let (k, seq, _) = b.frame(j);
                    if delta.peek().is_none_or(|(next, _)| k < next.as_str()) {
                        if let Excluded(end) = &high
                            && k >= end.as_str()
                        {
                            return None;
                        }
                        j += 1;
                        return Some(Ok((k.into(), seq, RowRef::Disk(b.clone(), j - 1))));
                    }
                    if delta.peek().is_some_and(|(next, _)| k == next.as_str()) {
                        j += 1
                    }
                }
                let (k, v) = delta.next()?;
                if let Some(body) = &v.body {
                    let row = match body {
                        Payload::Record(r) => RowRef::Recent(r),
                        Payload::Member => RowRef::Member,
                    };
                    return Some(Ok((k.clone(), v.seq, row)));
                }
            }
        })
    }
    // A clean checkpoint has exact per-page row counts and no overlay
    // keys to merge. Keep the boundaries stable when adding more columns.
    pub(crate) fn projection_ranges(&self) -> Option<Vec<(std::ops::Range<usize>, usize)>> {
        let pages = &self.base.as_ref()?.pages;
        if !self.delta.is_empty() || pages.len() < 16 || self.len() < 2048 {
            return None;
        }
        let mut parts = Vec::new();
        let lanes = if self.len() >= 16384 { 8 } else { 4 };
        for range in (0..lanes).map(|i| i * pages.len() / lanes..(i + 1) * pages.len() / lanes) {
            let count = pages[range.clone()].iter().map(|p| p.count as usize).sum();
            parts.push((range, count));
        }
        Some(parts)
    }
    pub(crate) fn projection_entries(
        &self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = Result<(String, u64, RowRef<'_>)>> + '_ {
        self.range(Unbounded, Unbounded, range, true)
    }
    pub(crate) fn has_split_fields(&self) -> bool {
        self.split
    }
    pub(crate) fn scan_arrival(&self) -> u64 {
        self.base.as_ref().map_or(0, |base| base.pass.arrive())
    }
    pub(crate) fn verify_scan(
        &self,
        arrival: u64,
        check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if let Some(base) = &self.base {
            // A shared pass can itself use parallel verification for large bases.
            if base.pages.len() >= 16
                && base.scratch.is_none()
                && base
                    .pages
                    .iter()
                    .all(|p| !p.packed && p.length <= 512 << 10)
            {
                let mut check = check;
                base.pass.run(arrival, || base.verify(&mut check))?;
                check()?;
            } else {
                base.verify(check)?;
            }
        }
        Ok(())
    }
    pub fn values(&self) -> impl Iterator<Item = Result<Arc<Record>>> + '_ {
        // With no immutable base there is nothing to merge. A values-only
        // scan need not copy each primary key or construct a range cursor.
        let recent = self
            .base
            .is_none()
            .then(|| self.delta.iter())
            .into_iter()
            .flatten()
            .filter_map(|(_, v)| match v.body.as_ref()? {
                Payload::Record(body) => Some(body.read().map(|row| self.visible(row))),
                Payload::Member => Some(RowRef::Member.read()),
            });
        let merged = self
            .base
            .is_some()
            .then(|| self.iter())
            .into_iter()
            .flatten()
            .map(|entry| entry.map(|(_, _, r)| r));
        recent.chain(merged)
    }

    // Diff committed overlays only within one immutable page generation.
    // Tombstones retain deleted keys and repeated writes collapse naturally.
    pub(crate) fn visit_changes(
        &self,
        newer: &Self,
        mut visit: impl FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        match (&self.base, &newer.base) {
            (None, None) => {}
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
            _ => return Ok(false),
        }
        for change in self.delta.diff(&newer.delta) {
            let k = match change {
                DiffItem::Add(k, _) | DiffItem::Update { new: (k, _), .. } => k,
                DiffItem::Remove(..) => return Err(Error::Conflict),
            };
            visit(k)?;
        }
        Ok(true)
    }

    // Only committed snapshots are compared. A commit sequence identifies
    // the final version for a key even if a later commit restored its value.
    fn carry(&mut self, old: &Self, new: &Self, convert: bool) -> Result<()> {
        self.scan_columns = Default::default();
        for change in old.delta.diff(&new.delta) {
            let (k, v) = match change {
                DiffItem::Add(k, v) | DiffItem::Update { new: (k, v), .. } => (k, v),
                DiffItem::Remove(..) => fail!("unexpected removed overlay"),
            };
            let key = if convert {
                crate::rank::Composite::compact_key(k)?
            } else {
                k.clone()
            };
            self.delta.insert(key, v.clone());
        }
        self.pending_version = new.pending_version.clone();
        self.len = new.len;
        Ok(())
    }
}

// Rebase post-cut row and membership changes on the new disk pages. Keep
// tables and indexes created since the cut along with the latest catalog.
pub(crate) fn advance(staged: &mut State, old: &State, new: &State) -> Result<()> {
    if old.seq == new.seq {
        return Ok(());
    }
    // A rewritten table no longer has the checkpoint's physical base.
    if old.schema_epoch() != new.schema_epoch() {
        return Err(Error::Conflict);
    }
    let mut next = new.clone();
    next.generation = staged.generation;
    for (name, table) in &mut next.tables {
        if let Some(prev) = old.tables.get(name) {
            let mut rows = staged.get(name)?.rows.clone();
            rows.carry(&prev.rows, &table.rows, false)?;
            let table = Arc::make_mut(table);
            table.rows = rows;
            for (c, index) in &mut table.composites {
                if let Some(old) = prev.composites.get(c) {
                    if !Arc::ptr_eq(&old.generation, &index.generation) {
                        continue;
                    }
                    let disk = staged
                        .get(name)?
                        .composites
                        .get(c)
                        .ok_or_else(|| invalid("missing staged rank"))?;
                    if disk.compact && !old.compact {
                        let mut merged = disk.clone();
                        merged.rows.carry(&old.rows, &index.rows, true)?;
                        merged.carry_fences(old, index, &new.pool.metadata)?;
                        *index = merged;
                    } else {
                        let mut rows = disk.rows.clone();
                        rows.carry(&old.rows, &index.rows, false)?;
                        index.rows = rows;
                    }
                }
            }
            for (columns, idx) in &mut table.idx {
                if let Some(old_idx) = prev.idx.get(columns) {
                    let mut merged = staged
                        .get(name)?
                        .idx
                        .get(columns)
                        .ok_or_else(|| invalid("missing staged index"))?
                        .clone();
                    merged.carry(old_idx, idx, false)?;
                    *idx = merged;
                }
            }
        }
    }
    *staged = next;
    Ok(())
}

#[path = "index_build.rs"]
mod index_build;
pub(crate) use index_build::Batch;
#[path = "field_layout.rs"]
mod field_layout;
pub(crate) use field_layout::Samples;
#[path = "index_run.rs"]
mod index_run;
#[path = "layout.rs"]
mod layout;
pub(crate) use layout::{Layout, MAX_DEPTH, PageStats, Plan, attach, write_pages};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Schema, Table};
    use serde_json::json;
    #[test]
    fn invalid_disk_ranges_fail_once_without_exposing_the_overlay() -> Result<()> {
        let mut rows = Rows::default();
        rows.member("1", "7", true, 1, &Pool::default())?;
        assert_eq!(rows.members("1".into()).collect::<Result<Vec<_>>>()?, ["7"]);
        let check = |rows: &Rows, first: usize, message: &str| {
            let mut scan = rows.range(Unbounded, Unbounded, first..first + 2, true);
            assert!(matches!(scan.next(), Some(Err(Error::Invalid(s))) if s == message));
            assert!(scan.next().is_none());
        };
        check(&rows, 0, "disk range without a page base");
        rows.base = Some(Arc::new(Base {
            pass: Default::default(),
            files: Default::default(),
            scratch: None,
            index: true,
            pages: vec![Page {
                charge: None,
                packed: false,
                file: Some("missing".into()),
                offset: 0,
                length: 7,
                count: 1,
                last: HighKey::new("1\x007".into()),
                crc: 0,
            }],
        }));
        check(&rows, 1, "page number outside directory");
        check(&rows, 0, "unknown page source");
        Ok(())
    }

    #[test]
    fn membership_frame_and_bounds() -> Result<()> {
        let mut state = State {
            seq: 1,
            ..Default::default()
        };
        let mut table = Table::new(Schema::default());
        let mut idx = Rows::default();
        idx.member("1", "7", true, 1, &state.pool)?;
        table.idx.insert("x".into(), idx);
        state.tables.insert("d.t".into(), Arc::new(table));
        let mut data = Vec::new();
        let plan = write_pages(&state, &mut data, false, false)?;
        assert_eq!(hex::encode(&data), "03000000310037");
        let mut page = plan
            .layout
            .indexes
            .into_values()
            .next()
            .unwrap()
            .into_values()
            .next()
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            Block::parse(data.clone(), &page, None, 1, true)?.frame(0).0,
            "1\x007"
        );
        for (pos, byte) in [(0, 2), (0, 4), (4, 255), (5, b'x'), (6, 0)] {
            let mut bad = data.clone();
            bad[pos] = byte;
            page.crc = crc32fast::hash(&bad);
            assert!(Block::parse(bad, &page, None, 1, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn scan_pass_requires_success_after_arrival() -> Result<()> {
        let pass = ScanPass::default();
        let early = pass.arrive();
        let mut late = 0;
        pass.run(early, || {
            late = pass.arrive();
            Ok(())
        })?;
        pass.run(early, || panic!("duplicate verification"))?;
        // A request made during the first pass must read again. An error
        // or a leader's cancellation cannot satisfy other waiting requests.
        assert!(pass.run(late, || Err(Error::Unknown)).is_err());
        let mut retried = false;
        pass.run(late, || {
            retried = true;
            Ok(())
        })?;
        assert!(retried);
        pass.run(late, || panic!("duplicate retry"))?;
        assert!(pass.run(pass.arrive(), || Err(Error::Unknown)).is_err());
        Ok(())
    }

    #[test]
    fn verify_batched_pages_checks_every_frame_and_window() -> Result<()> {
        use std::io::Write;
        let mut state = State {
            seq: 1,
            ..Default::default()
        };
        let mut t = Table::new(Schema {
            pk: "id".into(),
            ..Default::default()
        });
        let details = "x".repeat(3000);
        for id in 0..3400 {
            let row = Arc::new(serde_json::from_value(json!({"id":id,"details":details}))?);
            t.rows
                .put(&id.to_string(), false, Some(row), 1, &state.pool)?;
        }
        state.tables.insert("d.t".into(), Arc::new(t));
        let mut data = Vec::new();
        let mut plan = write_pages(&state, &mut data, false, false)?;
        let pages = plan.layout.rows.remove("d.t").unwrap();
        assert!(pages.len() >= 128 && data.len() > 8 << 20);
        let mut f = tempfile::tempfile()?;
        f.write_all(&data)?;
        let mut writer = f.try_clone()?;
        let seg = Segment::open(f, state.pool.clone(), 1, String::new(), plan.offset)?;
        let base = Base {
            pass: Default::default(),
            scratch: None,
            index: false,
            pages,
            files: Arc::new(Files::from([(String::new(), seg)])),
        };
        let mut checks = 0;
        base.verify(|| {
            checks += 1;
            Ok(())
        })?;
        assert!(checks > 1 && checks < base.pages.len());
        let mut calls = 0;
        assert!(
            base.verify(|| {
                calls += 1;
                if calls == 2 {
                    return Err(Error::Unknown);
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(calls, 2);
        for page in [&base.pages[1], base.pages.last().unwrap()] {
            let pos = page.offset + u64::from(page.length) - 1;
            writer.seek(SeekFrom::Start(pos))?;
            writer.write_all(&[data[pos as usize] ^ 1])?;
            assert!(
                matches!(base.verify(||Ok(())),Err(Error::Invalid(s)) if s.contains("checksum"))
            );
            writer.seek(SeekFrom::Start(pos))?;
            writer.write_all(&[data[pos as usize]])?;
        }
        base.verify(|| Ok(()))
    }
    #[test]
    fn known_frame_and_bounds() -> Result<()> {
        let mut state = State {
            seq: 5,
            ..Default::default()
        };
        let mut t = Table::new(Schema {
            pk: "id".into(),
            ..Default::default()
        });
        let row = Arc::new(serde_json::from_value(json!({"id":7}))?);
        t.rows.put("7", false, Some(row), 5, &state.pool)?;
        state.tables.insert("d.t".into(), Arc::new(t));
        let mut data = Vec::new();
        let plan = write_pages(&state, &mut data, false, false)?;
        let mut dir = plan.layout.rows;
        assert_eq!(
            hex::encode(&data),
            "0100080000000500000000000000377b226964223a377d"
        );
        let p = &mut dir.get_mut("d.t").unwrap()[0];
        let b = Block::parse(data.clone(), p, None, 5, false)?;
        assert_eq!(b.frame(0), ("7", 5, br#"{"id":7}"#.as_slice()));
        assert!(Block::parse(data.clone(), p, Some("7"), 5, false).is_err());
        assert!(Block::parse(data.clone(), p, None, 4, false).is_err());
        for pos in [0, 2, 5, 14] {
            let mut bad = data.clone();
            bad[pos] = 255;
            p.crc = crc32fast::hash(&bad);
            assert!(Block::parse(bad, p, None, 5, false).is_err());
        }
        p.offset = u64::MAX;
        Arc::make_mut(state.tables.get_mut("d.t").unwrap()).rows = Default::default();
        let f = tempfile::tempfile()?;
        f.set_len(plan.offset)?;
        let seg = Segment::open(f, state.pool.clone(), 5, String::new(), plan.offset)?;
        let files = Files::from([("test".into(), seg)]);
        let layout = Layout {
            rows: dir,
            ..Default::default()
        };
        assert!(attach(&mut state, "test", files, layout, false).is_err());
        Ok(())
    }
}
#[test]
fn fuzz_page_decoder() {
    for index in [false, true] {
        let (key, seed) = if index {
            ("a\0b", b"\x03\0\0\0a\0b".to_vec())
        } else {
            (
                "a",
                [
                    1u16.to_le_bytes().as_slice(),
                    &2u32.to_le_bytes(),
                    &1u64.to_le_bytes(),
                    b"a{}",
                ]
                .concat(),
            )
        };
        for (i, data) in crate::decoder_cases::cases(&seed).enumerate() {
            let mut page = Page {
                charge: None,
                packed: false,
                file: None,
                offset: 0,
                length: data.len() as u32,
                count: 1,
                last: HighKey::new(key.into()),
                crc: crc32fast::hash(&data),
            };
            if let Ok(block) = Block::parse(data.clone(), &page, None, 1, index) {
                assert_eq!(block.key_bytes(0), key.as_bytes());
            } else {
                assert_ne!(i, 0);
            }
            page.count = u32::MAX;
            assert!(Block::parse(data, &page, None, 1, index).is_err());
        }
    }
}

#[cfg(feature = "decoder-checks")]
pub fn check_page(input: &[u8]) {
    for (key, index) in [("a", false), ("a\0b", true)] {
        let page = Page {
            charge: None,
            packed: false,
            file: None,
            offset: 0,
            length: input.len() as u32,
            count: 1,
            last: HighKey::new(key.into()),
            crc: crc32fast::hash(input),
        };
        if let Ok(block) = Block::parse(input.to_vec(), &page, None, 1, index) {
            assert_eq!(block.key_bytes(0), key.as_bytes());
        }
    }
}

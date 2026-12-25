//! A database-wide byte budget shared by the current view and older readers.
//! Scratch files hold disposable copies only. Recovery always starts from the
//! durable checkpoint and log, and never needs a scratch file.
use crate::{Error, Result, fail, model::Record, pages::Block};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

#[derive(Clone, Copy, Serialize)]
pub struct PageOptions {
    /// Capacity for immutable point-read blocks, including offset arrays.
    pub cache_bytes: usize,
    /// JSON byte budget for recent row bodies across all tables and snapshots.
    pub dirty_bytes: usize,
}
impl Default for PageOptions {
    fn default() -> Self {
        Self {
            cache_bytes: 8 << 20,
            dirty_bytes: 32 << 20,
        }
    }
}

type Id = (u64, u64);
#[derive(Default)]
struct Class {
    blocks: BTreeMap<Id, (u64, Arc<Block>)>,
    age: BTreeMap<u64, Id>,
    bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}
impl Class {
    fn get(&mut self, id: Id, stamp: u64) -> Option<Arc<Block>> {
        let Some((old, block)) = self.blocks.get_mut(&id) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        self.age.remove(old);
        *old = stamp;
        self.age.insert(stamp, id);
        Some(block.clone())
    }
    fn evict(&mut self) {
        let (_, old) = self.age.pop_first().expect("nonempty cache");
        self.bytes -= self.blocks.remove(&old).expect("cache entry").1.size();
        self.evictions += 1;
    }
    fn stats(&self) -> Value {
        json!({"hits":self.hits,"misses":self.misses,"evictions":self.evictions,
            "cached_bytes":self.bytes,"blocks":self.blocks.len()})
    }
}

// One byte ceiling across both classes. Keep recently probed index pages
// through bursts of unrelated row reads. Idle indexes lose protection.
#[derive(Default)]
struct Cache {
    rows: Class,
    indexes: Class,
    clock: u64,
}
impl Cache {
    fn class(&mut self, index: bool) -> &mut Class {
        if index {
            &mut self.indexes
        } else {
            &mut self.rows
        }
    }
    fn get(&mut self, id: Id, index: bool) -> Option<Arc<Block>> {
        self.clock += 1;
        let stamp = self.clock;
        self.class(index).get(id, stamp)
    }
    fn victim(&mut self, capacity: usize) -> &mut Class {
        let Some((&idx, _)) = self.indexes.age.first_key_value() else {
            return &mut self.rows;
        };
        let Some((&row, _)) = self.rows.age.first_key_value() else {
            return &mut self.indexes;
        };
        let slots = self.rows.blocks.len() + self.indexes.blocks.len();
        let protect =
            self.indexes.bytes <= capacity - capacity / 3 && self.clock - idx <= 8 * slots as u64;
        if idx < row && !protect {
            &mut self.indexes
        } else {
            &mut self.rows
        }
    }
    fn put(&mut self, id: Id, index: bool, block: Arc<Block>, capacity: usize) {
        let size = block.size();
        if size > capacity || self.class(index).blocks.contains_key(&id) {
            return;
        }
        while self.rows.bytes + self.indexes.bytes > capacity - size {
            self.victim(capacity).evict();
        }
        self.clock += 1;
        let stamp = self.clock;
        let c = self.class(index);
        c.bytes += size;
        c.age.insert(stamp, id);
        c.blocks.insert(id, (stamp, block));
    }
}

// Weak handles avoid a cycle from group to store. The requesting cache
// never waits on a peer cache, even during simultaneous misses.
#[derive(Default)]
pub(crate) struct Peers {
    stores: Mutex<Vec<Weak<Pool>>>,
    clock: AtomicU64,
    reclaimed: AtomicU64,
    pressure_evictions: AtomicU64,
}
impl Peers {
    pub fn pressure_evictions(&self) -> u64 {
        self.pressure_evictions.load(Relaxed)
    }
    pub fn moved(&self) -> u64 {
        self.reclaimed.load(Relaxed)
    }
    fn register(&self, pool: &Arc<Pool>) {
        let mut list = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|p| p.strong_count() > 0);
        list.push(Arc::downgrade(pool));
    }
    fn borrow(&self, requester: &Pool, budget: &crate::budget::Budget, size: usize, local: usize) {
        if budget.can_fit(size, 0) || size as u64 > budget.ceiling() {
            return;
        }
        let Ok(mut list) = self.stores.try_lock() else {
            return;
        };
        list.retain(|p| p.strong_count() > 0);
        let mut donors: Vec<_> = list
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|p| !std::ptr::eq(p.as_ref(), requester))
            // Concurrent hits must not change the ordering during sort.
            .map(|p| (p.last_touch.load(Relaxed), p))
            .collect();
        drop(list);
        donors.sort_unstable_by_key(|(stamp, _)| *stamp);
        for (_, donor) in donors {
            // An active neighbour keeps its share if local replacement
            // suffices. Idle stores lend unused capacity after eight probes.
            let credit = if self
                .clock
                .load(Relaxed)
                .saturating_sub(donor.last_touch.load(Relaxed))
                > 8
            {
                0
            } else {
                local
            };
            if budget.can_fit(size, credit) {
                break;
            }
            let Ok(mut cache) = donor.cache.try_lock() else {
                continue;
            };
            while !budget.can_fit(size, credit) && cache.rows.bytes + cache.indexes.bytes > 0 {
                let victim = cache.victim(donor.options.cache_bytes);
                let before = victim.bytes;
                victim.evict();
                self.reclaimed
                    .fetch_add((before - victim.bytes) as u64, Relaxed);
            }
            if budget.can_fit(size, credit) {
                break;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Pool {
    last_touch: AtomicU64,
    pub directory: OnceLock<Arc<std::path::PathBuf>>,
    pub blobs: Arc<crate::storage::Blobs>,
    segments: Mutex<BTreeMap<String, Weak<crate::pages::Segment>>>,
    pub metadata: Arc<crate::budget::Budget>,
    pub temp: crate::budget::Budget,
    pub options: PageOptions,
    pub layout: crate::RowLayout,
    pub(crate) memory: Option<crate::MemoryGroup>,
    pub samples: crate::pages::Samples,
    pub scan_budget: OnceLock<Arc<crate::budget::Budget>>,
    pub transient: Arc<crate::budget::Budget>,
    cache: Mutex<Cache>,
    next_file: AtomicU64,
    dirty: AtomicUsize,
    scratch: Mutex<Weak<Scratch>>,
    scratch_live: AtomicU64,
    spilled: AtomicU64,
    reads: AtomicU64,
    spill_reads: AtomicU64,
    pub run_dir: OnceLock<std::path::PathBuf>,
    builds: BuildStats,
}

// Charge a whole sorter including its merge, never individual allocations.
// Acquiring more memory while holding a partial reservation could deadlock.
const SORTERS: usize = 2;
#[derive(Default)]
struct Admission {
    free: Vec<crate::pages::Batch>,
    active: usize,
    peak: usize,
    waiting: usize,
    waits: u64,
    next: u64,
    serving: u64,
}

#[derive(Default)]
struct BuildStats {
    gate: Mutex<Admission>,
    available: Condvar,
    hits: AtomicU64,
    rebuilds: AtomicU64,
    logical: AtomicU64,
    live: AtomicU64,
    peak: AtomicU64,
    written: AtomicU64,
    reclaimed: AtomicU64,
    runs: AtomicU64,
    merges: AtomicU64,
}

pub(crate) struct SortPermit<'a> {
    stats: &'a BuildStats,
    pub batch: crate::pages::Batch,
}
impl Drop for SortPermit<'_> {
    fn drop(&mut self) {
        let mut g = self.stats.gate.lock().unwrap_or_else(|e| e.into_inner());
        g.active -= 1;
        // Move storage between workers instead of retaining a large heap
        // allocation in every caller's thread-local allocator.
        if g.waiting > g.free.len() {
            self.batch.clear();
            g.free.push(std::mem::take(&mut self.batch));
        }
        drop(g);
        self.stats.available.notify_all();
    }
}

pub(crate) struct IndexScratch {
    pool: Arc<Pool>,
    pub bytes: u64,
}
impl IndexScratch {
    pub fn grow(&mut self, n: u64) -> Result<()> {
        self.pool.temp.take_disk(n)?;
        let b = &self.pool.builds;
        self.bytes += n;
        let live = b.live.fetch_add(n, Relaxed) + n;
        b.peak.fetch_max(live, Relaxed);
        b.written.fetch_add(n, Relaxed);
        Ok(())
    }
    pub fn trim(&mut self, end: u64) {
        let b = &self.pool.builds;
        let n = self.bytes - end;
        self.pool.temp.release(n);
        self.bytes = end;
        b.live.fetch_sub(n, Relaxed);
        b.reclaimed.fetch_add(n, Relaxed);
    }
    pub fn complete(&self, logical: u64, merge: bool) {
        let b = &self.pool.builds;
        b.logical.fetch_add(logical, Relaxed);
        if merge {
            b.merges.fetch_add(1, Relaxed);
        } else {
            b.runs.fetch_add(1, Relaxed);
        }
    }
}
impl Drop for IndexScratch {
    fn drop(&mut self) {
        self.pool.temp.release(self.bytes);
        self.pool.builds.live.fetch_sub(self.bytes, Relaxed);
    }
}
impl Pool {
    pub fn track(&self, files: &BTreeMap<String, Arc<crate::pages::Segment>>) -> Result<()> {
        let mut live = self.segments.lock().map_err(|_| Error::Unknown)?;
        live.retain(|_, s| s.strong_count() != 0);
        for (k, v) in files {
            live.insert(k.clone(), Arc::downgrade(v));
        }
        Ok(())
    }
    pub fn pinned(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut live = self.segments.lock().map_err(|_| Error::Unknown)?;
        live.retain(|_, s| s.strong_count() != 0);
        Ok(live.keys().cloned().collect())
    }
    pub fn sorter(&self) -> Result<SortPermit<'_>> {
        let b = &self.builds;
        let mut gate = b.gate.lock().map_err(|_| Error::Unknown)?;
        let ticket = gate.next;
        gate.next += 1;
        if gate.active == SORTERS || gate.serving != ticket {
            gate.waits += 1;
            gate.waiting += 1;
            while gate.active == SORTERS || gate.serving != ticket {
                gate = b.available.wait(gate).map_err(|_| Error::Unknown)?;
            }
            gate.waiting -= 1;
        }
        gate.serving += 1;
        gate.active += 1;
        gate.peak = gate.peak.max(gate.active);
        if gate.active < SORTERS && gate.waiting > 0 {
            b.available.notify_all();
        }
        Ok(SortPermit {
            stats: b,
            batch: gate.free.pop().unwrap_or_default(),
        })
    }
    pub fn rebuild(&self) {
        self.builds.rebuilds.fetch_add(1, Relaxed);
    }
    pub fn index_scratch(self: &Arc<Self>, bytes: u64) -> Result<IndexScratch> {
        self.temp.take_disk(bytes)?;
        let b = &self.builds;
        let live = b.live.fetch_add(bytes, Relaxed) + bytes;
        b.peak.fetch_max(live, Relaxed);
        if bytes != 0 {
            b.hits.fetch_add(1, Relaxed);
        }
        Ok(IndexScratch {
            pool: self.clone(),
            bytes,
        })
    }
    #[cfg(test)]
    pub fn new(options: PageOptions) -> Arc<Self> {
        Self::configured(crate::StorageProfile {
            pages: options,
            ..Default::default()
        })
    }
    pub fn configured(profile: crate::StorageProfile) -> Arc<Self> {
        let crate::StorageProfile {
            pages: options,
            limits,
            memory,
            layout,
        } = profile;
        let pool = Arc::new(Self {
            blobs: Arc::new(crate::storage::Blobs::new(options.cache_bytes)),
            temp: crate::budget::Budget::nested(
                limits.temp_bytes,
                memory.as_ref().map(|g| g.temp.clone()),
            ),
            transient: memory
                .as_ref()
                .map(|g| g.transient.clone())
                .unwrap_or_default(),
            metadata: Arc::new(crate::budget::Budget::nested(
                limits.metadata_bytes,
                memory.as_ref().map(|g| g.metadata.clone()),
            )),
            memory,
            layout,
            options,
            ..Default::default()
        });
        if let Some(g) = &pool.memory {
            g.peers.register(&pool);
        }
        pool
    }
    pub fn cache_ceiling(&self) -> u64 {
        self.memory
            .as_ref()
            .map_or(self.options.cache_bytes as u64, |m| {
                m.cache.ceiling().min(self.options.cache_bytes as u64)
            })
    }
    pub fn verification_profile(&self) -> crate::StorageProfile {
        crate::StorageProfile {
            pages: self.options,
            memory: self.memory.clone(),
            layout: self.layout,
            ..Default::default()
        }
    }
    pub fn file_id(&self) -> u64 {
        self.next_file.fetch_add(1, Relaxed)
    }
    pub(crate) fn record_page_read(&self, len: usize) {
        self.reads.fetch_add(len as u64, Relaxed);
    }
    pub fn block(
        &self,
        id: Id,
        index: bool,
        scan: bool,
        load: impl FnOnce() -> Result<Block>,
    ) -> Result<Arc<Block>> {
        if !scan {
            if let Some(g) = &self.memory {
                self.last_touch
                    .store(g.peers.clock.fetch_add(1, Relaxed), Relaxed);
            }
            let mut cache = self.cache.lock().map_err(|_| Error::Unknown)?;
            if let Some(b) = cache.get(id, index) {
                return Ok(b);
            }
        }
        let mut block = load()?;
        self.record_page_read(block.data.len());
        // On misses shed a bounded amount of replaceable data. Pinned
        // blocks keep their leases until the last reader releases them.
        if let Some(g) = &self.memory
            && g.pressured()
        {
            if let Ok(mut cache) = self.cache.try_lock() {
                for _ in 0..2 {
                    if cache.rows.bytes + cache.indexes.bytes == 0 {
                        break;
                    }
                    cache.victim(self.options.cache_bytes).evict();
                    g.peers.pressure_evictions.fetch_add(1, Relaxed);
                }
            }
            return Ok(Arc::new(block));
        }
        if scan || block.size() > self.options.cache_bytes {
            return Ok(Arc::new(block));
        }
        let mut cache = self.cache.lock().map_err(|_| Error::Unknown)?;
        if let Some(group) = &self.memory {
            let size = block.size();
            if cache.class(index).blocks.contains_key(&id) {
                return Ok(Arc::new(block));
            }
            let local = cache.rows.bytes + cache.indexes.bytes;
            group.peers.borrow(self, &group.cache, size, local);
            if !group.cache.can_fit(size, local) {
                return Ok(Arc::new(block));
            }
            loop {
                if let Ok(lease) = group.cache.lease(size) {
                    block.charge = Some(lease);
                    break;
                }
                if cache.rows.bytes + cache.indexes.bytes == 0 {
                    return Ok(Arc::new(block));
                }
                cache.victim(self.options.cache_bytes).evict();
            }
        }
        block.transient = None;
        let block = Arc::new(block);
        cache.put(id, index, block.clone(), self.options.cache_bytes);
        Ok(block)
    }
    pub fn stats(&self) -> Result<Value> {
        let cache = self.cache.lock().map_err(|_| Error::Unknown)?;
        let (r, i) = (&cache.rows, &cache.indexes);
        let b = &self.builds;
        let g = b.gate.lock().map_err(|_| Error::Unknown)?;
        Ok(
            json!({"options": self.options,"layout":self.layout,"memory_group":self.memory.as_ref().map(crate::MemoryGroup::stats), "cached_bytes":r.bytes+i.bytes, "blocks":r.blocks.len()+i.blocks.len(),
          "field_sample_entries":self.samples.entries(),
          "scan_columns":self.scan_budget.get().map(|b|b.stats()),
          "hits":r.hits+i.hits,"misses":r.misses+i.misses,"evictions":r.evictions+i.evictions,
          "row_cache":r.stats(),"index_cache":i.stats(),
          "temp":self.temp.stats(),"metadata":self.metadata.stats(),
          "index_build":{"runs":b.runs.load(Relaxed),"merges":b.merges.load(Relaxed),
              "max_active":SORTERS,"active":g.active,"peak_active":g.peak,
              "waiting":g.waiting,"waits":g.waits,
              "reused":b.hits.load(Relaxed),"rebuilt":b.rebuilds.load(Relaxed),
              "logical_bytes":b.logical.load(Relaxed),
              "trimmed_bytes":b.reclaimed.load(Relaxed),
              "scratch_bytes":b.live.load(Relaxed),"peak_scratch_bytes":b.peak.load(Relaxed),
              "written_bytes":b.written.load(Relaxed)},
          "page_read_bytes":self.reads.load(Relaxed),"dirty_bytes":self.dirty.load(Relaxed),
          "scratch_bytes":self.scratch_live.load(Relaxed),"spill_write_bytes":self.spilled.load(Relaxed),
          "spill_read_bytes":self.spill_reads.load(Relaxed)}),
        )
    }
    pub fn store(self: &Arc<Self>, row: Arc<Record>) -> Result<Arc<Body>> {
        let mut size = crate::snapshots::Count::default();
        if let Some(len) = row.simple_size() {
            size.0 = len as u64;
        } else {
            serde_json::to_writer(&mut size, &row)?;
        }
        let len = size.0 as usize;
        if len > crate::pages::MAX_ROW {
            fail!("row exceeds page format limit")
        }
        let reservation = self.memory.as_ref().map(|g| g.dirty.lease(len)).transpose();
        let source = if let Ok(charge) = reservation
            && self
                .dirty
                .try_update(Relaxed, Relaxed, |used| {
                    used.checked_add(len)
                        .filter(|n| *n <= self.options.dirty_bytes)
                })
                .is_ok()
        {
            Source::Hot(row, self.clone(), charge)
        } else {
            let _encoding = self.transient.transient(len)?;
            let bytes = serde_json::to_vec(&row)?;
            let mut active = self.scratch.lock().map_err(|_| Error::Unknown)?;
            let scratch = match active.upgrade() {
                Some(s) if s.size.load(Relaxed) < (16 << 20) => s,
                _ => {
                    let s = Arc::new(Scratch {
                        file: Mutex::new(tempfile::tempfile()?),
                        pool: self.clone(),
                        size: AtomicU64::new(0),
                    });
                    *active = Arc::downgrade(&s);
                    s
                }
            };
            let mut f = scratch.file.lock().map_err(|_| Error::Unknown)?;
            let start = f.seek(SeekFrom::End(0))?;
            self.temp.take_disk(size.0)?;
            scratch.size.fetch_add(size.0, Relaxed);
            self.scratch_live.fetch_add(size.0, Relaxed);
            // Conservatively retain the reservation even on a partial write.
            f.write_all(&bytes)?;
            drop(f);
            self.spilled.fetch_add(size.0, Relaxed);
            Source::Cold(scratch, start, crc32fast::hash(&bytes))
        };
        Ok(Arc::new(Body { source, len }))
    }
}

struct Scratch {
    file: Mutex<File>,
    pool: Arc<Pool>,
    size: AtomicU64,
}
impl Drop for Scratch {
    fn drop(&mut self) {
        self.pool.temp.release(self.size.load(Relaxed));
        self.pool
            .scratch_live
            .fetch_sub(self.size.load(Relaxed), Relaxed);
    }
}
enum Source {
    Hot(Arc<Record>, Arc<Pool>, Option<crate::budget::Lease>),
    Cold(Arc<Scratch>, u64, u32),
}
pub(crate) struct Body {
    source: Source,
    len: usize,
}
impl Drop for Body {
    fn drop(&mut self) {
        if let Source::Hot(_, pool, _) = &self.source {
            pool.dirty.fetch_sub(self.len, Relaxed);
        }
    }
}
#[derive(Default)]
pub(crate) struct ScanBuffer {
    source: Weak<Scratch>,
    start: u64,
    bytes: Vec<u8>,
}
impl Body {
    pub(crate) fn scan_order(&self) -> (usize, u64) {
        match &self.source {
            Source::Hot(..) => (0, 0),
            Source::Cold(s, offset, ..) => (Arc::as_ptr(s) as usize, *offset),
        }
    }
    // Scratch files are append-only. Read consecutive frames in one syscall
    // but verify each frame against its own checksum before decoding.
    pub(crate) fn scan_bytes<'a>(&self, buf: &'a mut ScanBuffer) -> Result<&'a [u8]> {
        let Source::Cold(s, offset, crc) = &self.source else {
            return Err(Error::Unknown);
        };
        if buf.source.as_ptr() != Arc::as_ptr(s)
            || *offset < buf.start
            || *offset + self.len as u64 > buf.start + buf.bytes.len() as u64
        {
            let mut file = s.file.lock().map_err(|_| Error::Unknown)?;
            file.seek(SeekFrom::Start(*offset))?;
            let len = (s.size.load(Relaxed).saturating_sub(*offset).min(256 << 10) as usize)
                .max(self.len);
            buf.bytes.resize(len, 0);
            file.read_exact(&mut buf.bytes)?;
            buf.source = Arc::downgrade(s);
            buf.start = *offset;
            s.pool.spill_reads.fetch_add(len as u64, Relaxed);
        }
        let start = (*offset - buf.start) as usize;
        let bytes = &buf.bytes[start..start + self.len];
        if crc32fast::hash(bytes) != *crc {
            fail!("scratch checksum mismatch")
        }
        Ok(bytes)
    }
    pub(crate) fn resident(&self) -> Option<&Record> {
        match &self.source {
            Source::Hot(r, ..) => Some(r),
            Source::Cold(..) => None,
        }
    }
    pub fn encoded_len(&self) -> usize {
        self.len
    }
    // Repack a cold row without parsing and re-encoding its JSON.
    pub fn append(&self, out: &mut Vec<u8>) -> Result<()> {
        match &self.source {
            Source::Hot(row, _, _charge) => serde_json::to_writer(out, row)?,
            Source::Cold(s, offset, crc) => {
                let start = out.len();
                out.resize(start + self.len, 0);
                let bytes = &mut out[start..];
                let mut file = s.file.lock().map_err(|_| Error::Unknown)?;
                file.seek(SeekFrom::Start(*offset))?;
                file.read_exact(bytes)?;
                drop(file);
                if crc32fast::hash(bytes) != *crc {
                    fail!("scratch checksum mismatch")
                }
                s.pool.spill_reads.fetch_add(self.len as u64, Relaxed);
            }
        }
        Ok(())
    }
    pub fn read(&self) -> Result<Arc<Record>> {
        if let Source::Hot(row, _, _charge) = &self.source {
            return Ok(row.clone());
        }
        let Source::Cold(s, _, _) = &self.source else {
            return Err(Error::Unknown);
        };
        let _bytes = s.pool.transient.transient(self.len)?;
        let mut bytes = Vec::with_capacity(self.len);
        self.append(&mut bytes)?;
        serde_json::from_slice::<Record>(&bytes)?
            .decoded(s.pool.memory.as_ref().map(|g| &g.decoded))
    }
}

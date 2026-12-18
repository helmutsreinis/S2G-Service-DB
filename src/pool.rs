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
        Arc, Mutex, Weak,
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

#[derive(Default)]
pub(crate) struct Pool {
    pub options: PageOptions,
    cache: Mutex<Cache>,
    next_file: AtomicU64,
    dirty: AtomicUsize,
    scratch: Mutex<Weak<Scratch>>,
    scratch_live: AtomicU64,
    spilled: AtomicU64,
    reads: AtomicU64,
    spill_reads: AtomicU64,
    builds: BuildStats,
}

#[derive(Default)]
struct BuildStats {
    live: AtomicU64,
    peak: AtomicU64,
    written: AtomicU64,
    runs: AtomicU64,
    merges: AtomicU64,
}

pub(crate) struct IndexScratch {
    pool: Arc<Pool>,
    bytes: u64,
}
impl Drop for IndexScratch {
    fn drop(&mut self) {
        self.pool.builds.live.fetch_sub(self.bytes, Relaxed);
    }
}
impl Pool {
    pub fn index_scratch(self: &Arc<Self>, bytes: u64, merge: bool) -> IndexScratch {
        let b = &self.builds;
        let live = b.live.fetch_add(bytes, Relaxed) + bytes;
        b.peak.fetch_max(live, Relaxed);
        b.written.fetch_add(bytes, Relaxed);
        if merge {
            b.merges.fetch_add(1, Relaxed);
        } else {
            b.runs.fetch_add(1, Relaxed);
        }
        IndexScratch {
            pool: self.clone(),
            bytes,
        }
    }
    pub fn new(options: PageOptions) -> Arc<Self> {
        Arc::new(Self {
            options,
            ..Default::default()
        })
    }
    pub fn file_id(&self) -> u64 {
        self.next_file.fetch_add(1, Relaxed)
    }
    pub fn block(
        &self,
        id: Id,
        index: bool,
        scan: bool,
        load: impl FnOnce() -> Result<Block>,
    ) -> Result<Arc<Block>> {
        if !scan {
            let mut cache = self.cache.lock().map_err(|_| Error::Unknown)?;
            if let Some(b) = cache.get(id, index) {
                return Ok(b);
            }
        }
        let block = Arc::new(load()?);
        self.reads.fetch_add(block.data.len() as u64, Relaxed);
        if !scan {
            self.cache.lock().map_err(|_| Error::Unknown)?.put(
                id,
                index,
                block.clone(),
                self.options.cache_bytes,
            );
        }
        Ok(block)
    }
    pub fn stats(&self) -> Result<Value> {
        let cache = self.cache.lock().map_err(|_| Error::Unknown)?;
        let (r, i) = (&cache.rows, &cache.indexes);
        let b = &self.builds;
        Ok(
            json!({"options": self.options, "cached_bytes":r.bytes+i.bytes, "blocks":r.blocks.len()+i.blocks.len(),
          "hits":r.hits+i.hits,"misses":r.misses+i.misses,"evictions":r.evictions+i.evictions,
          "row_cache":r.stats(),"index_cache":i.stats(),
          "index_build":{"runs":b.runs.load(Relaxed),"merges":b.merges.load(Relaxed),
              "scratch_bytes":b.live.load(Relaxed),"peak_scratch_bytes":b.peak.load(Relaxed),
              "written_bytes":b.written.load(Relaxed)},
          "page_read_bytes":self.reads.load(Relaxed),"dirty_bytes":self.dirty.load(Relaxed),
          "scratch_bytes":self.scratch_live.load(Relaxed),"spill_write_bytes":self.spilled.load(Relaxed),
          "spill_read_bytes":self.spill_reads.load(Relaxed)}),
        )
    }
    pub fn store(self: &Arc<Self>, row: Arc<Record>) -> Result<Arc<Body>> {
        let mut size = crate::snapshots::Count::default();
        serde_json::to_writer(&mut size, &row)?;
        let len = size.0 as usize;
        if len > crate::pages::MAX_ROW {
            fail!("row exceeds page format limit")
        }
        let source = if self
            .dirty
            .try_update(Relaxed, Relaxed, |used| {
                used.checked_add(len)
                    .filter(|n| *n <= self.options.dirty_bytes)
            })
            .is_ok()
        {
            Source::Hot(row, self.clone())
        } else {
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
            f.write_all(&bytes)?;
            drop(f);
            scratch.size.fetch_add(size.0, Relaxed);
            self.scratch_live.fetch_add(size.0, Relaxed);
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
        self.pool
            .scratch_live
            .fetch_sub(self.size.load(Relaxed), Relaxed);
    }
}
enum Source {
    Hot(Arc<Record>, Arc<Pool>),
    Cold(Arc<Scratch>, u64, u32),
}
pub(crate) struct Body {
    source: Source,
    len: usize,
}
impl Drop for Body {
    fn drop(&mut self) {
        if let Source::Hot(_, pool) = &self.source {
            pool.dirty.fetch_sub(self.len, Relaxed);
        }
    }
}
impl Body {
    // Repack a cold row without parsing and re-encoding its JSON.
    pub fn append(&self, out: &mut Vec<u8>) -> Result<()> {
        match &self.source {
            Source::Hot(row, _) => serde_json::to_writer(out, row)?,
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
        if let Source::Hot(row, _) = &self.source {
            return Ok(row.clone());
        }
        let mut bytes = Vec::with_capacity(self.len);
        self.append(&mut bytes)?;
        Ok(Arc::new(serde_json::from_slice(&bytes)?))
    }
}

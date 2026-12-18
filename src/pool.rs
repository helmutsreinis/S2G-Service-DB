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
struct Cache {
    blocks: BTreeMap<Id, (u64, Arc<Block>)>,
    age: BTreeMap<u64, Id>,
    clock: u64,
    bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}
impl Cache {
    fn get(&mut self, id: Id) -> Option<Arc<Block>> {
        let (stamp, block) = self.blocks.get_mut(&id)?;
        self.age.remove(stamp);
        self.clock += 1;
        *stamp = self.clock;
        self.age.insert(*stamp, id);
        Some(block.clone())
    }
    fn put(&mut self, id: Id, block: Arc<Block>, capacity: usize) {
        let size = block.size();
        if size > capacity || self.blocks.contains_key(&id) {
            return;
        }
        while self.bytes > capacity - size {
            let (_, old) = self.age.pop_first().expect("nonempty cache");
            self.bytes -= self.blocks.remove(&old).expect("cache entry").1.size();
            self.evictions += 1;
        }
        self.bytes += size;
        self.clock += 1;
        self.age.insert(self.clock, id);
        self.blocks.insert(id, (self.clock, block));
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
}

impl Pool {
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
        scan: bool,
        load: impl FnOnce() -> Result<Block>,
    ) -> Result<Arc<Block>> {
        if !scan {
            let mut cache = self.cache.lock().map_err(|_| Error::Unknown)?;
            if let Some(b) = cache.get(id) {
                cache.hits += 1;
                return Ok(b);
            }
            cache.misses += 1;
        }
        let block = Arc::new(load()?);
        self.reads.fetch_add(block.data.len() as u64, Relaxed);
        if !scan {
            self.cache.lock().map_err(|_| Error::Unknown)?.put(
                id,
                block.clone(),
                self.options.cache_bytes,
            );
        }
        Ok(block)
    }
    pub fn stats(&self) -> Result<Value> {
        let cache = self.cache.lock().map_err(|_| Error::Unknown)?;
        Ok(
            json!({"options": self.options, "cached_bytes":cache.bytes, "blocks":cache.blocks.len(),
          "hits":cache.hits,"misses":cache.misses,"evictions":cache.evictions,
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

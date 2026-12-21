//! PC16 keeps physical splits out of logical comparisons and index keys.
//! The array envelope cannot collide with an ordinary object row.
use super::*;
use crate::{
    model::{Row, expand},
    storage::{digest, stage_blob},
};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// Hints only. Never retain field names, keys or values.
#[derive(Default)]
pub(crate) struct Samples {
    ticks: AtomicU64,
    counts: Mutex<BTreeMap<u64, (u8, u8)>>,
}
fn slot(table: &str, key: &str, name: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (table, crc32fast::hash(key.as_bytes()) % 16, name).hash(&mut h);
    h.finish()
}
impl Samples {
    pub fn entries(&self) -> usize {
        self.counts.lock().map_or(0, |m| m.len())
    }
    pub fn observe(&self, table: &str, key: &str, row: &Record, selected: impl Fn(&str) -> bool) {
        // Mix the sequence to avoid aliasing with periodic workloads.
        let tick = self.ticks.fetch_add(1, Relaxed);
        if tick.wrapping_mul(0x9e3779b97f4a7c15) >> 62 != 0 {
            return;
        }
        let Ok(mut map) = self.counts.try_lock() else {
            return;
        };
        for (name, value) in row.iter() {
            if !matches!(value, Value::String(_) | Value::Object(_) | Value::Array(_)) {
                continue;
            }
            let id = slot(table, key, name);
            if map.len() >= 4096 && !map.contains_key(&id) {
                map.pop_first();
            }
            let (total, hits) = map.entry(id).or_default();
            if *total >= 32 {
                *total /= 2;
                *hits /= 2;
            }
            *total += 1;
            *hits += u8::from(selected(name));
        }
    }
    fn inline(&self, table: &str, key: &str, name: &str, split: bool) -> bool {
        let Some((total, hits)) = self
            .counts
            .lock()
            .ok()
            .and_then(|m| m.get(&slot(table, key, name)).copied())
        else {
            return false;
        };
        total >= 6
            && if split {
                hits * 4 >= total * 3
            } else {
                hits * 4 > total
            }
    }
}

const MIN: usize = crate::storage::SPLIT_MIN;
const MAX: usize = 32768;
const STAGE_LIMIT: u64 = 128;

impl Block {
    pub(super) fn split(&self, i: usize) -> bool {
        self.frame(i).2.first() == Some(&b'[')
    }
    // Only unscoped point projections can defer expansion to Txn::field.
    // Predicates, indexing, authorization and mutations get logical values.
    pub(super) fn record(&self, i: usize, defer: bool) -> Result<Arc<Record>> {
        let bytes = self.frame(i).2;
        if !self.split(i) {
            return Ok(Arc::new(serde_json::from_slice(bytes)?));
        }
        let (mut row, refs): (Row, Row) = serde_json::from_slice(bytes)?;
        let dir = self
            .directory
            .as_ref()
            .ok_or_else(|| invalid("missing field directory"))?;
        let mut logical = serde_json::to_vec(&row)?.len();
        if refs.is_empty() {
            fail!("empty split row")
        }
        for (name, reference) in refs {
            let size = reference["bytes"]
                .as_u64()
                .filter(|n| (MIN as u64..=MAX as u64).contains(n))
                .ok_or_else(|| invalid("invalid split size"))? as usize;
            if row.contains_key(&name) || reference["$pulse"].as_str().is_none() {
                fail!("invalid split reference")
            }
            logical += size + name.len() + 3 + usize::from(!row.is_empty());
            if logical > MAX_ROW {
                fail!("oversized split row")
            }
            let value = if defer {
                reference
            } else {
                let value = expand(dir, &reference)?;
                if value.get("$pulse").is_some() || serde_json::to_vec(&value)?.len() != size {
                    fail!("invalid split field")
                }
                value
            };
            row.insert(name, value);
        }
        Ok(Arc::new(row.into()))
    }
}

#[derive(Default)]
pub(super) struct Placement {
    adaptive: bool,
    previous: Option<Arc<Base>>,
    table: String,
    pending: BTreeMap<String, Vec<u8>>,
}
impl Placement {
    pub(super) fn select(&mut self, table: &str, rows: &Rows, live: bool, mode: crate::RowLayout) {
        self.table.clear();
        self.table.push_str(table);
        // Offline copies must remain independent of the source directory.
        self.adaptive = live && mode == crate::RowLayout::Adaptive;
        self.previous = if self.adaptive {
            rows.base.clone()
        } else {
            None
        };
    }
    pub(super) fn sync(&self, pool: &Pool, stats: &mut layout::PageStats) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let dir = pool
            .directory
            .get()
            .ok_or_else(|| invalid("field directory"))?;
        let writer = pool.blobs.writer()?;
        let jobs: Vec<_> = self.pending.values().collect();
        stats.staged_payloads = jobs.len() as u64;
        // At most 4 MiB staged per checkpoint. Join every worker before
        // crossing the shared directory barrier and publishing references.
        let stage = |chunk: &[&Vec<u8>]| -> Result<()> {
            for bytes in chunk {
                stage_blob(dir, bytes, Some(&writer))?;
            }
            Ok(())
        };
        if jobs.len() < 4 {
            stage(&jobs)?;
        } else {
            std::thread::scope(|scope| -> Result<()> {
                let mut chunks = jobs.chunks(jobs.len().div_ceil(4));
                let local = chunks.next().ok_or(Error::Unknown)?;
                let mut workers = Vec::new();
                for chunk in chunks {
                    workers.push(
                        std::thread::Builder::new().spawn_scoped(scope, move || stage(chunk))?,
                    );
                }
                let mut result = stage(local);
                for job in workers {
                    result = result.and(job.join().unwrap_or(Err(Error::Unknown)));
                }
                result
            })?;
        }
        pool.blobs.sync(dir)
    }
    pub(super) fn append(
        &mut self,
        row: RowRef<'_>,
        key: &str,
        out: &mut Vec<u8>,
        plan: &mut layout::Plan,
        pool: &Pool,
    ) -> Result<()> {
        if let RowRef::Disk(block, i) = &row {
            if block.split(*i) {
                if !self.adaptive {
                    serde_json::to_writer(out, &*block.record(*i, false)?)?;
                    return Ok(());
                }
                plan.split = true;
            }
            return row.append(out);
        }
        let start = out.len();
        row.append(out)?;
        let Some(base) = &self.previous else {
            return Ok(());
        };
        if out.len() - start < MIN {
            return Ok(());
        }
        // Compare only rewritten rows with a previous committed version.
        // Inserts and changed fields stay inline until a later stable sample.
        let Some((block, i)) = base.find(key)? else {
            return Ok(());
        };
        let old = block.record(i, true)?;
        let mut current: Row = serde_json::from_slice(&out[start..])?;
        let mut refs = Row::new();
        for (name, value) in &current {
            if value.get("$pulse").is_some()
                || !matches!(value, Value::String(_) | Value::Object(_) | Value::Array(_))
            {
                continue;
            }
            let Some(prior) = old.get(name) else { continue };
            let prior_id = prior["$pulse"].as_str();
            if prior_id.is_none() && prior != value {
                continue;
            }
            let bytes = serde_json::to_vec(value)?;
            if !(MIN..=MAX).contains(&bytes.len()) {
                continue;
            }
            if pool
                .samples
                .inline(&self.table, key, name, prior_id.is_some())
            {
                plan.stats.sampled_inline += 1;
                continue;
            }
            if let Some(id) = prior_id {
                if digest(&bytes) == id {
                    refs.insert(name.clone(), prior.clone());
                    plan.stats.carried_fields += 1;
                }
            } else if plan.stats.split_fields < STAGE_LIMIT {
                let id = digest(&bytes);
                refs.insert(name.clone(), json!({"$pulse":id,"bytes":bytes.len()}));
                plan.stats.split_fields += 1;
                plan.stats.split_bytes += bytes.len() as u64;
                self.pending.entry(id).or_insert(bytes);
            }
        }
        if !refs.is_empty() {
            current.retain(|name, _| !refs.contains_key(name));
            out.truncate(start);
            serde_json::to_writer(out, &(current, refs))?;
            plan.split = true;
        }
        Ok(())
    }
}

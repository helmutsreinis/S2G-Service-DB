//! PC16 split fields and PC17 packed fields stay out of logical comparisons and index keys.
//! The array envelope cannot collide with an ordinary object row.
use super::*;
use crate::{
    model::{Row, expand_charged},
    storage::{digest, stage_blob},
};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// Hints only. Never retain field names, keys or values.
#[derive(Default)]
pub(crate) struct Samples {
    sync_cost: AtomicU64,
    rotations: AtomicU64,
    ticks: AtomicU64,
    counts: Mutex<BTreeMap<u64, (u8, u8)>>,
}
fn slot(table: &str, key: &str, name: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (table, crc32fast::hash(key.as_bytes()) % 16, name).hash(&mut h);
    h.finish()
}
impl Samples {
    pub fn sync_cost(&self) -> u64 {
        match self.sync_cost.load(Relaxed) {
            0 => 8192,
            n => n,
        }
    }
    // Only successful checkpoints train this store. Convert observed time
    // to a byte penalty at a conservative 16 bytes/us reference rate.
    pub fn calibrate(&self, pages: &layout::PageStats) {
        if pages.staged_payloads == 0 {
            return;
        }
        let unit = pages.payload_stage_us / pages.staged_payloads;
        // Compress the slow tail so a single long flush cannot dominate.
        let raw = unit.saturating_mul(16);
        let sample = raw.clamp(2048, 131072) + (raw.saturating_sub(131072) / 4).min(393216);
        self.sync_cost
            .store((self.sync_cost() * 7 + sample) / 8, Relaxed);
    }
    pub fn compaction_turn(&self) -> Option<usize> {
        let tick = self.rotations.fetch_add(1, Relaxed);
        tick.is_multiple_of(8).then_some((tick / 8) as usize)
    }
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
    // Estimate avoided writes and projected reads against a one-time copy,
    // a share of the sync and future marker / random read costs.
    fn worth(
        &self,
        table: &str,
        key: &str,
        name: &str,
        size: usize,
        dirty: usize,
        rows: usize,
    ) -> bool {
        let (reads, hits) = self
            .counts
            .lock()
            .ok()
            .and_then(|m| m.get(&slot(table, key, name)).copied())
            .unwrap_or_default();
        let rewrites = (4 * dirty.min(rows)) / rows.max(1);
        let skipped = usize::from(reads - hits).min(8);
        let benefit = (rewrites + skipped) * (size - 256);
        let cost = size
            + self.sync_cost() as usize / dirty.clamp(1, 16)
            + usize::from(hits) * (size + 4096);
        benefit > cost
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
            return serde_json::from_slice::<Record>(bytes)?.decoded(self.decoded_budget.as_ref());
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
                let value = expand_charged(dir, &reference, Some(&self.transient_budget))?;
                if value.get("$pulse").is_some() || serde_json::to_vec(&value)?.len() != size {
                    fail!("invalid split field")
                }
                value
            };
            row.insert(name, value);
        }
        Record::from(row).decoded(self.decoded_budget.as_ref())
    }
}

#[derive(Default)]
pub(super) struct Placement {
    pub(super) compact: Option<usize>,
    pub(super) rewrite: std::collections::BTreeSet<usize>,
    remap: BTreeMap<String, BTreeMap<String, Value>>,
    adaptive: bool,
    previous: Option<Arc<Base>>,
    table: String,
    pending: BTreeMap<String, Vec<u8>>,
    planned: BTreeMap<String, Row>,
    charges: Vec<crate::budget::Lease>,
}
impl Placement {
    pub(super) fn repacking(&self) -> bool {
        !self.remap.is_empty()
    }
    fn replacement(&self, marker: &Value) -> Option<&Value> {
        self.remap
            .get(marker["$pulse"].as_str()?)?
            .get(marker["member"].as_str()?)
    }
    // Partition using directory counts only. Unvisited pages keep their
    // references. An alias outside the partition may retain the source
    // pack, so only a whole-table scan reports estimated dead bytes.
    fn partitions(base: &Base) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let mut start = 0;
        std::iter::from_fn(move || {
            if start >= base.pages.len() {
                return None;
            }
            let first = start;
            let (mut bytes, mut rows) = (0u64, 0u64);
            for p in base.pages[first..].iter().take(128) {
                bytes += u64::from(p.length);
                rows += u64::from(p.count);
                if start > first && (bytes > 8 << 20 || rows > 8192) {
                    break;
                }
                start += 1;
            }
            Some(first..start)
        })
    }
    fn collect(
        &mut self,
        rows: &Rows,
        base: &Base,
        pool: &Pool,
        stats: &mut layout::PageStats,
        unique: &mut BTreeMap<String, Vec<u8>>,
    ) -> Result<()> {
        let count = Self::partitions(base).count();
        if count == 0 {
            return Ok(());
        }
        let part = self.compact.ok_or(Error::Unknown)? % count;
        let window = Self::partitions(base).nth(part).ok_or(Error::Unknown)?;
        stats.pack_partition = part as u64;
        stats.pack_partitions = count as u64;
        if base.pages[window.start].length > 8 << 20 {
            return Ok(());
        }
        let mut roots = BTreeMap::<String, BTreeMap<String, (u64, u64)>>::new();
        let mut pages = BTreeMap::<String, std::collections::BTreeSet<usize>>::new();
        for page in window {
            let block = base.load(page, true)?;
            stats.pack_scan_pages += 1;
            for i in 0..block.offsets.len() {
                if !block.split(i) {
                    continue;
                }
                let key = block.frame(i).0;
                let current = match rows.delta.get(key) {
                    None => None,
                    Some(v) => match &v.body {
                        Some(Payload::Record(body)) => Some(body.read()?),
                        _ => continue,
                    },
                };
                let (_, refs): (serde::de::IgnoredAny, Row) =
                    serde_json::from_slice(block.frame(i).2)?;
                for (name, marker) in refs {
                    let Some(id) = marker["member"].as_str() else {
                        continue;
                    };
                    let root = crate::model::text(&marker, "$pulse")?;
                    if roots.len() >= 32 && !roots.contains_key(root) {
                        continue;
                    }
                    if let Some(record) = &current {
                        let Some(v) = record.get(&name) else { continue };
                        if digest(&serde_json::to_vec(v)?) != id {
                            continue;
                        }
                    }
                    let offset = marker["offset"].as_u64().ok_or(Error::Unknown)?;
                    let size = marker["bytes"]
                        .as_u64()
                        .filter(|n| (4096..=32768).contains(n))
                        .ok_or(Error::Unknown)?;
                    let group = roots.entry(root.to_owned()).or_default();
                    if group.len() >= 64 && !group.contains_key(id) {
                        fail!("invalid pack width")
                    }
                    let touched = pages.entry(root.to_owned()).or_default();
                    touched.insert(page);
                    group.insert(id.to_owned(), (offset, size));
                }
            }
        }
        let dir = pool.directory.get().ok_or(Error::Unknown)?;
        for (root, members) in roots {
            if stats.compacted_packs >= 2
                || unique.len() + members.len() + stats.split_fields as usize > STAGE_LIMIT as usize
            {
                break;
            }
            let touched = pages.remove(&root).ok_or(Error::Unknown)?;
            if touched.len() > 128 {
                continue;
            }
            if root.len() != 64 || !root.bytes().all(|b| b.is_ascii_hexdigit()) {
                fail!("invalid pack id")
            }
            let size = std::fs::metadata(dir.join(&root))?.len();
            let live = members.values().map(|(_, n)| n + 1).sum::<u64>() + 1;
            if size < 2 * live || size > 256 << 10 || pool.transient.available() < live * 3 {
                continue;
            }
            crate::storage::verify_payload(dir, &root)?;
            for (id, (offset, n)) in members {
                self.charges.extend(pool.transient.transient(n as usize)?);
                let data = crate::storage::read_member(dir, &root, offset, n, &id)?;
                unique.insert(id.clone(), data);
                self.remap
                    .entry(root.clone())
                    .or_default()
                    .insert(id, Value::Null);
            }
            self.rewrite.extend(touched);
            stats.compacted_packs += 1;
            stats.pack_local_unused_bytes += size - live;
            if count == 1 {
                stats.pack_dead_bytes += size - live;
            }
        }
        Ok(())
    }
    pub(super) fn select(
        &mut self,
        table: &str,
        rows: &Rows,
        live: bool,
        pool: &Pool,
        stats: &mut layout::PageStats,
    ) -> Result<()> {
        self.table.clear();
        self.table.push_str(table);
        self.planned.clear();
        self.remap.clear();
        self.rewrite.clear();
        self.adaptive = live && pool.layout == crate::RowLayout::Adaptive;
        self.previous = if self.adaptive && rows.split {
            rows.base.clone()
        } else {
            None
        };
        let Some(base) = rows.base.as_ref().filter(|_| self.adaptive) else {
            return Ok(());
        };
        let mut unique = BTreeMap::new();
        if self.compact.is_some() && !pool.memory.as_ref().is_some_and(|g| g.pressured()) {
            self.collect(rows, base, pool, stats, &mut unique)?;
        }
        // Plan only new candidates. Existing split references can be carried
        // without limit by the streaming writer.
        'keys: for (key, version) in rows.delta.iter() {
            if stats.split_fields >= STAGE_LIMIT || unique.len() >= STAGE_LIMIT as usize {
                break;
            }
            let Some(Payload::Record(body)) = &version.body else {
                continue;
            };
            if body.encoded_len() < MIN {
                continue;
            }
            let Some((block, i)) = base.find(key)? else {
                continue;
            };
            let old = block.record(i, true)?;
            let current = body.read()?;
            for (name, value) in current.iter() {
                if value.get("$pulse").is_some()
                    || !matches!(value, Value::String(_) | Value::Array(_) | Value::Object(_))
                    || old.get(name) != Some(value)
                {
                    continue;
                }
                let mut count = crate::snapshots::Count::default();
                serde_json::to_writer(&mut count, value)?;
                let size = count.0 as usize;
                if !(MIN..=MAX).contains(&size) {
                    continue;
                }
                if pool.samples.inline(table, key, name, false) {
                    stats.sampled_inline += 1;
                    continue;
                }
                if !pool
                    .samples
                    .worth(table, key, name, size, rows.pending(), rows.len())
                {
                    stats.cost_deferred += 1;
                    continue;
                }
                let reservation = pool.transient.transient(size)?;
                let bytes = serde_json::to_vec(value)?;
                let id = digest(&bytes);
                if let std::collections::btree_map::Entry::Vacant(slot) = unique.entry(id.clone()) {
                    slot.insert(bytes);
                    self.charges.extend(reservation);
                }
                self.planned
                    .entry(key.clone())
                    .or_default()
                    .insert(name.to_string(), Value::String(id));
                stats.split_fields += 1;
                stats.split_bytes += size as u64;
                if stats.split_fields >= STAGE_LIMIT || unique.len() >= STAGE_LIMIT as usize {
                    break 'keys;
                }
            }
        }
        // Each pack is an ordinary compact JSON array. Its digest participates
        // in the existing writer journal, recovery summaries and sweep.
        let mut markers = BTreeMap::new();
        let mut items = unique.into_iter().peekable();
        while items.peek().is_some() {
            let mut chunk = Vec::new();
            let mut len = 1;
            while let Some((_, b)) = items.peek() {
                if len + b.len() + 1 > 256 << 10 {
                    break;
                }
                len += b.len() + 1;
                chunk.push(items.next().ok_or(Error::Unknown)?);
            }
            if chunk.len() == 1 {
                let (id, bytes) = chunk.pop().ok_or(Error::Unknown)?;
                markers.insert(id.clone(), json!({"$pulse":id,"bytes":bytes.len()}));
                self.pending.insert(id, bytes);
            } else {
                let _packing = pool.transient.transient(len)?;
                self.charges
                    .extend(pool.transient.transient(chunk.len() + 1)?);
                let mut pack = Vec::with_capacity(len);
                pack.push(b'[');
                let mut ranges = Vec::new();
                for (id, bytes) in chunk {
                    ranges.push((id, pack.len(), bytes.len()));
                    pack.extend_from_slice(&bytes);
                    pack.push(b',');
                }
                *pack.last_mut().ok_or(Error::Unknown)? = b']';
                let root = digest(&pack);
                stats.packed_fields += ranges.len() as u64;
                for (id, offset, size) in ranges {
                    markers.insert(
                        id.clone(),
                        json!({"$pulse":root,"member":id,"offset":offset,"bytes":size}),
                    );
                }
                self.pending.insert(root, pack);
            }
        }
        for map in self.remap.values_mut() {
            for (id, marker) in map {
                *marker = markers.get(id).ok_or(Error::Unknown)?.clone();
            }
        }
        for row in self.planned.values_mut() {
            for field in row.values_mut() {
                *field = markers
                    .get(field.as_str().ok_or(Error::Unknown)?)
                    .ok_or(Error::Unknown)?
                    .clone();
            }
        }
        Ok(())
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
        stats.staged_bytes = jobs.iter().map(|b| b.len() as u64).sum();
        // At most 4 MiB staged per checkpoint. Join every worker before
        // crossing the shared directory barrier and publishing references.
        let stage = |chunk: &[&Vec<u8>]| -> Result<()> {
            for bytes in chunk {
                stage_blob(dir, bytes, Some(&writer))?;
            }
            Ok(())
        };
        let started = std::time::Instant::now();
        if jobs.len() < 2 {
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
        stats.payload_stage_us = started.elapsed().as_micros() as u64;
        // Checkpoint::sync_files crosses the shared directory barrier
        // before publication. The checkpoint guard excludes reclamation.
        Ok(())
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
                if self.repacking() {
                    let (inline, mut refs): (Row, Row) = serde_json::from_slice(block.frame(*i).2)?;
                    for marker in refs.values_mut() {
                        if let Some(new) = self.replacement(marker) {
                            *marker = new.clone();
                        }
                    }
                    serde_json::to_writer(out, &(inline, refs))?;
                    return Ok(());
                }
            }
            return row.append(out);
        }
        let start = out.len();
        row.append(out)?;
        if out.len() - start < MIN {
            return Ok(());
        }
        let mut refs = self.planned.remove(key).unwrap_or_default();
        let prior = if let Some(base) = &self.previous
            && let Some((block, i)) = base.find(key)?
            && block.split(i)
        {
            Some(block.record(i, true)?)
        } else {
            None
        };
        if refs.is_empty() && prior.is_none() {
            return Ok(());
        }
        let mut current: Row = serde_json::from_slice(&out[start..])?;
        if let Some(old) = prior {
            for (name, value) in &current {
                let Some(marker) = old.get(name) else {
                    continue;
                };
                let Some(root) = marker["$pulse"].as_str() else {
                    continue;
                };
                let id = marker["member"].as_str().unwrap_or(root);
                if value.get("$pulse").is_some() || digest(&serde_json::to_vec(value)?) != id {
                    continue;
                }
                if pool.samples.inline(&self.table, key, name, true) {
                    plan.stats.sampled_inline += 1;
                    continue;
                }
                refs.insert(
                    name.clone(),
                    self.replacement(marker).unwrap_or(marker).clone(),
                );
                plan.stats.carried_fields += 1;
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

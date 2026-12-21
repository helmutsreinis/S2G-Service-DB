//! Build a secondary index from an existing snapshot. Keep small indexes
//! in the overlay. Sort larger inputs in bounded batches and merge private
//! runs. The WAL may identify an optional PR01 or PR02 cache. A checkpoint never
//! references these files.
use super::*;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use std::{cmp::Reverse, collections::BinaryHeap};

// Project a single field while scanning immutable rows. Keep the ordinary
// JSON value encoding, including null, escapes and exact numeric tokens.
struct Column<'a>(&'a str);
impl<'de> DeserializeSeed<'de> for Column<'_> {
    type Value = bool;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<bool, D::Error> {
        d.deserialize_str(self)
    }
}
impl Visitor<'_> for Column<'_> {
    type Value = bool;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("column name")
    }
    fn visit_str<E: serde::de::Error>(self, s: &str) -> std::result::Result<bool, E> {
        Ok(self.0 == s)
    }
}
struct Projection<'a>(&'a str);
impl<'de> Visitor<'de> for Projection<'_> {
    type Value = Option<String>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("record")
    }
    fn visit_map<A: MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut key = None;
        while let Some(selected) = map.next_key_seed(Column(self.0))? {
            if selected {
                key = Some(map.next_value::<serde_json::Value>()?.to_string());
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(key)
    }
}
fn projected(bytes: &[u8], column: &str) -> Result<Option<String>> {
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let result = (&mut decoder).deserialize_map(Projection(column))?;
    decoder.end()?;
    Ok(result)
}

const MAX_KEYS: usize = 32768;
#[test]
fn projected_keys_match_full_json() -> Result<()> {
    let bytes = r#"{"x":"\u03c0雪\"\n","y":null,"n":0.00120,"a":[1,{"object":true}],"wide":123456789012345678901234567890}"#.as_bytes();
    let row: Record = serde_json::from_slice(bytes)?;
    for name in ["x", "y", "n", "a", "missing", "wide"] {
        assert_eq!(projected(bytes, name)?, crate::model::index_key(&row, name));
    }
    assert!(projected(br#"{"x":0} junk"#, "x").is_err());
    Ok(())
}
const KEY_BYTES: usize = (2 << 20) - MAX_KEYS * size_of::<(u32, u32)>();
const FAN_IN: usize = 32;

// Oversized memberships can make a single page much larger than its
// target. Merge earlier when simultaneous input pages exceed the ordinary
// working set. At least two inputs are needed to make progress.
fn ready(runs: &[Rows]) -> bool {
    runs.len() >= FAN_IN
        || (runs.len() > 1
            && runs
                .iter()
                .filter_map(|run| {
                    run.base
                        .as_ref()?
                        .pages
                        .iter()
                        .map(|p| p.length as u64)
                        .max()
                })
                .sum::<u64>()
                >= 2 << 20)
}

// One contiguous allocation avoids a separate boxed allocation per key.
#[derive(Default)]
pub(crate) struct Batch {
    data: String,
    slots: Vec<(u32, u32)>,
}
impl Batch {
    pub(crate) fn clear(&mut self) {
        self.slots.clear();
        self.data.clear();
        if self.data.capacity() > KEY_BYTES {
            self.data = String::new();
        }
    }
    fn full(&self, n: usize) -> bool {
        !self.slots.is_empty() && (self.slots.len() == MAX_KEYS || self.data.len() + n > KEY_BYTES)
    }
    fn push(&mut self, v: &str, pk: &str) {
        let start = self.data.len();
        let end = start + v.len() + pk.len() + 1;
        if end > TARGET && end > self.data.capacity() {
            self.data.reserve_exact(KEY_BYTES.max(end) - start);
        }
        self.data.push_str(v);
        self.data.push('\0');
        self.data.push_str(pk);
        self.slots.push((start as u32, self.data.len() as u32));
    }
    fn sorted(&mut self) -> impl DoubleEndedIterator<Item = Result<String>> {
        let data = &self.data;
        self.slots
            .sort_unstable_by_key(|&(a, b)| &data[a as usize..b as usize]);
        self.slots
            .iter()
            .map(move |&(a, b)| Ok(data[a as usize..b as usize].to_owned()))
    }
}

impl Rows {
    pub fn build_index(
        &self,
        seq: u64,
        pool: &Arc<Pool>,
        columns: &str,
        statement: Option<&crate::Statement>,
    ) -> Result<Rows> {
        let mut permit = pool.sorter()?;
        let _workspace = pool.transient.transient(2 << 20)?;
        let mut oversized = None;
        let batch = &mut permit.batch;
        let mut levels: Vec<Vec<Rows>> = Vec::new();
        let single = !columns.contains(',');
        for row in self.entries() {
            if let Some(s) = statement {
                s.check()?;
            }
            let (pk, _, row) = row?;
            let value = match row {
                RowRef::Disk(block, i) if single && !block.split(i) => {
                    projected(block.frame(i).2, columns)?
                }
                other => crate::model::index_key(other.read()?.as_ref(), columns),
            };
            let Some(v) = value else { continue };
            let size = v.len() + 1 + pk.len();
            if size > MAX_INDEX {
                fail!("index key too large")
            }
            // One large membership may occupy a run by itself.
            if batch.full(size) {
                let mut run = index_run::write(batch.sorted().rev(), pool, seq, false, false)?;
                batch.clear();
                oversized = None;
                let mut i = 0;
                loop {
                    if i == levels.len() {
                        levels.push(Vec::new());
                    }
                    levels[i].push(run);
                    if !ready(&levels[i]) {
                        break;
                    }
                    run = merge(std::mem::take(&mut levels[i]), pool, seq, None, statement)?;
                    i += 1;
                }
            }
            if size > KEY_BYTES {
                oversized = pool.transient.transient(size - KEY_BYTES)?;
            }
            batch.push(&v, &pk);
        }
        let _oversized = oversized;
        if levels.is_empty() {
            if batch.data.len() + batch.slots.len() * size_of::<(u32, u32)>() <= TARGET {
                let mut result = Rows::default();
                for &(a, b) in &batch.slots {
                    let (v, pk) = batch.data[a as usize..b as usize]
                        .split_once('\0')
                        .ok_or_else(|| invalid("invalid membership"))?;
                    result.member(v, pk, true, seq, pool)?;
                }
                return Ok(result);
            }
            return index_run::write(batch.sorted(), pool, seq, false, true);
        }
        // Keep the tail in its existing workspace. Spilling it just to read
        // it immediately would cost up to another full run of disk space.
        let mut pending = Vec::new();
        for level in levels.into_iter().filter(|l| !l.is_empty()) {
            for run in level {
                pending.push(run);
                if ready(&pending) {
                    let merged = merge(std::mem::take(&mut pending), pool, seq, None, statement)?;
                    pending.push(merged);
                }
            }
        }
        merge(pending, pool, seq, Some(batch), statement)
    }
}

// Only one page and one next key per input. The scan bypasses cache
// admission and verifies CRC, order and framing before any key is used.
fn merge(
    runs: Vec<Rows>,
    pool: &Arc<Pool>,
    seq: u64,
    tail: Option<&mut Batch>,
    statement: Option<&crate::Statement>,
) -> Result<Rows> {
    let expected =
        runs.iter().map(Rows::len).sum::<usize>() + tail.as_ref().map_or(0, |t| t.slots.len());
    let last = tail.is_some();
    let mut cursors: Vec<Box<dyn Iterator<Item = Result<String>> + '_>> =
        Vec::with_capacity(runs.len() + 1);
    for r in runs {
        cursors.push(Box::new(r.merge_keys()?));
    }
    if let Some(tail) = tail {
        cursors.push(Box::new(tail.sorted()));
    }
    let mut heap = BinaryHeap::with_capacity(cursors.len());
    for (i, cursor) in cursors.iter_mut().enumerate() {
        if let Some(key) = cursor.next().transpose()? {
            heap.push(Reverse((key, i)));
        }
    }
    let ordered = std::iter::from_fn(|| {
        if let Some(s) = statement
            && let Err(e) = s.check()
        {
            return Some(Err(e));
        }
        let Reverse((key, i)) = heap.pop()?;
        match cursors[i].next() {
            Some(Ok(next)) => heap.push(Reverse((next, i))),
            Some(Err(e)) => return Some(Err(e)),
            None => {}
        }
        Some(Ok(key))
    });
    let merged = index_run::write(ordered, pool, seq, true, last)?;
    if merged.len() != expected {
        fail!("incomplete index merge")
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn backwards_runs_release_disk_while_preserving_key_order() -> Result<()> {
        let pool = Arc::new(Pool::default());
        // Non-repeating printable suffixes force the physical file over
        // the truncate threshold even when the codec is enabled.
        let key = |i: u32| {
            let mut x = 1 + i;
            let mut key = format!("{i:06}-");
            for _ in 0..250 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                key.push((b'A' + (x % 26) as u8) as char);
            }
            format!("{key}\0{i}")
        };
        let run = index_run::write((0..4000).rev().map(|n| Ok(key(n))), &pool, 1, false, false)?;
        assert!(run.pages() > 10);
        let mut it = run.merge_keys()?;
        for i in 0..4000 {
            assert_eq!(it.next().unwrap()?, key(i));
            if i == 2000 {
                assert!(
                    pool.stats()?["index_build"]["trimmed_bytes"]
                        .as_u64()
                        .unwrap()
                        >= 256 << 10
                );
            }
        }
        assert!(it.next().is_none());
        drop(it);
        assert_eq!(pool.stats()?["index_build"]["scratch_bytes"], 0);
        Ok(())
    }

    #[test]
    fn sort_slots_wait_then_transfer_empty_workspace() -> Result<()> {
        let pool = Pool::default();
        let mut first = pool.sorter()?;
        let second = pool.sorter()?;
        first.batch.push("v", "id");
        let capacity = first.batch.data.capacity();
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                let permit = pool.sorter().unwrap();
                assert!(permit.batch.data.is_empty() && permit.batch.slots.is_empty());
                assert_eq!(permit.batch.data.capacity(), capacity);
            });
            let start = std::time::Instant::now();
            while pool.stats().unwrap()["index_build"]["waiting"] != 1 {
                if start.elapsed().as_secs() >= 5 {
                    drop(first);
                    panic!("sorter did not wait")
                }
                std::thread::yield_now();
            }
            drop(first);
            job.join().unwrap();
        });
        drop(second);
        let stats = pool.stats()?["index_build"].clone();
        assert_eq!(stats["active"], 0);
        assert_eq!(stats["peak_active"], 2);
        assert_eq!(stats["waits"], 1);
        assert_eq!(stats["waiting"], 0);
        Ok(())
    }

    #[test]
    fn damaged_scratch_run_aborts_merge_and_releases_files() -> Result<()> {
        let pool = Arc::new(Pool::default());
        let make = || {
            (0..FAN_IN)
                .map(|n| {
                    index_run::write(
                        std::iter::once(Ok(format!("1\x00{n}"))),
                        &pool,
                        1,
                        false,
                        false,
                    )
                })
                .collect::<Result<Vec<_>>>()
        };
        let merged = merge(make()?, &pool, 1, None, None)?;
        assert_eq!(merged.verify_members()?, FAN_IN);
        drop(merged);
        let runs = make()?;
        let source = &runs[0].base.as_ref().unwrap().files[""];
        {
            let mut file = source.file.lock().unwrap();
            file.rewind()?;
            file.write_all(&[255])?;
        }
        assert!(merge(runs, &pool, 1, None, None).is_err());
        assert_eq!(pool.stats()?["index_build"]["merges"], 1);
        assert_eq!(pool.stats()?["index_build"]["scratch_bytes"], 0);
        Ok(())
    }
}

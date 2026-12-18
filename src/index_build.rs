//! Build a secondary index from an existing snapshot. Keep small indexes
//! in the overlay. Sort larger inputs in bounded batches and merge private
//! PC04 runs. Neither the WAL nor a manifest ever names a scratch file.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

const MAX_KEYS: usize = 32768;
const KEY_BYTES: usize = (2 << 20) - MAX_KEYS * size_of::<Box<str>>();
const FAN_IN: usize = 8;

impl Rows {
    pub fn build_index(
        &self,
        seq: u64,
        pool: &Arc<Pool>,
        value: impl Fn(&Record) -> Option<String>,
    ) -> Result<Rows> {
        let mut keys = Vec::new();
        let mut bytes = 0;
        let mut levels: Vec<Vec<Rows>> = Vec::new();
        for row in self.iter() {
            let (pk, _, record) = row?;
            let Some(v) = value(&record) else { continue };
            let size = v.len() + 1 + pk.len();
            if size > MAX_INDEX {
                fail!("index key too large")
            }
            // One large membership may occupy a run by itself.
            if !keys.is_empty() && (keys.len() == MAX_KEYS || bytes + size > KEY_BYTES) {
                let mut run = sort_run(std::mem::take(&mut keys), pool, seq)?;
                bytes = 0;
                let mut i = 0;
                loop {
                    if i == levels.len() {
                        levels.push(Vec::new());
                    }
                    levels[i].push(run);
                    if levels[i].len() < FAN_IN {
                        break;
                    }
                    run = merge(&levels[i], pool, seq)?;
                    levels[i].clear();
                    i += 1;
                }
            }
            let mut key = String::with_capacity(size);
            key.push_str(&v);
            key.push('\0');
            key.push_str(&pk);
            bytes += size;
            keys.push(key.into_boxed_str());
        }
        if levels.is_empty() && bytes + keys.len() * size_of::<Box<str>>() <= TARGET {
            let mut result = Rows::default();
            for key in keys {
                let (v, pk) = key
                    .split_once('\0')
                    .ok_or_else(|| invalid("invalid membership"))?;
                result.member(v, pk, true, seq)?;
            }
            return Ok(result);
        }
        let mut run = sort_run(keys, pool, seq)?;
        // Each partially filled tier has at most FAN_IN - 1 runs.
        for mut level in levels {
            if !level.is_empty() {
                level.push(run);
                run = merge(&level, pool, seq)?;
            }
        }
        Ok(run)
    }
}

fn sort_run(mut keys: Vec<Box<str>>, pool: &Arc<Pool>, seq: u64) -> Result<Rows> {
    keys.sort_unstable();
    layout::scratch_pages(
        keys.into_iter().map(|k| Ok(k.into_string())),
        pool,
        seq,
        false,
    )
}

// Only one page and one next key per input. The scan bypasses cache
// admission and verifies CRC, order and framing before any key is used.
fn merge(runs: &[Rows], pool: &Arc<Pool>, seq: u64) -> Result<Rows> {
    let mut cursors = runs.iter().map(Rows::entries).collect::<Vec<_>>();
    let mut heap = BinaryHeap::with_capacity(runs.len());
    for (i, cursor) in cursors.iter_mut().enumerate() {
        if let Some((key, _, _)) = cursor.next().transpose()? {
            heap.push(Reverse((key, i)));
        }
    }
    let ordered = std::iter::from_fn(|| {
        let Reverse((key, i)) = heap.pop()?;
        match cursors[i].next() {
            Some(Ok((next, _, _))) => heap.push(Reverse((next, i))),
            Some(Err(e)) => return Some(Err(e)),
            None => {}
        }
        Some(Ok(key))
    });
    let merged = layout::scratch_pages(ordered, pool, seq, true)?;
    if merged.len() != runs.iter().map(Rows::len).sum::<usize>() {
        fail!("incomplete index merge")
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn damaged_scratch_run_aborts_merge_and_releases_files() -> Result<()> {
        let pool = Arc::new(Pool::default());
        let runs = (0..FAN_IN)
            .map(|n| sort_run(vec![format!("1\x00{n}").into_boxed_str()], &pool, 1))
            .collect::<Result<Vec<_>>>()?;
        let merged = merge(&runs, &pool, 1)?;
        assert_eq!(merged.verify_members()?, FAN_IN);
        drop(merged);
        let source = &runs[0].base.as_ref().unwrap().files[""];
        {
            let mut file = source.file.lock().unwrap();
            file.rewind()?;
            file.write_all(&[255])?;
        }
        assert!(merge(&runs, &pool, 1).is_err());
        assert_eq!(pool.stats()?["index_build"]["merges"], 1);
        drop(runs);
        assert_eq!(pool.stats()?["index_build"]["scratch_bytes"], 0);
        Ok(())
    }
}

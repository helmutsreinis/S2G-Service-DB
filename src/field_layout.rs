//! PC16 keeps physical splits out of logical comparisons and index keys.
//! The array envelope cannot collide with an ordinary object row.
use super::*;
use crate::{
    model::{Row, expand},
    storage::{BlobWriter, digest, stage_blob},
};
use serde_json::{Value, json};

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
    writer: Option<BlobWriter>,
}
impl Placement {
    pub(super) fn select(&mut self, rows: &Rows, live: bool, mode: crate::RowLayout) {
        // Offline copies must remain independent of the source directory.
        self.adaptive = live && mode == crate::RowLayout::Adaptive;
        self.previous = if self.adaptive {
            rows.base.clone()
        } else {
            None
        };
    }
    pub(super) fn sync(&self, pool: &Pool) -> Result<()> {
        if self.writer.is_some() {
            pool.blobs.sync(
                pool.directory
                    .get()
                    .ok_or_else(|| invalid("field directory"))?,
            )?;
        }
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
            let bytes = serde_json::to_vec(value)?;
            if !(MIN..=MAX).contains(&bytes.len()) {
                continue;
            }
            if let Some(id) = prior["$pulse"].as_str() {
                if digest(&bytes) == id {
                    refs.insert(name.clone(), prior.clone());
                    plan.stats.carried_fields += 1;
                }
            } else if prior == value && plan.stats.split_fields < STAGE_LIMIT {
                let dir = pool
                    .directory
                    .get()
                    .ok_or_else(|| invalid("field directory"))?;
                if self.writer.is_none() {
                    self.writer = Some(pool.blobs.writer()?);
                }
                let id = stage_blob(dir, &bytes, self.writer.as_ref())?;
                refs.insert(name.clone(), json!({"$pulse":id,"bytes":bytes.len()}));
                plan.stats.split_fields += 1;
                plan.stats.split_bytes += bytes.len() as u64;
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

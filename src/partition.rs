//! Partition join values and primary keys, never whole row bodies.
//! Chunk the probe side so skew cannot grow an unbounded hash table.
//! Each chunk sees the complete opposite partition before null extension.
use super::*;
use std::collections::HashMap;
use window::{Run, Writer};

fn put(tx: &Txn, files: &mut [Option<Writer>], key: V, payload: V) -> Result<()> {
    let slot = crc32fast::hash(key.to_string().as_bytes()) as usize % files.len();
    let file = &mut files[slot];
    if file.is_none() {
        *file = Some(Writer::new(tx)?);
    }
    file.as_mut()
        .ok_or_else(|| invalid("partition"))?
        .put(&(vec![key], payload))
}
fn ids(payload: V, n: usize) -> Result<Vec<V>> {
    if let V::Array(ids) = payload
        && ids.len() == n
    {
        return Ok(ids);
    }
    fail!("partition tuple width")
}
impl Graph<'_> {
    pub(super) fn partition<'b>(&'b self, prior: Tuples<'b>, s: &Step) -> Result<Tuples<'b>> {
        let target = &self.rel[s.to];
        let count = target.table.rows.len().div_ceil(4096).clamp(4, 32);
        self.partitions.set(self.partitions.get() + count);
        let files = || (0..count).map(|_| None).collect::<Vec<Option<Writer>>>();
        let mut left = files();
        let mut right = files();
        for row in prior {
            self.tx.check_cancel()?;
            let tuple = row?;
            let k = self.value(s, &tuple)?;
            if s.left || !k.is_null() {
                put(self.tx, &mut left, k, V::Array(tuple))?;
            }
        }
        for item in target.table.rows.iter() {
            self.tx.check_cancel()?;
            let (_, _, r) = item?;
            if !self.accepts(s.to, &r)? {
                continue;
            }
            let k = self.join_key(&r, &s.target)?;
            if !k.is_null() {
                put(self.tx, &mut right, k, pk(target.table, &r)?)?;
            }
        }
        let mut output = Writer::new(self.tx)?;
        for (lhs, rhs) in left.into_iter().zip(right) {
            let Some(lhs) = lhs else { continue };
            self.match_partition(
                s,
                lhs.finish()?,
                rhs.map(Writer::finish).transpose()?,
                &mut output,
            )?;
        }
        let mut run = output.finish()?;
        let width = self.rel.len();
        Ok(Box::new(std::iter::from_fn(move || match run.take() {
            Ok(None) => None,
            Ok(Some((_, v))) => Some(ids(v, width)),
            Err(e) => Some(Err(e)),
        })))
    }
    fn match_partition(
        &self,
        s: &Step,
        mut left: Run,
        mut right: Option<Run>,
        output: &mut Writer,
    ) -> Result<()> {
        loop {
            let mut chunk = Vec::new();
            let mut lookup = HashMap::<String, Vec<usize>>::new();
            let mut bytes = 0;
            while chunk.len() < 8192 && bytes < 2 << 20 {
                self.tx.check_cancel()?;
                let Some((mut keys, payload)) = left.take()? else {
                    break;
                };
                let k = keys.pop().ok_or_else(|| invalid("partition key"))?;
                let key = k.to_string();
                bytes +=
                    key.len() + payload.to_string().len() + self.rel.len() * size_of::<V>() + 128;
                if !k.is_null() {
                    lookup.entry(key).or_default().push(chunk.len());
                }
                chunk.push((ids(payload, self.rel.len())?, false));
            }
            if chunk.is_empty() {
                return Ok(());
            }
            if let Some(run) = &mut right {
                run.rewind()?;
                while let Some((mut keys, id)) = run.take()? {
                    self.tx.check_cancel()?;
                    let k = keys.pop().ok_or_else(|| invalid("partition key"))?;
                    if let Some(matches) = lookup.get(&k.to_string()) {
                        for &i in matches {
                            self.charge()?;
                            let (tuple, matched) = &mut chunk[i];
                            if !s.residual.is_empty()
                                && !self.matches_on(s, tuple, self.rel[s.to].get(&id)?.as_ref())?
                            {
                                continue;
                            }
                            *matched = true;
                            tuple[s.to] = id.clone();
                            output.put(&(vec![], V::Array(tuple.clone())))?;
                        }
                    }
                }
            }
            if s.left {
                for (tuple, matched) in chunk {
                    self.tx.check_cancel()?;
                    if !matched {
                        output.put(&(vec![], V::Array(tuple)))?;
                    }
                }
            }
        }
    }
}

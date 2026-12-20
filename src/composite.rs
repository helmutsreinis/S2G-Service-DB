//! Ordered companions for integer tuples. Ordinary posting lists retain
//! their JSON encoding for equality probes and referential integrity.
use super::*;
use crate::{
    model::{Schema, index_key},
    pool::Pool,
};
use std::fmt::Write;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Composite {
    // Distinguish a rebuilt companion from an overlay on the checkpoint cut.
    #[serde(skip)]
    pub(crate) generation: std::sync::Arc<()>,
    pub(crate) rank: Rank,
    #[serde(skip)]
    pub(crate) rows: Rows,
}

const MIN: i128 = i64::MIN as i128;
const END: i128 = i64::MAX as i128 + 1;
type Range = (i128, i128);

fn encode(value: &str, pk: &str) -> Result<String> {
    let tuple: Vec<i64> = serde_json::from_str(value)?;
    let mut out = String::from("~");
    for n in tuple {
        write!(out, "{:016x}", (n as u64) ^ (1 << 63)).map_err(|_| invalid("rank tuple"))?;
    }
    // An integer primary key is a stable numeric tie breaker.
    if !pk.starts_with('[') {
        let n = pk.parse::<i64>().map_err(|_| invalid("rank primary key"))?;
        write!(out, "{:016x}", (n as u64) ^ (1 << 63)).map_err(|_| invalid("rank tuple"))?;
    }
    Ok(out)
}

fn component(key: &str, i: usize) -> Result<i128> {
    let at = 1 + 16 * i;
    let digits = key
        .get(at..at + 16)
        .ok_or_else(|| invalid("short tuple fence"))?;
    let bits = u64::from_str_radix(digits, 16).map_err(|_| invalid("invalid tuple fence"))?;
    Ok(((bits ^ (1 << 63)) as i64) as i128)
}

impl Composite {
    pub(crate) fn eligible(schema: &Schema, cols: &str) -> bool {
        let integer = |c: &str| {
            schema.required.contains(c)
                && matches!(
                    schema.fields.get(c).map(String::as_str),
                    Some("int" | "bigint")
                )
        };
        !schema.collection
            && (2..=4).contains(&cols.split(',').count())
            && cols.split(',').all(integer)
            && (cols == schema.pk || integer(&schema.pk))
    }
    fn build(
        source: &Rows,
        seq: u64,
        pool: &Pool,
        statement: Option<&crate::Statement>,
    ) -> Result<Self> {
        let mut rows = Rows::default();
        for entry in source.primary_keys() {
            if let Some(s) = statement {
                s.check()?;
            }
            let key = entry?;
            let (value, pk) = key.split_once('\0').unwrap_or((&key, &key));
            rows.member(&encode(value, pk)?, pk, true, seq, pool)?;
        }
        let rank = Rank::build(&rows, &pool.metadata)?;
        Ok(Self {
            generation: Default::default(),
            rank,
            rows,
        })
    }
    pub(crate) fn change(
        &mut self,
        old: Option<&str>,
        new: Option<&str>,
        pk: &str,
        seq: u64,
        pool: &Pool,
    ) -> Result<bool> {
        for (value, add) in [(old, false), (new, true)] {
            if let Some(value) = value {
                let encoded = encode(value, pk)?;
                self.rows.member(&encoded, pk, add, seq, pool)?;
                if !self.rank.update(
                    &self.rows,
                    &format!("{encoded}\0{pk}"),
                    add,
                    &pool.metadata,
                )? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    pub(crate) fn verify(&self, table: &Table, cols: &str) -> Result<()> {
        if !Self::eligible(&table.schema, cols)
            || (cols != table.schema.pk && !table.idx.contains_key(cols))
            || self.rows.len() != table.rows.len()
        {
            fail!("invalid composite directory")
        }
        self.rank.verify(&self.rows)?;
        for entry in table.rows.iter() {
            let (pk, _, r) = entry?;
            let value = index_key(&r, cols).ok_or_else(|| invalid("missing ranked tuple"))?;
            let encoded = encode(&value, &pk)?;
            if !self.rows.contains_key(&format!("{encoded}\0{pk}"))? {
                fail!("composite membership mismatch")
            }
        }
        Ok(())
    }
}
impl Table {
    pub(crate) fn build_composites(
        &mut self,
        seq: u64,
        pool: &Pool,
        statement: Option<&crate::Statement>,
    ) -> Result<()> {
        if !(START..=MAX_BLOCKS * HALF).contains(&self.rows.len()) {
            return Ok(());
        }
        for (c, i) in std::iter::once((&self.schema.pk, &self.rows)).chain(self.idx.iter()) {
            if !self.composites.contains_key(c)
                && Composite::eligible(&self.schema, c)
                && i.len() == self.rows.len()
            {
                self.composites
                    .insert(c.clone(), Composite::build(i, seq, pool, statement)?);
            }
        }
        Ok(())
    }
}

pub(crate) struct Selection<'a> {
    pub column: &'a str,
    source: &'a Composite,
    bounds: Vec<Range>,
    desc: bool,
}
impl<'a> Selection<'a> {
    pub(crate) fn choose(
        table: &'a Table,
        order: &[String],
        desc: bool,
        filters: &[(String, String, i64)],
    ) -> Option<Self> {
        if order.is_empty() {
            return None;
        }
        'indexes: for (column, source) in &table.composites {
            let mut fields = column.split(',').collect::<Vec<_>>();
            if column != &table.schema.pk && !fields.contains(&table.schema.pk.as_str()) {
                fields.push(&table.schema.pk)
            }
            let mut bounds = vec![(MIN, END); fields.len()];
            for (field, op, n) in filters {
                let Some(i) = fields.iter().position(|f| *f == field) else {
                    continue 'indexes;
                };
                let (lo, hi) = &mut bounds[i];
                let v = *n as i128;
                match op.as_str() {
                    "=" => {
                        *lo = (*lo).max(v);
                        *hi = (*hi).min(v + 1);
                    }
                    "<" => *hi = (*hi).min(v),
                    "<=" => *hi = (*hi).min(v + 1),
                    ">" => *lo = (*lo).max(v + 1),
                    ">=" => *lo = (*lo).max(v),
                    _ => continue 'indexes,
                }
            }
            // Leading equality predicates make their components constant.
            let mut pos = 0;
            for requested in order {
                while pos < fields.len()
                    && fields[pos] != requested
                    && bounds[pos].1 == bounds[pos].0 + 1
                {
                    pos += 1;
                }
                if fields.get(pos).copied() != Some(requested.as_str()) {
                    continue 'indexes;
                }
                pos += 1;
            }
            return Some(Self {
                column,
                source,
                bounds,
                desc,
            });
        }
        None
    }

    pub(crate) fn page(
        &self,
        mut skip: usize,
        limit: usize,
        check: impl Fn() -> Result<()>,
    ) -> Result<Vec<String>> {
        let mut result = Vec::with_capacity(limit);
        if self.bounds.iter().any(|(lo, hi)| lo >= hi) {
            return Ok(result);
        }
        let fences = self.source.rank.0.iter().collect::<Vec<_>>();
        let mut keys = Vec::new();
        'blocks: for j in 0..fences.len() {
            check()?;
            if result.len() == limit {
                break;
            }
            let i = if self.desc { fences.len() - 1 - j } else { j };
            let (low, block) = fences[i];
            let mut full = true;
            // Later components only have safe extrema within a common prefix.
            for (p, &(lo, hi)) in self.bounds.iter().enumerate() {
                if (lo, hi) == (MIN, END) {
                    continue;
                }
                let at = 1 + 16 * p;
                let Some(&(high, _)) = fences.get(i + 1) else {
                    full = false;
                    break;
                };
                if low.is_empty() || low.get(..at) != high.get(..at) {
                    full = false;
                    break;
                }
                let (a, b) = (component(low, p)?, component(high, p)?);
                if b < lo || a >= hi {
                    continue 'blocks;
                }
                full &= a >= lo && b < hi;
            }
            if full && skip >= block.len() {
                skip -= block.len();
                continue;
            }
            keys.clear();
            for entry in self.source.rows.rank_keys(low).take(block.len()) {
                let k = entry?;
                if !full {
                    let mut matches = true;
                    for (p, &(lo, hi)) in self.bounds.iter().enumerate() {
                        let n = component(&k, p)?;
                        if n < lo || n >= hi {
                            matches = false;
                            break;
                        }
                    }
                    if !matches {
                        continue;
                    }
                }
                keys.push(k);
            }
            if self.desc {
                keys.reverse()
            }
            let n = skip.min(keys.len());
            skip -= n;
            result.extend(keys.drain(n..).take(limit - result.len()));
        }
        Ok(result)
    }
}

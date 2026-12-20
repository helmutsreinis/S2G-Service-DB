//! Sparse order statistics over the existing lexical JSON primary directory.
//! Inclusive lower fences survive deletion of the boundary key. Within each
//! sign and digit width, lexical order is numeric (reversed for negatives).
use crate::{
    Result,
    budget::{Budget, Lease},
    fail,
    model::{Table, invalid},
    pages::Rows,
};
use imbl::OrdMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[path = "composite.rs"]
mod composite;
pub(crate) use composite::{Composite, Selection};

const HALF: usize = 256;
const MAX_BLOCKS: usize = 32768;
pub(crate) const START: usize = 4096;

pub(crate) fn bucket(key: &str) -> Result<usize> {
    // Ordered composite memberships are already in numeric tuple order.
    if key.starts_with('~') {
        return Ok(19);
    }
    let key = key.split_once('\0').map_or(key, |p| p.0);
    let neg = key.starts_with('-');
    let width = key.len() - usize::from(neg);
    if !(1..=19).contains(&width) {
        fail!("invalid integer key")
    }
    Ok(if neg { 19 - width } else { 18 + width })
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct Block {
    // Most fences cover just one or two widths.
    counts: Vec<(u8, u16)>,
    #[serde(skip)]
    charge: Option<Arc<Lease>>,
}
impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        self.counts == other.counts
    }
}
impl Block {
    fn adjust(&mut self, key: &str, add: bool) -> Result<()> {
        let b = bucket(key)? as u8;
        if let Some((_, n)) = self.counts.iter_mut().find(|(i, _)| *i == b) {
            if add {
                *n += 1;
            } else {
                *n = n
                    .checked_sub(1)
                    .ok_or_else(|| invalid("invalid rank count"))?;
                if *n == 0 {
                    self.counts.retain(|(_, n)| *n != 0);
                }
            }
        } else if add {
            self.counts.push((b, 1));
        } else {
            fail!("missing rank bucket")
        }
        Ok(())
    }
    fn len(&self) -> usize {
        self.counts.iter().map(|(_, n)| *n as usize).sum()
    }
    fn reserve(&mut self, budget: &Arc<Budget>) -> Result<()> {
        if self.charge.is_none() {
            self.charge = Some(budget.metadata(128 + 38 * size_of::<(u8, u16)>())?);
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Rank(OrdMap<String, Block>);

impl Table {
    pub(crate) fn build_rank(&mut self, budget: &Arc<Budget>) -> Result<()> {
        if self.rank.is_some()
            || self.rows.len() < START
            || self.rows.len() > HALF * MAX_BLOCKS
            || self.schema.collection
            || !matches!(
                self.schema.fields.get(&self.schema.pk).map(String::as_str),
                Some("int" | "bigint")
            )
        {
            return Ok(());
        }
        self.rank = Some(Rank::build(&self.rows, budget)?);
        Ok(())
    }
    pub(crate) fn update_rank(&mut self, k: &str, add: bool, budget: &Arc<Budget>) -> Result<()> {
        if let Some(rank) = &mut self.rank {
            if !rank.update(&self.rows, k, add, budget)? {
                self.rank = None;
            }
        } else if add && self.rows.len() == START {
            self.build_rank(budget)?;
        }
        Ok(())
    }
    pub(crate) fn build_secondary_ranks(&mut self, budget: &Arc<Budget>) -> Result<()> {
        for (c, i) in &self.idx {
            if !self.secondary_ranks.contains_key(c) && Rank::eligible(&self.schema, c, i) {
                self.secondary_ranks
                    .insert(c.clone(), Rank::build(i, budget)?);
            }
        }
        Ok(())
    }
}
impl Rank {
    pub(crate) fn eligible(schema: &crate::model::Schema, c: &str, rows: &Rows) -> bool {
        let integer = |col: &str| {
            matches!(
                schema.fields.get(col).map(String::as_str),
                Some("int" | "bigint")
            )
        };
        !schema.collection
            && integer(c)
            && integer(&schema.pk)
            && schema.required.contains(c)
            && (START..=HALF * MAX_BLOCKS).contains(&rows.len())
    }
    pub(crate) fn build(rows: &Rows, budget: &Arc<Budget>) -> Result<Self> {
        let mut rank = Rank::default();
        let mut low = String::new();
        let mut block = Block::default();
        for entry in rows.primary_keys() {
            let k = entry?;
            if block.len() == HALF {
                block.reserve(budget)?;
                rank.0.insert(low, block);
                low = k.clone();
                block = Block::default();
            }
            block.adjust(&k, true)?;
        }
        block.reserve(budget)?;
        rank.0.insert(low, block);
        Ok(rank)
    }
    pub(crate) fn update(
        &mut self,
        rows: &Rows,
        k: &str,
        add: bool,
        budget: &Arc<Budget>,
    ) -> Result<bool> {
        if rows.len() < START / 2 {
            return Ok(false);
        }
        let rank = self;
        let (low, block) = rank
            .0
            .get_prev_mut(k)
            .ok_or_else(|| invalid("missing rank fence"))?;
        block.adjust(k, add)?;
        let len = block.len();
        if len == 0 && !low.is_empty() {
            let low = low.clone();
            rank.0.remove(&low);
        } else if len > 2 * HALF {
            // Only a split needs a bounded read of the primary directory.
            let mut keys = rows.rank_keys(low);
            let mut right = Block::default();
            let mut split = None;
            for i in 0..len {
                let key = keys.next().ok_or_else(|| invalid("short rank block"))??;
                if i >= HALF {
                    block.adjust(&key, false)?;
                    right.adjust(&key, true)?;
                    split.get_or_insert(key);
                }
            }
            if rank.0.len() >= MAX_BLOCKS {
                return Ok(false);
            }
            right.reserve(budget)?;
            rank.0
                .insert(split.ok_or_else(|| invalid("rank split"))?, right);
        }
        Ok(true)
    }
}

impl Rank {
    pub(crate) fn attach(&mut self, rows: &Rows, budget: &Arc<Budget>) -> Result<()> {
        let mut total = 0;
        if self.0.len() > MAX_BLOCKS || !self.0.contains_key("") {
            fail!("invalid rank fences")
        }
        for (_, block) in self.0.iter_mut() {
            if block.len() > 2 * HALF || block.counts.iter().any(|(i, n)| *i >= 38 || *n == 0) {
                fail!("invalid rank block")
            }
            block.reserve(budget)?;
            total += block.len();
        }
        if total != rows.len() {
            fail!("invalid rank length")
        }
        Ok(())
    }
    pub(crate) fn verify(&self, rows: &Rows) -> Result<()> {
        let mut keys = rows.primary_keys();
        for (low, block) in &self.0 {
            let mut check = block.clone();
            for _ in 0..block.len() {
                let k = keys.next().ok_or_else(|| invalid("short rank index"))??;
                if self.0.get_prev(&k).is_none_or(|(start, _)| start != low) {
                    fail!("invalid rank fence")
                }
                check.adjust(&k, false)?;
            }
        }
        if keys.next().transpose()?.is_some() {
            fail!("short rank directory")
        }
        Ok(())
    }
    // Find the rank of the first value >= target. Only one lexical
    // fence can straddle the boundary, even for repeated index values.
    fn before(&self, rows: &Rows, target: i128, check: &impl Fn() -> Result<()>) -> Result<usize> {
        if target <= i64::MIN as i128 {
            return Ok(0);
        }
        if target > i64::MAX as i128 {
            return Ok(rows.len());
        }
        let mut edge = target.to_string();
        let width = bucket(&edge)?;
        // Negative widths run backwards. Skip all equal postings too.
        if target < 0 {
            edge.push('\x01');
        }
        let boundary = self
            .0
            .get_prev(&edge)
            .ok_or_else(|| invalid("missing rank fence"))?
            .0;
        let mut total = 0;
        for (low, block) in &self.0 {
            check()?;
            for &(b, n) in &block.counts {
                if (b as usize) < width {
                    total += n as usize;
                } else if b as usize == width {
                    if low == boundary {
                        for key in rows.rank_keys(low).take(block.len()) {
                            let key = key?;
                            if bucket(&key)? == width && ((key < edge) == (target >= 0)) {
                                total += 1
                            }
                        }
                    } else if (low < boundary) == (target >= 0) {
                        total += n as usize;
                    }
                }
            }
        }
        Ok(total)
    }
    pub(crate) fn page(
        &self,
        rows: &Rows,
        offset: usize,
        limit: usize,
        desc: bool,
        bounds: (i128, i128),
        check: impl Fn() -> Result<()>,
    ) -> Result<Vec<String>> {
        let lo = self.before(rows, bounds.0, &check)?;
        let hi = self.before(rows, bounds.1, &check)?;
        if offset >= hi.saturating_sub(lo) {
            return Ok(vec![]);
        }
        let limit = limit.min(hi - lo - offset);
        let offset = offset + if desc { rows.len() - hi } else { lo };
        let mut counts = [0usize; 38];
        for block in self.0.values() {
            check()?;
            for &(b, n) in &block.counts {
                counts[b as usize] += n as usize;
            }
        }
        let count = limit.min(rows.len() - offset);
        let start = if desc {
            rows.len() - offset - count
        } else {
            offset
        };
        let end = start + count;
        let mut page = vec![String::new(); count];
        let mut filled = 0;
        let mut base = 0;
        for (b, n) in counts.into_iter().enumerate() {
            let first = base;
            base += n;
            if n == 0 || base <= start || first >= end {
                continue;
            }
            let mut cursor = if b < 19 { base } else { first };
            for (low, block) in &self.0 {
                check()?;
                let Some(&(_, size)) = block.counts.iter().find(|(i, _)| *i as usize == b) else {
                    continue;
                };
                let size = size as usize;
                if b < 19 {
                    cursor -= size;
                }
                let pos = cursor;
                if b >= 19 {
                    cursor += size;
                }
                if pos >= end && b >= 19 || pos + size <= start && b < 19 {
                    break;
                }
                if pos >= end || pos + size <= start {
                    continue;
                }
                let mut seen = 0;
                for k in rows.rank_keys(low).take(block.len()) {
                    let k = k?;
                    if bucket(&k)? != b {
                        continue;
                    }
                    let rank = pos
                        + if b < 19 {
                            size.checked_sub(1 + seen)
                                .ok_or_else(|| invalid("rank overflow"))?
                        } else {
                            seen
                        };
                    if (start..end).contains(&rank) {
                        page[rank - start] = k;
                        filled += 1;
                    }
                    seen += 1;
                }
                if seen != size {
                    fail!("rank count mismatch")
                }
            }
        }
        if filled != count {
            fail!("incomplete rank page")
        }
        if desc {
            page.reverse()
        }
        Ok(page)
    }
}

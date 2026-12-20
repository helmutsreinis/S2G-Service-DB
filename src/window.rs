//! Bound an ordered pull to the next K rows. Ordinals disambiguate ties
//! within a pinned snapshot scanned in deterministic storage order.
use super::*;
use std::cmp::Ordering;

struct Rank(V, u64, bool);
impl Ord for Rank {
    fn cmp(&self, b: &Self) -> Ordering {
        let order = cmp(&self.0, &b.0);
        (if self.2 { order.reverse() } else { order }).then(self.1.cmp(&b.1))
    }
}
impl PartialOrd for Rank {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        Some(self.cmp(b))
    }
}
impl PartialEq for Rank {
    fn eq(&self, b: &Self) -> bool {
        self.cmp(b).is_eq()
    }
}
impl Eq for Rank {}

pub(super) struct Window {
    column: String,
    desc: bool,
    after: Option<Rank>,
    data: BTreeMap<Rank, (V, usize)>,
    bytes: usize,
    ordinal: u64,
    kind: Option<u8>,
}
impl Window {
    pub fn new(order: &[V], after: &str) -> Result<Self> {
        if order.len() != 1 {
            fail!("stream one sort key at a time")
        }
        let column = order[0][0]
            .as_str()
            .ok_or_else(|| invalid("order field"))?
            .into();
        let desc = order[0][1] == true;
        let after = if after.is_empty() {
            None
        } else {
            let (k, i): (V, u64) = serde_json::from_str(after)?;
            Some(Rank(k, i, desc))
        };
        Ok(Self {
            column,
            desc,
            after,
            data: BTreeMap::new(),
            bytes: 2,
            ordinal: 0,
            kind: None,
        })
    }
    pub fn push(&mut self, row: V, size: usize, limit: usize, budget: usize) -> Result<bool> {
        let k = row
            .get(&self.column)
            .ok_or_else(|| invalid("project the sort field"))?;
        if !k.is_null() {
            let ty = match k {
                V::Bool(_) => 1,
                V::String(_) => 2,
                V::Number(_) => 3,
                _ => fail!("expected scalar sort field"),
            };
            if self.kind.replace(ty).is_some_and(|prev| prev != ty) {
                fail!("mixed sort types")
            }
        }
        self.ordinal += 1;
        if serde_json::to_vec(&(k, self.ordinal))?.len() > 1024 {
            fail!("stream sort key too large")
        }
        let rank = Rank(k.clone(), self.ordinal, self.desc);
        if self.after.as_ref().is_some_and(|r| &rank <= r) {
            return Ok(false);
        }
        if size + 2 > budget {
            fail!("stream row exceeds budget")
        }
        self.bytes += size + 1;
        self.data.insert(rank, (row, size + 1));
        let mut more = false;
        while self.data.len() > limit || self.bytes > budget + 1 {
            let (_, (_, n)) = self
                .data
                .pop_last()
                .ok_or_else(|| invalid("stream window"))?;
            self.bytes -= n;
            more = true;
        }
        Ok(more)
    }
    pub fn finish(self) -> Result<(Vec<V>, usize, Option<String>)> {
        let last = self
            .data
            .last_key_value()
            .map(|(r, _)| serde_json::to_string(&(&r.0, r.1)))
            .transpose()?;
        let bytes = self.bytes - usize::from(!self.data.is_empty());
        Ok((
            self.data.into_values().map(|(v, _)| v).collect(),
            bytes,
            last,
        ))
    }
}

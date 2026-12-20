//! Advisory catalog statistics. All candidates still pass the original filters.
use crate::{Result, engine::Txn, fail, model::*, storage::digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Distribution {
    entries: usize,
    distinct: usize,
    frequent: BTreeMap<String, usize>,
    integers: Vec<i64>,
}
impl Distribution {
    pub fn fanout(&self) -> usize {
        self.entries.div_ceil(self.distinct.max(1)).max(1)
    }
    pub fn equality(&self, value: &V) -> usize {
        if let Some(n) = self.frequent.get(&digest(value.to_string().as_bytes())) {
            return *n;
        }
        let others = self.distinct.saturating_sub(self.frequent.len());
        self.entries
            .saturating_sub(self.frequent.values().sum())
            .div_ceil(others.max(1))
            .max(1)
    }
    pub fn range(&self, (lo, hi): (i128, i128)) -> Option<usize> {
        if self.integers.is_empty() {
            return None;
        }
        let less = self.integers.partition_point(|x| i128::from(*x) < lo);
        let through = self.integers.partition_point(|x| i128::from(*x) <= hi);
        Some(
            self.entries
                .saturating_mul(through.saturating_sub(less))
                .div_ceil(self.integers.len()),
        )
    }
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Statistics {
    rows: usize,
    seq: u64,
    indexes: BTreeMap<String, Distribution>,
}
impl Table {
    pub(crate) fn stats(&self) -> Option<&Statistics> {
        self.statistics
            .as_deref()
            .filter(|s| self.stats_writes <= s.rows / 10)
    }
    pub(crate) fn distribution(&self, c: &str) -> Option<&Distribution> {
        self.stats()?.indexes.get(c)
    }
    pub(crate) fn stats_report(&self) -> V {
        let Some(s) = self.statistics.as_ref() else {
            return V::Null;
        };
        let indices=s.indexes.iter().map(|(c,d)|json!({"columns":c,"entries":d.entries,"distinct":d.distinct,"frequent":d.frequent.len(),"samples":d.integers.len()})).collect::<Vec<_>>();
        json!({"rows":s.rows,"sequence":s.seq,"writes":self.stats_writes,"stale":self.stats().is_none(),"indexes":indices})
    }
}
impl Txn {
    pub(crate) fn analyze(&mut self, q: &V) -> Result<V> {
        let t = self.target(q)?;
        let tab = self.s.get(&t)?;
        if tab.idx.len() > 64 {
            fail!("analyze supports at most 64 secondary indexes")
        }
        let mut stats = Statistics {
            rows: tab.rows.len(),
            seq: self.s.seq + 1,
            indexes: BTreeMap::new(),
        };
        for (c, index) in &tab.idx {
            let numeric = tab
                .schema
                .fields
                .get(c)
                .is_some_and(|ty| matches!(ty.as_str(), "int" | "bigint"));
            let step = index.len().div_ceil(128).max(1);
            let mut d = Distribution::default();
            let mut top = Vec::<(usize, String)>::new();
            let mut previous = String::new();
            let mut count = 0;
            let mut finish = |k: &str, n: usize| {
                if n > 1 && (top.len() < 16 || n > top[0].0) {
                    top.push((n, digest(k.as_bytes())));
                    top.sort_unstable();
                    if top.len() > 16 {
                        top.remove(0);
                    }
                }
            };
            for entry in index.index_values() {
                self.check_cancel()?;
                let key = entry?;
                if previous != key {
                    finish(&previous, count);
                    d.distinct += 1;
                    previous = key;
                    count = 0;
                }
                if numeric
                    && d.entries.is_multiple_of(step)
                    && let Ok(v) = previous.parse::<i64>()
                {
                    d.integers.push(v)
                }
                d.entries += 1;
                count += 1;
            }
            finish(&previous, count);
            d.frequent = top.into_iter().map(|(n, k)| (k, n)).collect();
            d.integers.sort_unstable();
            stats.indexes.insert(c.clone(), d);
        }
        self.put(Change::Statistics(t.clone(), Arc::new(stats)))?;
        self.put(Change::Audit(json!({"action":"analyze","table":t})))?;
        Ok(self.s.get(&t)?.stats_report())
    }
}

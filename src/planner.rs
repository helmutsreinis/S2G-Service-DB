//! Candidate costs are estimates only. The executor always rechecks predicates.
use super::*;

#[derive(Default)]
pub(super) struct Bindings {
    pub equal: BTreeMap<String, V>,
    pub lists: BTreeMap<String, usize>,
    pub bounds: BTreeMap<String, (i128, i128)>,
}
impl Bindings {
    pub fn bound(&mut self, c: String, op: &str, n: i64) {
        let n = i128::from(n);
        let b = self
            .bounds
            .entry(c)
            .or_insert((i64::MIN.into(), i64::MAX.into()));
        match op {
            "<" => b.1 = b.1.min(n - 1),
            "<=" => b.1 = b.1.min(n),
            ">" => b.0 = b.0.max(n + 1),
            ">=" => b.0 = b.0.max(n),
            _ => {}
        }
    }

    // One membership dimension, all remaining dimensions equality bound.
    // Avoid constructing a Cartesian product or multiplying a long prefix
    // into an unbounded allocation.
    fn keys(&self, columns: &str, filters: &[V]) -> Option<(Vec<V>, bool)> {
        let mut tuple = Vec::new();
        let mut varying = None;
        for c in columns.split(',') {
            if let Some(value) = self.equal.get(c) {
                tuple.push(value);
            } else if varying.is_none() {
                let list = filters[*self.lists.get(c)?][2].as_array()?;
                if list.len() > 4096 {
                    return None;
                }
                if list.is_empty() {
                    return Some((vec![], true));
                }
                varying = Some((tuple.len(), list));
                tuple.push(&list[0]);
            } else {
                return None;
            }
        }
        let mut keys = Vec::new();
        let mut budget = crate::commit::JsonBudget(4 << 20);
        for i in 0..varying.map_or(1, |(_, v)| v.len()) {
            if let Some((at, list)) = varying {
                tuple[at] = &list[i];
            }
            serde_json::to_writer(&mut budget, &tuple).ok()?;
            keys.push(if tuple.len() == 1 {
                tuple[0].clone()
            } else {
                json!(tuple)
            });
        }
        Some((keys, varying.is_some()))
    }
}

// PC12 sorts JSON bytes, not signed integers. Within one sign and decimal
// width magnitude order is lexical. Merge overlapping windows from other
// widths to visit any physical key at most once. False positives from a
// shorter/longer prefix are discarded by the original WHERE conditions.
fn windows((lo, hi): (i128, i128)) -> Vec<(String, String)> {
    let mut spans = Vec::new();
    if lo > hi {
        return spans;
    }
    for (a, b, sign) in [(lo.max(0), hi, ""), ((-hi).max(1), -lo, "-")] {
        let mut first = 0;
        let mut last = 9;
        while first <= b {
            let start = first.max(a);
            let stop = last.min(b);
            if start <= stop {
                spans.push((format!("{sign}{start}"), format!("{sign}{stop}\x01")));
            }
            first = last + 1;
            last = first * 10 - 1;
        }
    }
    spans.sort_unstable();
    let mut merged: Vec<(String, String)> = Vec::new();
    for (l, h) in spans {
        if let Some((_, end)) = merged.last_mut()
            && l <= *end
        {
            if h > *end {
                *end = h;
            }
        } else {
            merged.push((l, h));
        }
    }
    merged
}

#[derive(Clone)]
enum Path {
    Scan,
    Keys(Vec<V>, bool),
    Range(Vec<(String, String)>),
}
#[derive(Clone)]
pub(super) struct Plan {
    columns: String,
    path: Path,
    covering: bool,
    pub(super) rows: usize,
    pub(super) cost: usize,
}
// One value-free physical access path per prepared statement. Do not retain
// row pages, parameter values, user records or a transaction snapshot.
#[derive(Default)]
pub(crate) struct PlanCache {
    pub hits: u64,
    pub misses: u64,
    entry: Option<Cached>,
}
struct Cached {
    analyzed: bool,
    epoch: u64,
    revision: u64,
    users: std::sync::Weak<BTreeMap<String, User>>,
    primary: String,
    indexes: usize,
    bindings: (usize, usize, usize),
    bucket: u32,
    scoped: bool,
    columns: String,
    method: Method,
    covering: bool,
}
enum Method {
    Scan,
    Keys(bool),
    Range,
}
impl Cached {
    fn bind(
        &self,
        tx: &Txn,
        tab: &Table,
        b: &Bindings,
        filters: &[V],
        needed: Option<&[String]>,
        scoped: bool,
    ) -> Option<Plan> {
        if self.analyzed
            || tab.stats().is_some()
            || self.epoch != tx.s.schema_epoch()
            || self.revision != tx.base.revision()
            || !self.users.ptr_eq(&Arc::downgrade(&tx.base.users))
            || self.primary != tab.schema.pk
            || self.indexes != tab.idx.len()
            || self.bindings != (b.equal.len(), b.lists.len(), b.bounds.len())
            || self.bucket != tab.rows.len().leading_zeros()
            || self.scoped != scoped
        {
            return None;
        }
        let c = &self.columns;
        if !matches!(self.method, Method::Scan) && c != &self.primary && !tab.idx.contains_key(c) {
            return None;
        }
        let path = match self.method {
            Method::Scan => Path::Scan,
            Method::Range => Path::Range(windows(*b.bounds.get(c)?)),
            Method::Keys(list) => {
                let (keys, is_list) = b.keys(c, filters)?;
                if list != is_list
                    || self.covering
                        && !needed.is_some_and(|fields| {
                            fields.iter().all(|f| f == &self.primary || includes(c, f))
                        })
                {
                    return None;
                }
                Path::Keys(keys, list)
            }
        };
        // Estimates are only displayed by EXPLAIN, which always costs anew.
        Some(Plan {
            columns: c.clone(),
            path,
            covering: self.covering,
            rows: 0,
            cost: 0,
        })
    }
}
impl Plan {
    pub fn hash_join(&self, inner: &Table, column: &str) -> bool {
        inner.schema.pk != column
            && !inner.idx.contains_key(column)
            && (8..=8192).contains(&inner.rows.len())
            && self.rows >= 8
    }
    pub fn scan(&self) -> bool {
        matches!(self.path, Path::Scan)
    }
    // Include the outer access path and charge each inner probe for
    // navigation plus expected matches. Keep the written order on a tie.
    pub fn join_cost(&self, inner: &Table, column: &str) -> usize {
        if self.hash_join(inner, column) {
            return self
                .cost
                .saturating_add(inner.rows.len() * 3)
                .saturating_add(self.rows.saturating_mul(2));
        }
        let probe = if inner.schema.pk == column {
            2
        } else if inner.idx.contains_key(column) {
            2usize.saturating_add(
                inner
                    .distribution(column)
                    .map_or(1, |d| d.fanout())
                    .saturating_mul(2),
            )
        } else {
            inner.rows.len().saturating_add(1)
        };
        self.cost.saturating_add(self.rows.saturating_mul(probe))
    }
    pub fn cached(
        cache: Option<&mut PlanCache>,
        tx: &Txn,
        tab: &Table,
        b: &Bindings,
        filters: &[V],
        needed: Option<&[String]>,
        scoped: bool,
    ) -> Self {
        let Some(cache) = cache else {
            return Self::choose(tab, b, filters, needed, scoped);
        };
        if let Some(plan) = cache
            .entry
            .as_ref()
            .and_then(|e| e.bind(tx, tab, b, filters, needed, scoped))
        {
            cache.hits += 1;
            return plan;
        }
        let plan = Self::choose(tab, b, filters, needed, scoped);
        cache.misses += 1;
        cache.entry = Some(Cached {
            analyzed: tab.stats().is_some(),
            epoch: tx.s.schema_epoch(),
            revision: tx.base.revision(),
            users: Arc::downgrade(&tx.base.users),
            primary: tab.schema.pk.clone(),
            indexes: tab.idx.len(),
            bindings: (b.equal.len(), b.lists.len(), b.bounds.len()),
            bucket: tab.rows.len().leading_zeros(),
            scoped,
            columns: plan.columns.clone(),
            covering: plan.covering,
            method: match plan.path {
                Path::Scan => Method::Scan,
                Path::Keys(_, list) => Method::Keys(list),
                Path::Range(_) => Method::Range,
            },
        });
        plan
    }
    pub fn choose(
        tab: &Table,
        bindings: &Bindings,
        filters: &[V],
        needed: Option<&[String]>,
        scoped: bool,
    ) -> Self {
        let n = if scoped { 1024 } else { tab.rows.len() };
        let mut best = Self {
            columns: "scan".into(),
            path: Path::Scan,
            covering: false,
            rows: n,
            cost: n + 16,
        };
        let pk = &tab.schema.pk;
        let mut samples = 2usize;
        for (columns, index) in
            std::iter::once((pk, &tab.rows)).chain(tab.idx.iter().filter(|(c, _)| *c != pk))
        {
            let primary = columns == pk;
            let (path, rows, probes, covering) =
                if let Some((keys, list)) = bindings.keys(columns, filters) {
                    let covering = !primary
                        && !list
                        && needed.is_some_and(|fields| {
                            fields
                                .iter()
                                .all(|f| f == pk || columns.split(',').any(|k| k == f))
                        });
                    let rows = if primary || scoped || tab.schema.unique.contains(columns) {
                        keys.len()
                    } else {
                        keys.iter()
                            .map(|v| {
                                if let Some(stats) = tab.distribution(columns) {
                                    return stats.equality(v);
                                }
                                let mut none = 0;
                                let refine = !list
                                    && !covering
                                    && (!bindings.lists.is_empty() || !bindings.bounds.is_empty());
                                index.estimate_window(
                                    &format!("{v}\0"),
                                    &format!("{v}\x01"),
                                    if refine { &mut samples } else { &mut none },
                                )
                            })
                            .sum::<usize>()
                            .min(n)
                    };
                    let count = keys.len();
                    (Path::Keys(keys, list), rows, count, covering)
                } else if let Some(bounds) = bindings.bounds.get(columns) {
                    let spans = windows(*bounds);
                    let rows = if scoped {
                        n / 4
                    } else if let Some(estimate) =
                        tab.distribution(columns).and_then(|d| d.range(*bounds))
                    {
                        estimate.min(n)
                    } else {
                        spans
                            .iter()
                            .map(|(l, h)| index.estimate_window(l, h, &mut samples))
                            .sum::<usize>()
                            .min(n)
                    };
                    let count = spans.len();
                    (Path::Range(spans), rows, count, false)
                } else {
                    continue;
                };
            // Each seek pays for navigation. A non-covering secondary path
            // also fetches base rows by primary key. Prefer a more specific
            // key on ties. Give primary equality first choice.
            let cost = if primary && matches!(path, Path::Keys(_, false)) {
                0
            } else {
                probes * 2
                    + if covering {
                        rows.div_ceil(4)
                    } else if primary {
                        rows
                    } else {
                        rows * 2
                    }
            };
            if cost < best.cost
                || (cost == best.cost
                    && columns.matches(',').count() > best.columns.matches(',').count())
            {
                best = Self {
                    columns: columns.clone(),
                    path,
                    covering,
                    rows,
                    cost,
                };
            }
            if best.cost == 0 {
                break;
            }
        }
        best
    }
    pub fn describe(&self, details: bool) -> V {
        let mut plan = json!({"access":self.columns,"covering":self.covering});
        match &self.path {
            Path::Scan => plan["method"] = json!("scan"),
            Path::Keys(v, list) => {
                plan["method"] = json!(if *list { "membership" } else { "equality" });
                if *list {
                    plan["probes"] = json!(v.len());
                }
            }
            Path::Range(v) => {
                plan["method"] = json!("range");
                plan["spans"] = json!(v.len());
            }
        }
        if details {
            plan["estimated_rows"] = json!(self.rows);
            plan["estimated_cost"] = json!(self.cost);
        }
        plan
    }
    pub fn open<'a>(self, tab: &'a Table, b: &Bindings) -> Result<Records<'a>> {
        let c = self.columns;
        match self.path {
            Path::Scan => Ok(Box::new(tab.rows.values())),
            Path::Keys(keys, _) if self.covering => covered(tab, &c, &keys[0], &b.equal),
            Path::Keys(keys, _) => Ok(Box::new(keys.into_iter().flat_map(move |v| {
                probe(tab, &c, &v).unwrap_or_else(|e| Box::new(std::iter::once(Err(e))))
            }))),
            Path::Range(spans) if c == tab.schema.pk => Ok(Box::new(
                spans
                    .into_iter()
                    .flat_map(move |(l, h)| tab.rows.row_window(l, h)),
            )),
            Path::Range(spans) => {
                let idx = tab
                    .idx
                    .get(&c)
                    .ok_or_else(|| invalid("missing range index"))?;
                Ok(Box::new(
                    spans
                        .into_iter()
                        .flat_map(move |(l, h)| idx.member_window(l, h))
                        .map(|k| {
                            tab.rows
                                .get(&k?)?
                                .ok_or_else(|| invalid("missing index row"))
                        }),
                ))
            }
        }
    }
}

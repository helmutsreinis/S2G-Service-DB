//! Left-deep plans over connected, typed equality edges. Keep logical
//! relation slots stable when changing the physical order.
use super::*;
use crate::security::Access;
use std::cell::Cell;
#[path = "partition.rs"]
mod partition;

pub(super) type Pairs<'a> =
    Box<dyn Iterator<Item = Result<(Arc<Record>, Option<Arc<Record>>)>> + 'a>;
type Tuples<'a> = Box<dyn Iterator<Item = Result<Vec<V>>> + 'a>;
struct Relation<'a> {
    alias: String,
    table: &'a Table,
    access: Access<'a>,
}
impl Relation<'_> {
    fn restricted(&self) -> bool {
        self.access.scope.is_some() || self.access.full().is_err()
    }
    fn indexed(&self, c: &str) -> bool {
        self.table.schema.pk == c || self.table.idx.contains_key(c)
    }
    fn get(&self, pk: &V) -> Result<Arc<Record>> {
        self.table
            .rows
            .get(&key(pk)?)?
            .ok_or_else(|| invalid("missing joined record"))
    }
}
#[derive(Clone)]
struct Step {
    from: usize,
    source: String,
    to: usize,
    target: String,
    left: bool,
}
impl Step {
    fn reverse(&self) -> Self {
        Self {
            from: self.to,
            to: self.from,
            source: self.target.clone(),
            target: self.source.clone(),
            left: false,
        }
    }
}
pub(super) struct Graph<'a> {
    tx: &'a Txn,
    rel: Vec<Relation<'a>>,
    steps: Vec<Step>,
    root: usize,
    seed: Option<(planner::Plan, planner::Bindings)>,
    cost: usize,
    work: Cell<usize>,
    partitions: Cell<usize>,
    restricted: bool,
}
fn pk(tab: &Table, row: &Record) -> Result<V> {
    tuple(&tab.schema.pk, |k| row.get(k)).ok_or_else(|| invalid("missing primary key"))
}
impl<'a> Graph<'a> {
    pub fn bind(
        tx: &'a Txn,
        q: &V,
        base: &'a Table,
        alias: &str,
        access: Access<'a>,
    ) -> Result<Option<Self>> {
        let j = &q["join"];
        if j.is_null() {
            return Ok(None);
        }
        let many = j.is_array();
        let joins = j
            .as_array()
            .map_or_else(|| std::slice::from_ref(j), Vec::as_slice);
        if !(1..=7).contains(&joins.len()) {
            fail!("expected one to seven joins")
        }
        let mut g = Self {
            tx,
            rel: vec![Relation {
                alias: alias.into(),
                table: base,
                access,
            }],
            steps: vec![],
            root: 0,
            seed: None,
            cost: 0,
            work: Cell::new(0),
            partitions: Cell::new(0),
            restricted: access.scope.is_some() || access.full().is_err(),
        };
        for link in joins {
            let t = tx.target(link)?;
            let permission = tx.access(&t, READ)?;
            let tab = tx.s.get(&t)?;
            if !many && tab.rows.len() <= 8192 {
                return Ok(None);
            }
            let alias = link["alias"]
                .as_str()
                .unwrap_or(t.rsplit('.').next().unwrap_or(""));
            if g.rel.iter().any(|r| r.alias == alias) {
                if !many {
                    return Ok(None);
                }
                fail!("duplicate join alias")
            }
            let to = g.rel.len();
            let relation = Relation {
                alias: alias.into(),
                table: tab,
                access: permission,
            };
            g.restricted |= relation.restricted();
            g.rel.push(relation);
            let mut a = g.column(text(link, "a")?)?;
            let mut b = g.column(text(link, "b")?)?;
            if a.0 == to {
                std::mem::swap(&mut a, &mut b);
            }
            let left = link["left"] == true;
            let ty = domain(g.rel[a.0].table.schema.fields.get(&a.1));
            if a.0 == to || b.0 != to || ty.is_none() || ty != domain(tab.schema.fields.get(&b.1)) {
                if !many {
                    return Ok(None);
                }
                fail!("join must connect the new alias to a compatible earlier column")
            }
            if !many
                && (g.rel[to].indexed(&b.1)
                    || !left && (g.rel[0].indexed(&a.1) || base.rows.len() <= 8192)
                    || base.rows.len() < 8)
            {
                return Ok(None);
            }
            g.steps.push(Step {
                from: a.0,
                source: a.1,
                to,
                target: b.1,
                left,
            });
        }
        g.choose(q)?;
        Ok(Some(g))
    }
    fn column(&self, f: &str) -> Result<(usize, String)> {
        let f = f.to_lowercase();
        let (i, c) = if let Some((a, c)) = f.split_once('.')
            && let Some(i) = self.rel.iter().position(|r| r.alias == a)
        {
            (i, c)
        } else {
            (0, f.as_str())
        };
        let r = &self.rel[i];
        r.access.read(c)?;
        if !r
            .table
            .schema
            .fields
            .contains_key(c.split('.').next().unwrap_or(""))
        {
            fail!("unknown joined column")
        }
        Ok((i, c.into()))
    }
    pub fn resolve(&self, f: &str) -> Result<(bool, String)> {
        let (i, c) = self.column(f)?;
        if i == 0 {
            Ok((false, c))
        } else {
            Ok((true, format!("{i}:{c}")))
        }
    }
    pub fn ty(&self, field: &str) -> Option<&String> {
        let (i, col) = field.split_once(':')?;
        self.rel
            .get(i.parse::<usize>().ok()?)?
            .table
            .schema
            .fields
            .get(col)
    }
    fn method(&self, s: &Step) -> &'static str {
        let r = &self.rel[s.to];
        if r.indexed(&s.target) {
            "indexed"
        } else if self.restricted || r.table.rows.len() > 8192 {
            "partitioned_hash"
        } else {
            "hash"
        }
    }
    fn price(&self, s: &Step, n: usize) -> (usize, usize) {
        let t = self.rel[s.to].table;
        let size = if self.restricted { 1024 } else { t.rows.len() };
        let fan = if s.target == t.schema.pk || t.schema.unique.contains(&s.target) {
            1
        } else if self.restricted {
            2
        } else {
            t.distribution(&s.target).map_or(2, |d| d.fanout())
        };
        let out = n.saturating_mul(fan);
        let cost = match self.method(s) {
            "indexed" => n.saturating_add(out),
            "hash" => size.saturating_mul(3).saturating_add(n).saturating_add(out),
            _ => size.saturating_add(n).saturating_mul(6).saturating_add(out),
        };
        (cost, out)
    }
    fn choose(&mut self, q: &V) -> Result<()> {
        // Outer joins are barriers. Restricted access avoids data-derived reordering.
        let fixed = self.restricted || self.steps.iter().any(|s| s.left);
        let mut best = None;
        for start in 0..if fixed { 1 } else { self.rel.len() } {
            let root = &self.rel[start];
            let mut bindings = planner::Bindings::default();
            if q.get("logic").is_none() {
                for f in q["where"].as_array().into_iter().flatten() {
                    let (i, c) = self.column(f[0].as_str().ok_or_else(|| invalid("filter"))?)?;
                    if i != start {
                        continue;
                    }
                    let ty = root.table.schema.fields.get(&c);
                    let op = f[1].as_str().unwrap_or("");
                    if op == "=" && exact(ty, &f[2]) {
                        bindings.equal.insert(c, f[2].clone());
                    } else if matches!(op, ">" | ">=" | "<" | "<=")
                        && domain(ty) == Some(Domain::Integer)
                        && let Some(n) = f[2].as_i64()
                    {
                        bindings.bound(c, op, n);
                    }
                }
            }
            let seed = planner::Plan::choose(root.table, &bindings, &[], None, self.restricted);
            let mut n = seed.rows;
            let mut cost = seed.cost;
            let mut used = vec![false; self.rel.len()];
            used[start] = true;
            let mut plan = vec![];
            while plan.len() < self.steps.len() {
                let next = if fixed {
                    self.steps[plan.len()].clone()
                } else {
                    self.steps
                        .iter()
                        .filter(|s| used[s.from] != used[s.to])
                        .map(|s| if used[s.from] { s.clone() } else { s.reverse() })
                        .min_by_key(|s| self.price(s, n))
                        .ok_or_else(|| invalid("disconnected join"))?
                };
                let (add, out) = self.price(&next, n);
                cost = cost.saturating_add(add);
                n = out;
                used[next.to] = true;
                plan.push(next);
            }
            if best.is_none() || cost < self.cost {
                self.root = start;
                self.seed = Some((seed, bindings));
                self.cost = cost;
                best = Some(plan);
            }
        }
        self.steps = best.ok_or_else(|| invalid("join plan"))?;
        Ok(())
    }
    pub fn describe(&self, v: &mut V, admin: bool) {
        v["join"] = json!(true);
        v["join_outer"] = json!(self.rel[self.root].alias);
        if let Some((plan, _)) = &self.seed {
            let info = plan.describe(admin);
            for k in ["method", "access", "estimated_rows", "spans"] {
                if let Some(value) = info.get(k) {
                    v[k] = value.clone();
                }
            }
            if admin {
                v["statistics_available"] = json!(self.rel[self.root].table.stats().is_some());
            }
        }
        v["join_steps"]=V::Array(self.steps.iter().map(|s|json!({"from":self.rel[s.from].alias,"to":self.rel[s.to].alias,"method":self.method(s),"left":s.left,"column":s.target})).collect());
        if let Some(s) = self.steps.first() {
            v["join_method"] = json!(self.method(s));
            v["join_access"] = json!(s.target);
        }
        if admin {
            v["estimated_cost"] = json!(self.cost);
            v["join_cost"] = json!(self.cost);
        }
    }
    pub fn actual(&self, v: &mut V) {
        v["join_candidates"] = json!(self.work.get());
        v["hash_partitions"] = json!(self.partitions.get());
    }
    fn charge(&self) -> Result<()> {
        self.tx.check_cancel()?;
        if self.work.get() >= 1_000_000 {
            fail!("join budget")
        }
        self.work.set(self.work.get() + 1);
        Ok(())
    }
    fn value(&self, s: &Step, ids: &[V]) -> Result<V> {
        if ids[s.from].is_null() {
            return Ok(V::Null);
        }
        let r = self.rel[s.from].get(&ids[s.from])?;
        self.tx.field(&r, &s.source)
    }

    fn extend<'b>(
        &'b self,
        prior: Tuples<'b>,
        s: &'b Step,
        hash: Option<Arc<HashJoin>>,
    ) -> Tuples<'b> {
        let target = &self.rel[s.to];
        let tab = target.table;
        Box::new(prior.flat_map(move |input| {
            let open = || -> Result<Tuples<'b>> {
                let ids = input?;
                let value = self.value(s, &ids)?;
                let mut hits: Records<'b> = if value.is_null() {
                    Box::new(std::iter::empty())
                } else if !exact(tab.schema.fields.get(&s.target), &value) {
                    Box::new(tab.rows.values())
                } else if let Some(keys) = hash.clone() {
                    let k = value.to_string();
                    let count = keys.get(&k).map_or(0, Vec::len);
                    Box::new((0..count).map(move |i| {
                        tab.rows
                            .get(&keys[&k][i])?
                            .ok_or_else(|| invalid("missing joined record"))
                    }))
                } else {
                    probe(tab, &s.target, &value)?
                };
                let mut matched = false;
                Ok(Box::new(std::iter::from_fn(move || {
                    for row in hits.by_ref() {
                        let check = || -> Result<Option<V>> {
                            self.charge()?;
                            let row = row?;
                            if !target.access.visible(&row)
                                || !test(&value, "=", &self.tx.field(&row, &s.target)?)?
                            {
                                return Ok(None);
                            }
                            Ok(Some(pk(tab, &row)?))
                        };
                        match check() {
                            Err(e) => return Some(Err(e)),
                            Ok(None) => continue,
                            Ok(Some(id)) => {
                                matched = true;
                                let mut next = ids.clone();
                                next[s.to] = id;
                                return Some(Ok(next));
                            }
                        }
                    }
                    if s.left && !matched {
                        matched = true;
                        Some(Ok(ids.clone()))
                    } else {
                        None
                    }
                })))
            };
            open().unwrap_or_else(|e| Box::new(std::iter::once(Err(e))))
        }))
    }
    pub fn rows<'b>(&'b self, needed: &[String]) -> Result<Pairs<'b>> {
        let r = &self.rel[self.root];
        let (plan, bindings) = self
            .seed
            .as_ref()
            .ok_or_else(|| invalid("missing root plan"))?;
        let base = plan.clone().open(r.table, bindings)?;
        let mut tuples: Tuples<'b> = Box::new(base.filter_map(move |row| {
            let start = || -> Result<Option<Vec<V>>> {
                self.tx.check_cancel()?;
                let row = row?;
                if !r.access.visible(&row) {
                    return Ok(None);
                }
                let mut ids = vec![V::Null; self.rel.len()];
                ids[self.root] = pk(r.table, &row)?;
                Ok(Some(ids))
            };
            start().transpose()
        }));
        for s in &self.steps {
            let tab = self.rel[s.to].table;
            tuples = if self.method(s) == "indexed" {
                self.extend(tuples, s, None)
            } else if self.method(s) == "hash"
                && !self.restricted
                && let Some(map) = hash_join(self.tx, tab, &s.target)?
            {
                self.extend(tuples, s, Some(Arc::new(map)))
            } else {
                self.partition(tuples, s)?
            };
        }
        let mut fields = vec![std::collections::BTreeSet::new(); self.rel.len()];
        for f in needed {
            if let Some((i, col)) = f.split_once(':') {
                let set = fields
                    .get_mut(i.parse::<usize>().map_err(|_| invalid("field"))?)
                    .ok_or_else(|| invalid("field"))?;
                set.insert(col.split('.').next().unwrap_or("").to_owned());
            }
        }
        Ok(Box::new(tuples.map(move |ids| {
            let ids = ids?;
            let base = self.rel[0].get(&ids[0])?;
            let mut other = Row::new();
            for (i, cols) in fields.iter().enumerate().skip(1) {
                if ids[i].is_null() || cols.is_empty() {
                    continue;
                }
                let row = self.rel[i].get(&ids[i])?;
                for c in cols {
                    if let Some(v) = row.get(c) {
                        other.insert(format!("{i}:{c}"), v.clone());
                    }
                }
            }
            Ok((base, Some(Arc::new(Record::from(other)))))
        })))
    }
}

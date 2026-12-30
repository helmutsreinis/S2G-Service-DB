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
    filters: Vec<(String, String, V)>,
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
    residual: Vec<(String, String, String)>,
}
impl Step {
    fn exact(&self, tab: &Table, value: &V) -> bool {
        self.target
            .split(',')
            .zip(
                value
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(value)),
            )
            .all(|(c, v)| exact(tab.schema.fields.get(c), v))
    }
    fn reverse(&self) -> Self {
        Self {
            from: self.to,
            to: self.from,
            source: self.target.clone(),
            target: self.source.clone(),
            left: false,
            residual: self
                .residual
                .iter()
                .map(|(a, op, b)| (b.clone(), flip(op).into(), a.clone()))
                .collect(),
        }
    }
}
fn flip(op: &str) -> &str {
    match op {
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        other => other,
    }
}

// A leaf under OR cannot restrict an input independently.
fn mandatory(q: &V, n: usize) -> Result<Vec<usize>> {
    let program = logic_program(q, n)?;
    if program.is_empty() {
        return Ok((0..n).collect());
    }
    let mut stack = vec![true];
    let mut i = n;
    let mut out = vec![];
    for op in program.into_iter().rev() {
        let required = stack.pop().ok_or_else(|| invalid("logic"))?;
        if op == 0 {
            i -= 1;
            if required {
                out.push(i)
            }
        } else {
            stack.extend([required && op == 2; 2]);
        }
    }
    Ok(out)
}

pub(super) struct Graph<'a> {
    tx: &'a Txn,
    rel: Vec<Relation<'a>>,
    steps: Vec<Step>,
    root: usize,
    seed: Option<(planner::Plan, planner::Bindings)>,
    cost: usize,
    work: Cell<usize>,
    removed: Cell<usize>,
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
        views: &'a crate::views::Sources,
    ) -> Result<Option<Self>> {
        let j = &q["join"];
        if j.is_null() {
            return Ok(None);
        }
        let many = j.is_array() || j.get("terms").is_some();
        let predicates = q["where"].as_array().map(Vec::as_slice).unwrap_or_default();
        let required = mandatory(q, predicates.len())?;
        let filtered = !required.is_empty() && !base.schema.collection;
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
                filters: vec![],
            }],
            steps: vec![],
            root: 0,
            seed: None,
            cost: 0,
            work: Cell::new(0),
            removed: Cell::new(0),
            partitions: Cell::new(0),
            restricted: access.scope.is_some() || access.full().is_err(),
        };
        for link in joins {
            let t = tx.target(link)?;
            let (tab, permission) = tx.source(views, &t)?;
            if !many && (!filtered || tab.schema.collection) && tab.rows.len() <= 8192 {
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
                filters: vec![],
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
                && (!filtered || tab.schema.collection)
                && (g.rel[to].indexed(&b.1)
                    || !left && (g.rel[0].indexed(&a.1) || base.rows.len() <= 8192)
                    || base.rows.len() < 8)
            {
                return Ok(None);
            }
            let mut residual = vec![];
            if let Some(raw) = link.get("terms") {
                let terms = raw
                    .as_array()
                    .filter(|v| (1..=31).contains(&v.len()))
                    .ok_or_else(|| invalid("join terms"))?;
                for term in terms {
                    if term.as_array().map(Vec::len) != Some(3) {
                        fail!("join term")
                    }
                    let col =
                        |i: usize| g.column(term[i].as_str().ok_or_else(|| invalid("join field"))?);
                    let (mut x, mut y) = (col(0)?, col(2)?);
                    let mut op = term[1].as_str().unwrap_or("");
                    if x.0 == to {
                        std::mem::swap(&mut x, &mut y);
                        op = flip(op)
                    }
                    let d = domain(g.rel[x.0].table.schema.fields.get(&x.1));
                    if x.0 != a.0
                        || y.0 != to
                        || d.is_none()
                        || d != domain(tab.schema.fields.get(&y.1))
                    {
                        fail!("incompatible join term")
                    }
                    match op {
                        "=" => {
                            a.1.push(',');
                            a.1.push_str(&x.1);
                            b.1.push(',');
                            b.1.push_str(&y.1);
                        }
                        "<" | ">" | "<=" | ">=" | "!=" | "<>" => {
                            residual.push((x.1, op.into(), y.1))
                        }
                        _ => fail!("join operator"),
                    }
                }
            }
            g.steps.push(Step {
                residual,
                from: a.0,
                source: a.1,
                to,
                target: b.1,
                left,
            });
        }
        for pos in required {
            let f = &predicates[pos];
            let (i, c) = g.column(f[0].as_str().ok_or_else(|| invalid("filter"))?)?;
            let op = f[1].as_str().unwrap_or("");
            if !matches!(
                op,
                "=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is" | "in"
            ) {
                continue;
            }
            // Removing the only match can manufacture a NULL extension.
            if i > 0 && g.steps[i - 1].left && op == "is" && f[2] != true {
                continue;
            }
            let mut value = f[2].clone();
            if op == "in"
                && let Some(v) = value.as_array_mut()
            {
                v.retain(|v| !v.is_null());
                v.sort_unstable_by(cmp);
            }
            g.rel[i].filters.push((c, op.into(), value));
        }
        g.choose()?;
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
    fn choose(&mut self) -> Result<()> {
        // Outer joins are barriers. Restricted access avoids data-derived reordering.
        let fixed = self.restricted || self.steps.iter().any(|s| s.left);
        let mut best = None;
        for start in 0..if fixed { 1 } else { self.rel.len() } {
            let root = &self.rel[start];
            let mut bindings = planner::Bindings::default();
            for (c, op, value) in &root.filters {
                let ty = root.table.schema.fields.get(c);
                if op == "=" && exact(ty, value) {
                    bindings.equal.insert(c.clone(), value.clone());
                } else if matches!(op.as_str(), ">" | ">=" | "<" | "<=")
                    && domain(ty) == Some(Domain::Integer)
                    && let Some(n) = value.as_i64()
                {
                    bindings.bound(c.clone(), op, n);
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
        v["pushed_filters"] = V::Array(
            self.rel
                .iter()
                .map(|r| json!({"alias":r.alias,"count":r.filters.len()}))
                .collect(),
        );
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
        v["join_steps"]=V::Array(self.steps.iter().map(|s|json!({"from":self.rel[s.from].alias,"to":self.rel[s.to].alias,"method":self.method(s),"left":s.left,"column":s.target,"residual_terms":s.residual.len()})).collect());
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
        v["filtered_inputs"] = json!(self.removed.get());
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
    fn accepts(&self, i: usize, row: &Record) -> Result<bool> {
        let r = &self.rel[i];
        if !r.access.visible(row) {
            return Ok(false);
        }
        for (c, op, v) in &r.filters {
            if !test(&self.tx.field(row, c)?, op, v)? {
                self.removed.set(self.removed.get() + 1);
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn join_key(&self, row: &Record, cols: &str) -> Result<V> {
        if !cols.contains(',') {
            return self.tx.field(row, cols);
        }
        let mut parts = vec![];
        for c in cols.split(',') {
            let v = self.tx.field(row, c)?;
            if v.is_null() {
                return Ok(V::Null);
            }
            parts.push(v)
        }
        Ok(V::Array(parts))
    }
    fn matches_on(&self, s: &Step, ids: &[V], row: &Record) -> Result<bool> {
        if s.residual.is_empty() {
            return Ok(true);
        }
        let src = self.rel[s.from].get(&ids[s.from])?;
        self.residual(s, &src, row)
    }
    fn residual(&self, s: &Step, src: &Record, row: &Record) -> Result<bool> {
        for (a, op, b) in &s.residual {
            if !test(&self.tx.field(src, a)?, op, &self.tx.field(row, b)?)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn build(&self, s: &Step) -> Result<Option<HashJoin>> {
        let mut map = HashJoin::default();
        let mut bytes = 0;
        for entry in self.rel[s.to].table.rows.iter() {
            self.tx.check_cancel()?;
            let (id, _, row) = entry?;
            if !self.accepts(s.to, &row)? {
                continue;
            }
            let v = self.join_key(&row, &s.target)?;
            if v.is_null() {
                continue;
            }
            let k = v.to_string();
            bytes += k.len() + id.len() + 128;
            if bytes > 2 << 20 {
                return Ok(None);
            }
            map.charge.resize(&self.tx.s.pool, bytes)?;
            map.keys.entry(k).or_default().push(id);
        }
        Ok(Some(map))
    }
    fn value(&self, s: &Step, ids: &[V]) -> Result<V> {
        if ids[s.from].is_null() {
            return Ok(V::Null);
        }
        let r = self.rel[s.from].get(&ids[s.from])?;
        self.join_key(&r, &s.source)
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
                } else if hash.is_none() && !s.exact(tab, &value) {
                    Box::new(tab.rows.values())
                } else if let Some(keys) = hash.clone() {
                    let k = value.to_string();
                    let count = keys.keys.get(&k).map_or(0, Vec::len);
                    Box::new((0..count).map(move |i| {
                        tab.rows
                            .get(&keys.keys[&k][i])?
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
                            if !self.accepts(s.to, &row)?
                                || value != self.join_key(&row, &s.target)?
                                || !self.matches_on(s, &ids, &row)?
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
    // A single index edge already has both records in hand. Keep only
    // the current outer record pinned and stream its matches directly.
    fn indexed_pairs<'b>(&'b self, base: Records<'b>, s: &'b Step) -> Pairs<'b> {
        let tab = self.rel[s.to].table;
        Box::new(base.flat_map(move |input| {
            let open = || -> Result<Pairs<'b>> {
                self.tx.check_cancel()?;
                let src = input?;
                if !self.accepts(s.from, &src)? {
                    return Ok(Box::new(std::iter::empty()));
                }
                let value = self.join_key(&src, &s.source)?;
                let mut hits: Records<'b> = if value.is_null() {
                    Box::new(std::iter::empty())
                } else if s.exact(tab, &value) {
                    probe(tab, &s.target, &value)?
                } else {
                    Box::new(tab.rows.values())
                };
                let mut matched = false;
                Ok(Box::new(std::iter::from_fn(move || {
                    for hit in hits.by_ref() {
                        let check = || -> Result<_> {
                            self.charge()?;
                            let row = hit?;
                            if !self.accepts(s.to, &row)?
                                || value != self.join_key(&row, &s.target)?
                                || !self.residual(s, &src, &row)?
                            {
                                return Ok(None);
                            }
                            matched = true;
                            Ok(Some(if s.from == 0 {
                                (src.clone(), Some(row))
                            } else {
                                (row, Some(src.clone()))
                            }))
                        };
                        if let Some(result) = check().transpose() {
                            return Some(result);
                        }
                    }
                    if s.left && !matched {
                        matched = true;
                        return Some(Ok((src.clone(), None)));
                    }
                    None
                })))
            };
            open().unwrap_or_else(|e| Box::new(std::iter::once(Err(e))))
        }))
    }
    pub fn single_right(&self) -> bool {
        self.rel.len() == 2
    }
    pub fn rows<'b>(&'b self, needed: &[String]) -> Result<Pairs<'b>> {
        let r = &self.rel[self.root];
        let (plan, bindings) = self
            .seed
            .as_ref()
            .ok_or_else(|| invalid("missing root plan"))?;
        let base = plan.clone().open(r.table, bindings)?;
        if let [s] = self.steps.as_slice()
            && self.single_right()
            && self.method(s) == "indexed"
            && (!s.left || s.from == 0)
            && self.tx.s.pool.memory.is_none()
        {
            return Ok(self.indexed_pairs(base, s));
        }
        let mut tuples: Tuples<'b> = Box::new(base.filter_map(move |row| {
            let start = || -> Result<Option<Vec<V>>> {
                self.tx.check_cancel()?;
                let row = row?;
                if !self.accepts(self.root, &row)? {
                    return Ok(None);
                }
                let mut ids = vec![V::Null; self.rel.len()];
                ids[self.root] = pk(r.table, &row)?;
                Ok(Some(ids))
            };
            start().transpose()
        }));
        for s in &self.steps {
            tuples = if self.method(s) == "indexed" {
                self.extend(tuples, s, None)
            } else if self.method(s) == "hash"
                && !self.restricted
                && let Some(map) = self.build(s)?
            {
                self.extend(tuples, s, Some(Arc::new(map)))
            } else {
                self.partition(tuples, s)?
            };
        }
        // A two-table join can pass the actual right row to the bound
        // projection. No intermediate map of cloned "1:column" values.
        if self.single_right() {
            return Ok(Box::new(tuples.map(move |ids| {
                let ids = ids?;
                let base = self.rel[0].get(&ids[0])?;
                let other = (!ids[1].is_null())
                    .then(|| self.rel[1].get(&ids[1]))
                    .transpose()?;
                Ok((base, other))
            })));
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

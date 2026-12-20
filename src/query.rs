use crate::{Result, engine::Txn, fail, model::*};
use rust_decimal::Decimal;
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc};

#[path = "planner.rs"]
mod planner;
#[path = "window.rs"]
mod window;
pub(crate) use planner::PlanCache;

type Records<'a> = Box<dyn Iterator<Item = Result<Arc<Record>>> + 'a>;

fn scalar(fun: &str) -> bool {
    matches!(fun, "lower" | "upper" | "length" | "octet_length")
}

fn project_value(fun: &str, value: V) -> Result<V> {
    if fun.is_empty() || value.is_null() {
        return Ok(value);
    }
    let text = value
        .as_str()
        .ok_or_else(|| invalid("expected text argument"))?;
    Ok(match fun {
        "lower" => V::String(text.to_lowercase()),
        "upper" => V::String(text.to_uppercase()),
        "length" => json!(text.chars().count()),
        "octet_length" => json!(text.len()),
        _ => fail!("unknown scalar function"),
    })
}

fn logic_program(q: &V, n: usize) -> Result<Vec<u8>> {
    let Some(raw) = q.get("logic") else {
        return Ok(vec![]);
    };
    let program: Vec<u8> = serde_json::from_value(raw.clone())?;
    let (mut depth, mut count) = (0, 0);
    for op in &program {
        match op {
            0 if depth < 64 => {
                depth += 1;
                count += 1;
            }
            1 | 2 if depth >= 2 => depth -= 1,
            _ => fail!("invalid predicate logic"),
        }
    }
    if depth != 1 || count != n {
        fail!("predicate count")
    }
    Ok(program)
}

fn like(pattern: &str) -> Result<regex::Regex> {
    if pattern.len() > 1024 {
        fail!("LIKE pattern length")
    }
    let mut chars = pattern.chars();
    let mut expr = String::from(r"\A");
    while let Some(c) = chars.next() {
        match c {
            '%' => expr.push_str(".*"),
            '_' => expr.push('.'),
            _ => {
                let literal = if c == '\\' {
                    chars
                        .next()
                        .ok_or_else(|| invalid("trailing LIKE escape"))?
                } else {
                    c
                };
                expr.push_str(&regex::escape(&literal.to_string()))
            }
        }
    }
    expr.push_str(r"\z");
    regex::RegexBuilder::new(&expr)
        .dot_matches_new_line(true)
        .size_limit(256 << 10)
        .dfa_size_limit(128 << 10)
        .build()
        .map_err(|_| invalid("LIKE pattern budget"))
}

#[derive(PartialEq)]
enum Domain {
    Integer,
    Text,
    Boolean,
}
fn domain(ty: Option<&String>) -> Option<Domain> {
    match ty.map(String::as_str) {
        Some("int" | "bigint") => Some(Domain::Integer),
        Some("boolean" | "bool") => Some(Domain::Boolean),
        Some("varchar" | "text" | "uuid" | "date" | "datetime" | "timestamp") => Some(Domain::Text),
        _ => None,
    }
}
pub(crate) fn exact(ty: Option<&String>, value: &V) -> bool {
    match domain(ty) {
        Some(Domain::Integer) => value.is_i64(),
        Some(Domain::Boolean) => value.is_boolean(),
        // Externalized strings use a different on-disk equality key.
        Some(Domain::Text) => value.as_str().is_some_and(|s| s.len() <= 32768),
        None => false,
    }
}

fn probe<'a>(tab: &'a Table, column: &str, value: &V) -> Result<Records<'a>> {
    if column == tab.schema.pk {
        let hit = match key(value) {
            Ok(k) => tab.rows.get(&k)?,
            Err(_) => None,
        };
        return Ok(Box::new(hit.into_iter().map(Ok)));
    }
    let keys = tab.lookup(column, value)?;
    Ok(Box::new(keys.map(|k| {
        tab.rows
            .get(&k?)?
            .ok_or_else(|| invalid("missing index row"))
    })))
}

// A bound secondary key carries the exact typed values of all its columns.
// The membership suffix carries the primary key, including JSON string escapes.
fn covered<'a>(
    tab: &'a Table,
    columns: &str,
    value: &V,
    equality: &BTreeMap<String, V>,
) -> Result<Records<'a>> {
    let keys = tab.lookup(columns, value)?;
    let mut bound = Row::new();
    for col in columns.split(',') {
        let v = equality
            .get(col)
            .ok_or_else(|| invalid("missing index binding"))?;
        bound.insert(col.into(), v.clone());
    }
    let template = Record::from(bound);
    Ok(Box::new(keys.map(move |key| {
        let id: V = serde_json::from_str(&key?)?;
        let delta = if let V::Array(parts) = id {
            tab.schema
                .pk
                .split(',')
                .map(String::from)
                .zip(parts)
                .collect()
        } else {
            Row::from([(tab.schema.pk.clone(), id)])
        };
        Ok(Arc::new(Record::patch(Some(&template), &delta)))
    })))
}

fn cmp(a: &V, b: &V) -> std::cmp::Ordering {
    if let (Some(a), Some(b)) = (a.as_number(), b.as_number()) {
        if let (Some(a), Some(b)) = (a.as_i64(), b.as_i64()) {
            return a.cmp(&b);
        }
        if let (Ok(x), Ok(y)) = (decimal_text(a.as_str()), decimal_text(b.as_str())) {
            let magnitude = |n: &str| {
                n.trim_start_matches('-')
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .len()
            };
            return match (x.starts_with('-'), y.starts_with('-')) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                (negative, _) => {
                    let ord = magnitude(&x).cmp(&magnitude(&y)).then_with(|| x.cmp(&y));
                    if negative { ord.reverse() } else { ord }
                }
            };
        }
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return x.cmp(y);
    }
    a.to_string().cmp(&b.to_string())
}
pub(crate) fn test(a: &V, op: &str, b: &V) -> Result<bool> {
    if op == "is" {
        return Ok(a.is_null() != b.as_bool().unwrap_or(false));
    }
    if a.is_null() || b.is_null() {
        return Ok(false);
    }
    if op == "in" {
        return Ok(b
            .as_array()
            .is_some_and(|values| values.binary_search_by(|v| cmp(v, a)).is_ok()));
    }
    let o = cmp(a, b);
    Ok(match op {
        "=" => o.is_eq(),
        "<>" | "!=" => o.is_ne(),
        "<" => o.is_lt(),
        ">" => o.is_gt(),
        "<=" => o.is_le(),
        ">=" => o.is_ge(),
        _ => fail!("operator"),
    })
}
impl Txn {
    pub fn query(&self, q: &V) -> Result<V> {
        self.query_cached(q, None)
    }
    pub fn query_cached(&self, q: &V, cache: Option<&mut PlanCache>) -> Result<V> {
        let analyze = q["op"] == "explain" && q["analyze"] == true;
        let started = analyze.then(std::time::Instant::now);
        if analyze && q.get("page").is_some() {
            fail!("EXPLAIN ANALYZE does not accept a page")
        }
        let t = self.target(q)?;
        let access = self.access(&t, READ)?;
        let tab = self.s.get(&t)?;
        let a = q["alias"]
            .as_str()
            .unwrap_or(t.split('.').next_back().unwrap_or(""));
        let j = &q["join"];
        let mut right_access = crate::security::Access::default();
        let join = if !j.is_null() {
            let jt = self.target(j)?;
            right_access = self.access(&jt, READ)?;
            Some(self.s.get(&jt)?)
        } else {
            None
        };
        let b = j["alias"]
            .as_str()
            .or_else(|| j["table"].as_str().and_then(|x| x.split('.').next_back()))
            .unwrap_or("");
        let resolve = |field: &str| -> Result<(bool, String)> {
            let f = field.to_lowercase();
            let (p, c) = f.split_once('.').unwrap_or(("", ""));
            let (right, field) = if p == a {
                (false, c)
            } else if !p.is_empty() && p == b {
                (true, c)
            } else {
                (false, f.as_str())
            };
            let schema = if right {
                &join.ok_or_else(|| invalid("alias"))?.schema
            } else {
                &tab.schema
            };
            (if right { right_access } else { access }).read(field)?;
            if !schema.collection
                && !schema
                    .fields
                    .contains_key(field.split('.').next().unwrap_or(""))
            {
                fail!("unknown column {field}")
            }
            Ok((right, field.into()))
        };
        let field = |r: &Record, other: Option<&Record>, col: &str| -> Result<V> {
            let (right, c) = resolve(col)?;
            if right {
                match other {
                    Some(x) => self.field(x, &c),
                    None => Ok(V::Null),
                }
            } else {
                self.field(r, &c)
            }
        };
        let cols = q["cols"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![json!({"col":"*","as":"*","fn":""})]);
        let mut needed = Vec::new();
        let mut wildcard = false;
        let mut aggregate = false;
        for c in &cols {
            let k = text(c, "col")?;
            let f = text(c, "fn")?;
            text(c, "as")?;
            if !scalar(f) && !matches!(f, "" | "count" | "sum" | "avg" | "min" | "max") {
                fail!("aggregate")
            }
            aggregate |= !f.is_empty() && !scalar(f);
            if k != "*" {
                needed.push(resolve(k)?.1);
            } else if f.is_empty() {
                access.projection(&q["select"])?;
                wildcard = true;
            } else if f != "count" {
                fail!("unexpected *")
            }
        }
        if let Some(order) = q["order"].as_array() {
            for term in order {
                let k = term[0].as_str().ok_or_else(|| invalid("order"))?;
                if !cols.iter().any(|c| c["as"] == k && c["col"] != "*") {
                    access.read(k)?;
                }
            }
        }
        let mut filters = q["where"].as_array().cloned().unwrap_or_default();
        let logic = logic_program(q, filters.len())?;
        let mut stack = Vec::new();
        let mut correlated = None;
        let mut patterns = BTreeMap::new();
        let mut subquery = false;
        let mut bindings = planner::Bindings::default();
        for (position, pred) in filters.iter_mut().enumerate() {
            let f = pred[0].as_str().ok_or_else(|| invalid("filter"))?;
            let (right, c) = resolve(f)?;
            needed.push(c.clone());
            if pred[1] == "exists" {
                if subquery || right || !f.starts_with(&format!("{a}.")) {
                    fail!("expected one outer correlation")
                }
                subquery = true;
                let inner = &pred[2];
                let table = self.target(inner)?;
                let column = name(text(inner, "column")?)?;
                let permission = self.access(&table, READ)?;
                permission.read(&column)?;
                let other = self.s.get(&table)?;
                let ty = tab.schema.fields.get(&c);
                if domain(ty).is_none()
                    || domain(ty) != domain(other.schema.fields.get(&column))
                    || (other.schema.pk != column && !other.idx.contains_key(&column))
                {
                    fail!("EXISTS requires compatible indexed columns")
                }
                correlated = Some((other, column, permission, ty, inner["not"] == true));
                continue;
            }
            if matches!(pred[1].as_str(), Some("like" | "not like")) {
                if patterns.len() >= 8 {
                    fail!("too many LIKE patterns")
                }
                patterns.insert(
                    position,
                    like(
                        pred[2]
                            .as_str()
                            .ok_or_else(|| invalid("LIKE expects a text pattern"))?,
                    )?,
                );
                continue;
            }
            if pred[1] == "in_select" {
                if subquery {
                    fail!("one IN subquery per query")
                }
                subquery = true;
                let mut inner = pred[2].clone();
                if inner["op"] != "select"
                    || inner["cols"].as_array().map(Vec::len) != Some(1)
                    || inner["cols"][0]["col"] == "*"
                    || inner.get("page").is_some()
                    || inner["where"].as_array().is_some_and(|ps| {
                        ps.iter().any(|p| p[1] == "in_select" || p[1] == "exists")
                    })
                {
                    fail!("expected a single projected subquery field")
                }
                let alias = text(&inner["cols"][0], "as")?.to_owned();
                let limit = if inner["limit"].is_null() {
                    129
                } else {
                    inner["limit"]
                        .as_u64()
                        .ok_or_else(|| invalid("subquery limit"))?
                        .min(129)
                };
                inner["limit"] = json!(limit);
                inner["result_bytes"] = json!(1 << 20);
                let mut values = vec![];
                if q["op"] == "explain" && !analyze {
                    inner["op"] = json!("explain");
                    inner["analyze"] = json!(false);
                    self.query(&inner)?;
                } else {
                    let result = self.query(&inner)?;
                    let rows = result.as_array().ok_or_else(|| invalid("subquery rows"))?;
                    if rows.len() > 128 {
                        fail!("IN subquery exceeds 128 rows")
                    }
                    for row in rows {
                        values.push(row[&alias].clone())
                    }
                }
                // An empty membership set cannot match a row.
                if values.is_empty() {
                    values.push(V::Null)
                }
                pred[1] = json!("in");
                pred[2] = V::Array(values);
            }
            if pred[1] == "in" {
                let schema = if right {
                    &join.ok_or_else(|| invalid("alias"))?.schema
                } else {
                    &tab.schema
                };
                let ty = schema.fields.get(&c);
                let values = pred
                    .get_mut(2)
                    .and_then(V::as_array_mut)
                    .filter(|v| (1..=128).contains(&v.len()))
                    .ok_or_else(|| invalid("IN requires 1..128 values"))?;
                // In a WHERE conjunction, neither NULL nor UNKNOWN qualifies.
                values.retain(|v| !v.is_null());
                if domain(ty).is_none() || !values.iter().all(|v| exact(ty, v)) {
                    fail!("IN requires exact scalar values matching the column")
                }
                values.sort_unstable_by(cmp);
                values.dedup();
                if !right {
                    bindings.lists.insert(c, position);
                }
                continue;
            }
            if !matches!(
                pred[1].as_str(),
                Some("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is")
            ) {
                fail!("operator")
            }
            if !right && pred[1] == "=" {
                let v = &pred[2];
                // Probe only when serialized equality agrees with SQL comparison.
                if exact(tab.schema.fields.get(&c), v) {
                    bindings.equal.insert(c, v.clone());
                }
            } else if !right
                && matches!(domain(tab.schema.fields.get(&c)), Some(Domain::Integer))
                && matches!(pred[1].as_str(), Some(">" | ">=" | "<" | "<="))
                && let Some(n) = pred[2].as_i64()
            {
                bindings.bound(c, pred[1].as_str().unwrap_or_default(), n);
            }
        }
        // A probe that covers only one disjunct can lose valid rows.
        if !logic.is_empty() {
            bindings = planner::Bindings::default();
        }
        let group = q["group"].as_array().cloned().unwrap_or_default();
        for g in &group {
            needed.push(resolve(g.as_str().ok_or_else(|| invalid("group"))?)?.1);
        }
        if aggregate || !group.is_empty() {
            for c in &cols {
                if scalar(text(c, "fn")?) {
                    fail!("scalar functions require an ungrouped projection")
                }
                if c["fn"] == "" && !group.contains(&c["col"]) {
                    fail!("ungrouped column")
                }
            }
        }
        let coverable = access.scope.is_none() && !wildcard && join.is_none();
        let plan = planner::Plan::cached(
            cache,
            self,
            tab,
            &bindings,
            &filters,
            coverable.then_some(needed.as_slice()),
            access.scope.is_some() || access.full().is_err(),
        );
        // Resolve aliases in either ON operand order. Only use an index
        // when both sides compare in the same exact scalar domain.
        let mut join_key = None;
        if let Some(other) = join {
            let mut first = resolve(text(j, "a")?)?;
            let mut second = resolve(text(j, "b")?)?;
            if first.0 {
                std::mem::swap(&mut first, &mut second);
            }
            let left = domain(tab.schema.fields.get(&first.1));
            if !first.0
                && second.0
                && left.is_some()
                && left == domain(other.schema.fields.get(&second.1))
                && (other.schema.pk == second.1 || other.idx.contains_key(&second.1))
            {
                join_key = Some((first.1, second.1));
            }
        }
        let mut report = V::Null;
        if q["op"] == "explain" {
            let mut description = plan.describe(self.user().admin && !self.agent);
            if self.user().admin && !self.agent {
                description["statistics_available"] = json!(tab.stats().is_some());
            }
            description["join"] = json!(join.is_some());
            description["join_access"] =
                json!(join.map(|_| join_key.as_ref().map_or("scan", |(_, c)| c.as_str())));
            description["group"] = json!(group);
            description["subquery"] = json!(subquery);
            if !analyze {
                return Ok(description);
            }
            report = description;
        }
        let ceiling = std::env::var("PULSE_RESULT_BYTES")
            .ok()
            .map(|s| {
                s.parse::<usize>()
                    .ok()
                    .filter(|v| (1024..=64 << 20).contains(v))
                    .ok_or_else(|| invalid("PULSE_RESULT_BYTES must be 1024..67108864"))
            })
            .transpose()?
            .unwrap_or(16 << 20);
        let stream = q["stream"] == true;
        let budget = match q.get("result_bytes") {
            None => ceiling,
            Some(n) => n
                .as_u64()
                .filter(|n| (1024..=67108864).contains(n))
                .ok_or_else(|| invalid("result_bytes must be 1024..67108864"))?
                as usize,
        }
        .min(ceiling)
        .min(if stream { 3 << 20 } else { usize::MAX });
        let grouped = aggregate || !group.is_empty();
        let ordered = q["order"].as_array().filter(|v| !v.is_empty());
        let restart = stream && (grouped || ordered.is_some() || join.is_some());
        let paged = restart
            || q.get("page").is_some()
                && !aggregate
                && group.is_empty()
                && join.is_none()
                && q["order"].as_array().is_none_or(Vec::is_empty);
        if stream && (!paged || !self.pinned() || !self.changes.is_empty()) {
            fail!("streaming requires a read-only transaction")
        }
        if stream && grouped && (ordered.is_some() || cols.len() > 64) {
            fail!("group streaming supports up to 64 fields without ORDER BY")
        }
        let mut page_size = 0;
        let mut consumed = 0;
        let rows: Records<'_> = if paged {
            access.read(&tab.schema.pk)?;
            let p = &q["page"];
            page_size = p["size"]
                .as_u64()
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| invalid("Choose a page size from 1 to 1000 rows"))?
                as usize;
            if p["cursor"].is_null() {
                Box::new(tab.rows.values())
            } else {
                let cursor = &p["cursor"];
                consumed = cursor["read"]
                    .as_u64()
                    .filter(|n| {
                        if restart && join.is_some() {
                            *n <= (tab.rows.len() as u64).saturating_add(1_000_000)
                        } else if stream {
                            *n <= tab.rows.len() as u64
                        } else {
                            *n <= 10000
                        }
                    })
                    .ok_or_else(|| invalid("Invalid cursor. Run the query again."))?
                    as usize;
                let after = text(cursor, "after")?;
                if after.len() > 1024
                    || stream && cursor["snapshot"] != self.base.seq
                    || stream && cursor["query"] != q["stream_query"]
                    || cursor["table"] != t
                    || cursor["epoch"] != self.s.schema_epoch()
                {
                    fail!("Table changed. Run the query again.")
                }
                if restart {
                    Box::new(tab.rows.values())
                } else {
                    Box::new(tab.rows.after(after))
                }
            }
        } else {
            plan.open(tab, &bindings)?
        };
        let mut groups = BTreeMap::<String, Vec<(V, u64)>>::new();
        if aggregate && group.is_empty() {
            groups.insert("[]".into(), vec![(V::Null, 0); cols.len()]);
        }
        let mut output = vec![];
        let mut work = 0;
        let max = if stream {
            if q["limit"].is_null() {
                usize::MAX
            } else {
                usize::try_from(q["limit"].as_u64().ok_or_else(|| invalid("limit"))?)
                    .map_err(|_| invalid("limit"))?
            }
        } else if q["limit"].is_null() {
            1000
        } else {
            q["limit"]
                .as_u64()
                .ok_or_else(|| invalid("limit"))?
                .min(10000) as usize
        };
        let unordered =
            !aggregate && group.is_empty() && q["order"].as_array().is_none_or(Vec::is_empty);
        let max = max.saturating_sub(consumed);
        let after = q["page"]["cursor"]["after"].as_str().unwrap_or("");
        let mut window = if stream {
            ordered.map(|o| window::Window::new(o, after)).transpose()?
        } else {
            None
        };
        let mut skip = if restart && !grouped && window.is_none() {
            consumed
        } else {
            0
        };
        let capacity = if grouped {
            page_size.min(max).min(1024 / cols.len().max(1))
        } else {
            page_size.min(max)
        };
        let mut more = false;
        let mut last = None;
        let mut result_bytes = 2usize;
        let overflow = |bytes: usize, count: usize| {
            invalid(&format!(
                "Result exceeds {budget} bytes. Try LIMIT {} or select fewer columns. For a full table use Export NDJSON.",
                (budget.saturating_mul(count) / bytes.max(1)).max(1)
            ))
        };
        let mut visited = 0usize;
        'scan: for r in rows {
            self.check_cancel()?;
            if unordered && output.len() >= max {
                break;
            }
            let r = &*r?;
            visited += 1;
            if !access.visible(r) {
                continue;
            }
            // Stream the inner side. A broad join cannot pin all matching pages.
            let mut inner: Option<Records<'_>> = match (join, &join_key) {
                (Some(other), Some((outer, col))) => {
                    let v = self.field(r, outer)?;
                    Some(if v.is_null() {
                        Box::new(std::iter::empty())
                    } else if exact(other.schema.fields.get(col), &v) {
                        probe(other, col, &v)?
                    } else {
                        Box::new(other.rows.values())
                    })
                }
                (Some(other), None) => Some(Box::new(other.rows.values())),
                (None, _) => None,
            };
            let mut matched = false;
            'outer: loop {
                let other = if let Some(row) = inner.as_mut().and_then(Iterator::next) {
                    work += 1;
                    if work % 64 == 0 {
                        self.check_cancel()?;
                    }
                    if work > 1000000 {
                        fail!("join budget")
                    }
                    let row = row?;
                    if !right_access.visible(&row) {
                        continue;
                    }
                    if !test(
                        &field(r, Some(&row), text(j, "a")?)?,
                        "=",
                        &field(r, Some(&row), text(j, "b")?)?,
                    )? {
                        continue;
                    }
                    Some(row)
                } else if !matched && (inner.is_none() || j["left"] == true) {
                    None
                } else {
                    break;
                };
                matched = true;
                let o = other.as_deref();
                let mut evaluate = |i: usize| -> Result<bool> {
                    let p = &filters[i];
                    let value = field(r, o, p[0].as_str().unwrap_or(""))?;
                    if p[1] == "exists" {
                        let (other, col, perm, ty, invert) =
                            correlated.as_ref().ok_or_else(|| invalid("correlation"))?;
                        if value.is_null() {
                            return Ok(*invert);
                        }
                        if !exact(*ty, &value) {
                            fail!("correlation key too large")
                        }
                        for item in probe(other, col, &value)? {
                            self.check_cancel()?;
                            work += 1;
                            if work > 1000000 {
                                fail!("join budget")
                            }
                            if perm.visible(item?.as_ref()) {
                                return Ok(!*invert);
                            }
                        }
                        return Ok(*invert);
                    }
                    if let Some(pattern) = patterns.get(&i) {
                        return Ok(value
                            .as_str()
                            .is_some_and(|v| pattern.is_match(v) == (p[1] == "like")));
                    }
                    test(&value, p[1].as_str().unwrap_or(""), &p[2])
                };
                if logic.is_empty() {
                    for i in 0..filters.len() {
                        if !evaluate(i)? {
                            continue 'outer;
                        }
                    }
                } else {
                    stack.clear();
                    let mut i = 0;
                    for op in &logic {
                        if *op == 0 {
                            stack.push(evaluate(i)?);
                            i += 1;
                        } else {
                            let b = stack.pop().ok_or_else(|| invalid("predicate"))?;
                            let a = stack.last_mut().ok_or_else(|| invalid("predicate"))?;
                            *a = if *op == 1 { *a || b } else { *a && b };
                        }
                    }
                    if stack.first() != Some(&true) {
                        continue 'outer;
                    }
                }
                if aggregate || !group.is_empty() {
                    let k = group
                        .iter()
                        .map(|g| field(r, o, g.as_str().unwrap_or("")))
                        .collect::<Result<Vec<_>>>()?;
                    let key = serde_json::to_string(&k)?;
                    if stream {
                        if key.len() > 1024 {
                            fail!("stream group key too large")
                        }
                        if key.as_str() <= after || capacity == 0 {
                            continue 'outer;
                        }
                        if groups.len() >= capacity && !groups.contains_key(&key) {
                            more = true;
                            if groups.last_key_value().is_some_and(|(last, _)| last < &key) {
                                continue 'outer;
                            }
                            groups.pop_last();
                        }
                    }
                    let acc = groups
                        .entry(key)
                        .or_insert_with(|| vec![(V::Null, 0); cols.len()]);
                    for (i, c) in cols.iter().enumerate() {
                        let key = text(c, "col")?;
                        let v = if key == "*" {
                            json!(1)
                        } else {
                            field(r, o, key)?
                        };
                        if v.is_null() {
                            continue;
                        }
                        let (cur, n) = &mut acc[i];
                        *n += 1;
                        match text(c, "fn")? {
                            "count" => *cur = json!(*n),
                            "sum" | "avg" => {
                                let sum = dec(cur)
                                    .unwrap_or_default()
                                    .checked_add(dec(&v).ok_or_else(|| invalid("numeric input"))?)
                                    .ok_or_else(|| invalid("overflow"))?;
                                *cur = serde_json::from_str(&sum.to_string())?
                            }
                            "min" if !cur.is_null() && cmp(cur, &v).is_le() => {}
                            "max" if !cur.is_null() && cmp(cur, &v).is_ge() => {}
                            _ => *cur = v,
                        }
                        if stream
                            && serde_json::to_writer(crate::commit::JsonBudget(4096), &cur).is_err()
                        {
                            fail!("stream aggregate value too large")
                        }
                    }
                } else {
                    if skip > 0 {
                        skip -= 1;
                        continue 'outer;
                    }
                    if paged && output.len() == page_size {
                        more = true;
                        break 'scan;
                    }
                    let mut row = json!({});
                    for c in &cols {
                        let k = text(c, "col")?;
                        if k == "*" {
                            row = access.project(self, r, &q["select"])?
                        } else {
                            row[text(c, "as")?] = project_value(text(c, "fn")?, field(r, o, k)?)?
                        }
                    }
                    let size = serde_json::to_vec(&row)?.len() + usize::from(!output.is_empty());
                    if let Some(window) = &mut window {
                        more |= window.push(row, size, capacity, budget)?;
                        continue 'outer;
                    }
                    if result_bytes + size > budget {
                        if paged && !output.is_empty() {
                            more = true;
                            break 'scan;
                        }
                        if paged {
                            fail!(
                                "One row needs {} bytes. Increase the page budget or select fewer columns.",
                                size + 2
                            )
                        }
                        return Err(overflow(result_bytes + size, output.len() + 1));
                    }
                    result_bytes += size;
                    if restart {
                        last = Some(String::new())
                    } else if paged {
                        last = Some(key(&tuple(&tab.schema.pk, |c| r.get(c))
                            .ok_or_else(|| invalid("missing primary key"))?)?);
                    }
                    output.push(row);
                    if unordered && output.len() >= max {
                        break 'scan;
                    }
                }
                if output.len() + groups.len() > 100000 {
                    fail!("result budget")
                }
            }
        }
        if let Some(window) = window {
            (output, result_bytes, last) = window.finish()?;
        }
        for (key, acc) in &groups {
            self.check_cancel()?;
            if stream && output.len() >= capacity {
                break;
            }
            let mut row = json!({});
            for (i, c) in cols.iter().enumerate() {
                let (v, n) = &acc[i];
                row[text(c, "as")?] = match text(c, "fn")? {
                    "count" => json!(n),
                    "avg" if *n > 0 => serde_json::from_str(
                        &(dec(v).ok_or_else(|| invalid("number"))? / Decimal::from(*n)).to_string(),
                    )?,
                    _ => v.clone(),
                };
            }
            let size = serde_json::to_vec(&row)?.len() + usize::from(!output.is_empty());
            if result_bytes + size > budget {
                if stream && !output.is_empty() {
                    more = true;
                    break;
                }
                return Err(overflow(result_bytes + size, output.len() + 1));
            }
            result_bytes += size;
            if stream {
                last = Some(key.clone());
            }
            output.push(row);
        }
        if paged {
            more &= output.len() < max;
            let next = more.then(|| {
                let mut next = json!({"table":t,"epoch":self.s.schema_epoch(),"after":last,"read":consumed+output.len()});
                if stream {
                    next["snapshot"] = json!(self.base.seq);
                    next["query"] = q["stream_query"].clone();
                }
                next
            });
            let mut answer = json!({"next":next,"bytes":result_bytes,"budget":budget});
            answer["rows"] = V::Array(output);
            return Ok(answer);
        }
        if let Some(order) = q["order"].as_array() {
            for col in order.iter().rev() {
                self.check_cancel()?;
                let k = col[0].as_str().ok_or_else(|| invalid("order"))?;
                if output.first().is_some_and(|r| r.get(k).is_none()) {
                    fail!("order by projected field")
                }
                output.sort_by(|x, y| {
                    let v = cmp(&x[k], &y[k]);
                    if col[1] == true { v.reverse() } else { v }
                });
            }
        }
        output.truncate(max);
        if let Some(start) = started {
            report["actual_rows"] = json!(output.len());
            if self.user().admin && !self.agent {
                report["elapsed_us"] = json!(start.elapsed().as_micros());
                report["visited"] = json!(visited);
                report["join_candidates"] = json!(work);
            }
            return Ok(report);
        }
        Ok(V::Array(output))
    }
}

use crate::{Result, engine::Txn, fail, model::*};
use rust_decimal::Decimal;
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc};

#[path = "join_graph.rs"]
mod join_graph;
#[path = "order_index.rs"]
mod order_index;
#[path = "planner.rs"]
mod planner;
#[path = "scan.rs"]
pub(crate) mod scan;
pub(crate) use order_index::Directory;
#[path = "window.rs"]
mod window;
pub(crate) use planner::PlanCache;
pub(crate) use window::Cursor;

type Records<'a> = Box<dyn Iterator<Item = Result<Arc<Record>>> + 'a>;
type Projection<'a> = (&'a str, &'a str, Option<(bool, String)>);

fn scalar(fun: &str) -> bool {
    matches!(fun, "lower" | "upper" | "length" | "octet_length" | "expr")
}

pub(crate) fn project_value(fun: &str, value: V) -> Result<V> {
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

// The validated postfix program has stack depth <= 64. Track one required
// key equality per subtree. AND preserves either requirement, OR preserves
// neither. The executor still evaluates every predicate on candidate rows.
fn required_key<'a>(
    logic: &[u8],
    filters: &'a [V],
    columns: &[(bool, String)],
    table: &Table,
) -> Option<&'a V> {
    let pk = &table.schema.pk;
    let mut stack = Vec::with_capacity(filters.len().min(64));
    let mut terms = filters.iter().zip(columns);
    for op in logic {
        if *op == 0 {
            let (pred, (right, column)) = terms.next()?;
            stack.push(
                (!*right
                    && column == pk
                    && pred[1] == "="
                    && exact(table.schema.fields.get(pk), &pred[2]))
                .then_some(&pred[2]),
            );
        } else {
            let right = stack.pop()?;
            let left = stack.pop()?;
            stack.push(if *op == 2 { left.or(right) } else { None });
        }
    }
    stack.pop()?
}

fn matches_filters(
    count: usize,
    logic: &[u8],
    stack: &mut Vec<bool>,
    mut evaluate: impl FnMut(usize) -> Result<bool>,
) -> Result<bool> {
    if logic.is_empty() {
        for i in 0..count {
            if !evaluate(i)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    stack.clear();
    let mut i = 0;
    for op in logic {
        if *op == 0 {
            stack.push(evaluate(i)?);
            i += 1;
        } else {
            let b = stack.pop().ok_or_else(|| invalid("predicate"))?;
            let a = stack.last_mut().ok_or_else(|| invalid("predicate"))?;
            *a = if *op == 1 { *a || b } else { *a && b };
        }
    }
    Ok(stack.first() == Some(&true))
}

fn like(pattern: &str, insensitive: bool) -> Result<regex::Regex> {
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
        .case_insensitive(insensitive)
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

// Store only primary keys. Never retain all of the inner row bodies.
// Overlarge or externalized keys fall back to the checked nested loop.
#[derive(Default)]
struct HashJoin {
    keys: std::collections::HashMap<String, Vec<String>>,
    charge: crate::budget::QueryCharge,
}
fn hash_join(tx: &Txn, tab: &Table, col: &str) -> Result<Option<HashJoin>> {
    let mut keys = HashJoin::default();
    let mut bytes = 0;
    for entry in tab.rows.iter() {
        tx.check_cancel()?;
        let (pk, _, row) = entry?;
        let Some(v) = row.get(col).filter(|v| !v.is_null()) else {
            continue;
        };
        if !exact(tab.schema.fields.get(col), v) {
            return Ok(None);
        }
        let value = v.to_string();
        bytes += pk.len() + value.len() + 128;
        if bytes > 2 << 20 {
            return Ok(None);
        }
        keys.charge.resize(&tx.s.pool, bytes)?;
        keys.keys.entry(value).or_default().push(pk);
    }
    Ok(Some(keys))
}
fn probe<'a>(tab: &'a Table, column: &str, value: &V) -> Result<Records<'a>> {
    if column == tab.schema.pk {
        let hit = match key(value) {
            Ok(k) => tab.rows.get(&k)?,
            Err(_) => None,
        };
        return Ok(Box::new(hit.into_iter().map(Ok)));
    }
    if !value.is_null()
        && !column.contains(',')
        && tab.schema.unique.contains(column)
        && let Some(pk) = tab
            .idx
            .get(column)
            .and_then(|i| i.recent_member(&value.to_string()))
    {
        let row = tab
            .rows
            .get(&pk)?
            .ok_or_else(|| invalid("missing index row"))?;
        return Ok(Box::new(std::iter::once(Ok(row))));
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
    Ok(Box::new(
        keys.map(move |key| covered_record(tab, &template, &key?)),
    ))
}
fn covered_record(tab: &Table, template: &Record, pk: &str) -> Result<Arc<Record>> {
    let id: V = serde_json::from_str(pk)?;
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
    Ok(Arc::new(Record::patch(Some(template), &delta)))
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
    if op == "jsonb_has" {
        let key = b.as_str().ok_or_else(|| invalid("expected JSON key"))?;
        let text = a.as_str().ok_or_else(|| invalid("expected JSON text"))?;
        if text.len() > 1 << 20 {
            fail!("JSON text budget")
        }
        let doc: V = serde_json::from_str(text).map_err(|_| invalid("invalid JSON text"))?;
        return Ok(match doc {
            V::Object(obj) => obj.contains_key(key),
            V::Array(values) => values.iter().any(|v| v.as_str() == Some(key)),
            V::String(s) => s == key,
            _ => false,
        });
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
    // Internal projection for a set mutation. Only take this path when one
    // exact index probe yields at most one candidate. None asks the normal
    // planner to freeze the full key set before any changes are made.
    pub(crate) fn point_set_keys(
        &self,
        tab: &Table,
        alias: &str,
        q: &V,
        add: &Row,
        access: crate::security::Access<'_>,
    ) -> Result<Option<V>> {
        let pk = &tab.schema.pk;
        if pk.contains(',')
            || self.s.pool.memory.is_some()
            || self.s.pool.layout == crate::RowLayout::Adaptive
            || add.len() > 16
        {
            return Ok(None);
        }
        let Some(filters) = q["where"]
            .as_array()
            .filter(|a| (1..=16).contains(&a.len()))
        else {
            return Ok(None);
        };
        let logic = logic_program(q, filters.len())?;
        let mut columns = Vec::with_capacity(filters.len());
        for pred in filters {
            let Some(field) = pred[0].as_str() else {
                return Ok(None);
            };
            if !matches!(
                pred[1].as_str(),
                Some("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is")
            ) {
                return Ok(None);
            }
            let field = field.to_lowercase();
            let col = match field.split_once('.') {
                None => field.as_str(),
                Some((prefix, col)) if prefix == alias => col,
                _ => return Ok(None),
            };
            if !tab.schema.fields.contains_key(col) {
                return Ok(None);
            }
            access.read(col)?;
            columns.push((false, col.to_owned()));
        }
        let (col, value) = if logic.is_empty() {
            let Some((pred, (_, col))) = filters.iter().zip(&columns).find(|(p, (_, c))| {
                p[1] == "="
                    && (c == pk || tab.idx.contains_key(c))
                    && exact(tab.schema.fields.get(c), &p[2])
            }) else {
                return Ok(None);
            };
            (col, &pred[2])
        } else if let Some(value) = required_key(&logic, filters, &columns, tab) {
            (pk, value)
        } else {
            return Ok(None);
        };
        self.check_cancel()?;
        let mut candidates = probe(tab, col, value)?;
        let Some(row) = candidates.next().transpose()? else {
            return Ok(Some(V::Array(vec![])));
        };
        if candidates.next().transpose()?.is_some() {
            return Ok(None);
        }
        if !access.visible(&row)
            || !matches_filters(filters.len(), &logic, &mut Vec::new(), |i| {
                let p = &filters[i];
                test(
                    &self.field(&row, &columns[i].1)?,
                    p[1].as_str().unwrap_or(""),
                    &p[2],
                )
            })?
        {
            return Ok(Some(V::Array(vec![])));
        }
        // mutate_set has checked read permissions for the key and all
        // integer additions. A scalar key and 16 integers fit the row budget.
        let mut item = json!({});
        item[pk] = self.field(&row, pk)?;
        for col in add.keys() {
            item[col] = self.field(&row, col)?;
        }
        Ok(Some(V::Array(vec![item])))
    }

    pub fn query(&self, q: &V) -> Result<V> {
        self.query_cached(q, None, None)
    }
    pub fn query_cached(
        &self,
        q: &V,
        cache: Option<&mut PlanCache>,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        self.query_level(q, cache, 0, columns, None)
    }
    pub(crate) fn query_level(
        &self,
        q: &V,
        cache: Option<&mut PlanCache>,
        depth: u8,
        columns: Option<&mut Vec<String>>,
        mut sink: Option<&mut dyn FnMut(V) -> Result<()>>,
    ) -> Result<V> {
        let mut charge = crate::budget::QueryCharge::default();
        charge.resize(&self.s.pool, 1024)?;
        let count = q
            .get("set_count")
            .map(|v| v.as_str().ok_or_else(|| invalid("count alias")))
            .transpose()?;
        if count.is_some()
            && (q["op"] != "select"
                || (q["distinct"] != true && q.get("union").is_none())
                || ["order", "offset", "limit", "stream", "page"]
                    .iter()
                    .any(|k| q.get(k).is_some()))
        {
            fail!("count requires an unpaged distinct or union")
        }
        if q.get("union").is_some() {
            if depth != 0 {
                fail!("nested union")
            }
            return self.union_rows(q);
        }
        let analyze = q["op"] == "explain" && q["analyze"] == true;
        let started = analyze.then(std::time::Instant::now);
        if analyze && q.get("page").is_some() {
            fail!("EXPLAIN ANALYZE does not accept a page")
        }
        let offset = match q.get("offset") {
            None => 0,
            Some(_) if q.get("page").is_some() || q["stream"] == true => {
                fail!("OFFSET cannot be combined with a cursor")
            }
            Some(v) => usize::try_from(v.as_u64().ok_or_else(|| invalid("offset"))?)
                .map_err(|_| invalid("offset"))?,
        };
        let t = self.target(q)?;
        let views = self.view_sources(q)?;
        let (tab, access) = self.source(&views, &t)?;
        let cache = if views.is_empty() { cache } else { None };
        let a = q["alias"]
            .as_str()
            .unwrap_or(t.split('.').next_back().unwrap_or(""));
        let j = &q["join"];
        let graph = join_graph::Graph::bind(self, q, tab, a, access, &views)?;
        let has_join = !j.is_null();
        let mut right_access = crate::security::Access::default();
        let join = if has_join && graph.is_none() {
            let jt = self.target(j)?;
            let (right, permission) = self.source(&views, &jt)?;
            right_access = permission;
            Some(right)
        } else {
            None
        };
        let b = j["alias"]
            .as_str()
            .or_else(|| j["table"].as_str().and_then(|x| x.split('.').next_back()))
            .unwrap_or("");
        let resolve = |field: &str| -> Result<(bool, String)> {
            if let Some(g) = &graph {
                return g.resolve(field);
            }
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
        // Bind aliases, schema and read permissions once per statement,
        // including wide projections repeated for every joined child.
        let single_right = graph.as_ref().is_some_and(join_graph::Graph::single_right);
        let read = |r: &Record, other: Option<&Record>, (right, c): &(bool, String)| -> Result<V> {
            if *right {
                let c = if single_right {
                    c.strip_prefix("1:")
                        .ok_or_else(|| invalid("joined column"))?
                } else {
                    c.as_str()
                };
                match other {
                    Some(x) => self.field(x, c),
                    None => Ok(V::Null),
                }
            } else {
                self.field(r, c)
            }
        };
        let fallback;
        let cols = match q["cols"].as_array() {
            Some(cols) => cols,
            None => {
                fallback = vec![json!({"col":"*","as":"*","fn":""})];
                &fallback
            }
        };
        let mut needed = Vec::new();
        for col in q["cte_columns"].as_array().into_iter().flatten() {
            resolve(col.as_str().ok_or_else(|| invalid("CTE column"))?)?;
        }
        let number = q
            .get("row_number")
            .map(|v| v.as_str().ok_or_else(|| invalid("window alias")))
            .transpose()?;
        if number.is_some() && (q.get("page").is_some() || sink.is_some() || q["stream"] == true) {
            fail!("window requires a buffered query")
        }
        let assign_number = |row: &mut V, n: usize| -> Result<()> {
            if let Some(alias) = number {
                let rank = offset
                    .checked_add(n)
                    .and_then(|i| i.checked_add(1))
                    .ok_or_else(|| invalid("window offset"))?;
                *row.get_mut(alias)
                    .ok_or_else(|| invalid("missing window column"))? = json!(rank);
            }
            Ok(())
        };
        let mut wildcard = false;
        let mut aggregate = false;
        let mut projection: Vec<Projection<'_>> = Vec::with_capacity(cols.len());
        let mut expressions = BTreeMap::new();
        for c in cols {
            let k = text(c, "col")?;
            let f = text(c, "fn")?;
            let alias = text(c, "as")?;
            if !scalar(f)
                && !matches!(
                    f,
                    "" | "count"
                        | "count_distinct"
                        | "has_rows"
                        | "sum_zero"
                        | "sum"
                        | "avg"
                        | "min"
                        | "max"
                        | "bool_and"
                        | "bool_or"
                        | "var_pop"
                        | "stddev_pop"
                )
            {
                fail!("aggregate")
            }
            aggregate |= !f.is_empty() && !scalar(f);
            if f == "has_rows" && k != "*" {
                fail!("HAS_ROWS expects *")
            }
            let source = if f == "expr"
                || (k == "$expr" && matches!(f, "sum" | "avg" | "min" | "max" | "sum_zero"))
            {
                let expression = crate::sql::scalar::Bound::bind(
                    &c["expr"],
                    &mut |field| {
                        let bound = resolve(field)?;
                        needed.push(bound.1.clone());
                        Ok(bound)
                    },
                    0,
                )?;
                expressions.insert(projection.len(), expression);
                None
            } else if k != "*" {
                let source = resolve(k)?;
                needed.push(source.1.clone());
                Some(source)
            } else if f.is_empty() {
                access.projection(&q["select"])?;
                wildcard = true;
                None
            } else if !matches!(f, "count" | "has_rows") {
                fail!("unexpected *")
            } else {
                None
            };
            projection.push((alias, f, source));
        }
        let mut sort_sources = Vec::new();
        if let Some(order) = q["order"].as_array() {
            for term in order {
                let k = term[0].as_str().ok_or_else(|| invalid("order"))?;
                if cols.iter().any(|c| c["as"] == k) {
                    sort_sources.push(None);
                } else if wildcard {
                    access.read(k)?;
                    sort_sources.push(None);
                } else {
                    if aggregate || q["distinct"] == true || q.get("group").is_some() {
                        fail!("order by projected field")
                    }
                    if let Some(names) = q["cte_columns"].as_array()
                        && !names.iter().any(|v| v == k)
                    {
                        fail!("unknown CTE sort column")
                    }
                    let source = resolve(k)?;
                    needed.push(source.1.clone());
                    sort_sources.push(Some(source));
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
        let mut right_bindings = planner::Bindings::default();
        let mut computed_filters = BTreeMap::new();
        let mut filter_columns = Vec::with_capacity(filters.len());
        for (position, pred) in filters.iter_mut().enumerate() {
            if pred[0].is_array() {
                if !matches!(
                    pred[1].as_str(),
                    Some("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is")
                ) {
                    fail!("computed filter requires comparison")
                }
                let expr = crate::sql::scalar::Bound::bind(
                    &q["where"][position][0],
                    &mut |field| {
                        let bound = resolve(field)?;
                        needed.push(bound.1.clone());
                        Ok(bound)
                    },
                    0,
                )?;
                computed_filters.insert(position, expr);
                // No index binding or required key for a computed operand.
                filter_columns.push((false, String::new()));
                continue;
            }
            let f = pred[0].as_str().ok_or_else(|| invalid("filter"))?;
            let (right, c) = resolve(f)?;
            filter_columns.push((right, c.clone()));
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
            if pred[1] == "jsonb_has" {
                if !pred[2].is_string() {
                    fail!("expected JSON key")
                }
                continue;
            }
            if matches!(
                pred[1].as_str(),
                Some("like" | "not like" | "ilike" | "not ilike")
            ) {
                if patterns.len() >= 8 {
                    fail!("too many LIKE patterns")
                }
                patterns.insert(
                    position,
                    like(
                        pred[2]
                            .as_str()
                            .ok_or_else(|| invalid("LIKE expects a text pattern"))?,
                        matches!(pred[1].as_str(), Some("ilike" | "not ilike")),
                    )?,
                );
                continue;
            }
            let membership = pred[1] == "in_select";
            if membership {
                if depth >= 3 {
                    fail!("membership nesting limit")
                }
                if subquery {
                    fail!("one IN subquery per query")
                }
                subquery = true;
                let mut inner = pred[2].clone();
                if inner["op"] != "select"
                    || inner["cols"].as_array().map(Vec::len) != Some(1)
                    || inner["cols"][0]["col"] == "*"
                    || inner.get("page").is_some()
                    || inner.get("stream").is_some()
                    || inner.get("union").is_some()
                {
                    fail!("expected a single projected subquery field")
                }
                let alias = text(&inner["cols"][0], "as")?.to_owned();
                let limit = if inner["limit"].is_null() {
                    65537
                } else {
                    inner["limit"]
                        .as_u64()
                        .ok_or_else(|| invalid("subquery limit"))?
                        .min(65537)
                };
                inner["limit"] = json!(limit);
                inner["result_bytes"] = json!(8 << 20);
                let mut values = vec![];
                if q["op"] == "explain" && !analyze {
                    inner["op"] = json!("explain");
                    inner["analyze"] = json!(false);
                    self.query_level(&inner, None, depth + 1, None, None)?;
                } else {
                    let V::Array(rows) = self.query_level(&inner, None, depth + 1, None, None)?
                    else {
                        fail!("subquery rows")
                    };
                    if rows.len() > 65536 {
                        fail!("IN subquery exceeds 65536 rows")
                    }
                    for mut row in rows {
                        values.push(row[&alias].take())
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
                let ty = if right && let Some(g) = &graph {
                    g.ty(&c)
                } else if right {
                    join.ok_or_else(|| invalid("alias"))?.schema.fields.get(&c)
                } else {
                    tab.schema.fields.get(&c)
                };
                let values = pred
                    .get_mut(2)
                    .and_then(V::as_array_mut)
                    .filter(|v| !v.is_empty() && v.len() <= if membership { 65536 } else { 128 })
                    .ok_or_else(|| invalid("IN requires 1..128 values"))?;
                // In a WHERE conjunction, neither NULL nor UNKNOWN qualifies.
                values.retain(|v| !v.is_null());
                if domain(ty).is_none() || !values.iter().all(|v| exact(ty, v)) {
                    fail!("IN requires exact scalar values matching the column")
                }
                values.sort_unstable_by(cmp);
                values.dedup();
                if self.s.pool.memory.is_some() {
                    let mut size = crate::snapshots::Count::default();
                    serde_json::to_writer(&mut size, &values)?;
                    charge.add(
                        &self.s.pool,
                        size.0 as usize + values.len() * size_of::<V>(),
                    )?;
                }
                if right {
                    right_bindings.lists.insert(c, position);
                } else {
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
            if graph.is_some() {
                continue;
            }
            let (schema, target) = if right {
                (
                    &join.ok_or_else(|| invalid("alias"))?.schema,
                    &mut right_bindings,
                )
            } else {
                (&tab.schema, &mut bindings)
            };
            if pred[1] == "=" {
                let v = &pred[2];
                // Probe only when serialized equality agrees with SQL comparison.
                if exact(schema.fields.get(&c), v) {
                    target.equal.insert(c, v.clone());
                }
            } else if matches!(domain(schema.fields.get(&c)), Some(Domain::Integer))
                && matches!(pred[1].as_str(), Some(">" | ">=" | "<" | "<="))
                && let Some(n) = pred[2].as_i64()
            {
                target.bound(c, pred[1].as_str().unwrap_or_default(), n);
            }
        }
        // A probe that covers only one disjunct can lose valid rows.
        if !logic.is_empty() {
            bindings = planner::Bindings::default();
            right_bindings = planner::Bindings::default();
            if !has_join && let Some(value) = required_key(&logic, &filters, &filter_columns, tab) {
                bindings.equal.insert(tab.schema.pk.clone(), value.clone());
            }
        }
        let mut group = q["group"].as_array().cloned().unwrap_or_default();
        if q["distinct"] == true {
            if wildcard
                || aggregate
                || !group.is_empty()
                || cols.is_empty()
                || cols.iter().any(|c| c["fn"] != "")
            {
                fail!("DISTINCT requires explicit column projections")
            }
            group = cols.iter().map(|c| c["col"].clone()).collect();
        }
        let mut group_columns = Vec::with_capacity(group.len());
        for g in &group {
            let source = resolve(g.as_str().ok_or_else(|| invalid("group"))?)?;
            needed.push(source.1.clone());
            group_columns.push(source);
        }
        let having = match q.get("having") {
            None => &[][..],
            Some(V::Array(terms))
                if (aggregate || !group.is_empty()) && (1..=16).contains(&terms.len()) =>
            {
                terms.as_slice()
            }
            _ => fail!("HAVING requires grouping and 1..16 comparisons"),
        };
        for term in having {
            if term.as_array().map(Vec::len) != Some(3)
                || !cols.iter().any(|c| c["as"] == term[0])
                || !matches!(
                    term[1].as_str(),
                    Some("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=")
                )
                || term[2].is_object()
                || term[2].is_array()
            {
                fail!("expected HAVING comparison on projected alias")
            }
        }
        if aggregate || !group.is_empty() {
            for c in cols {
                if scalar(text(c, "fn")?) {
                    fail!("scalar functions require an ungrouped projection")
                }
                if c["fn"] == "" && !group.contains(&c["col"]) {
                    fail!("ungrouped column")
                }
            }
        }
        let coverable = access.scope.is_none() && !wildcard && !has_join;
        let mut plan = planner::Plan::cached(
            if has_join { None } else { cache },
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
        let mut use_hash = false;
        let mut reversed = false;
        let mut join_cost = None;
        let mut outer_table = tab;
        let mut inner_table = join;
        let mut outer_access = access;
        let mut inner_access = right_access;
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
            {
                if j["left"] != true
                    && access.scope.is_none()
                    && right_access.scope.is_none()
                    && access.full().is_ok()
                    && right_access.full().is_ok()
                {
                    let reverse =
                        planner::Plan::choose(other, &right_bindings, &filters, None, false);
                    let forward_cost = plan.join_cost(other, &second.1);
                    let reverse_cost = reverse.join_cost(tab, &first.1);
                    join_cost = Some(forward_cost.min(reverse_cost));
                    if reverse_cost < forward_cost {
                        reversed = true;
                        outer_table = other;
                        inner_table = Some(tab);
                        outer_access = right_access;
                        inner_access = access;
                        std::mem::swap(&mut first, &mut second);
                        plan = reverse;
                        bindings = right_bindings;
                    }
                }
                let inner = inner_table.ok_or_else(|| invalid("join"))?;
                use_hash = access.scope.is_none()
                    && right_access.scope.is_none()
                    && access.full().is_ok()
                    && right_access.full().is_ok()
                    && plan.hash_join(inner, &second.1);
                if use_hash || inner.schema.pk == second.1 || inner.idx.contains_key(&second.1) {
                    join_key = Some((first.1, second.1));
                }
            }
        }
        let grouped = aggregate || !group.is_empty();
        let existence_only = group.is_empty() && cols.len() == 1 && cols[0]["fn"] == "has_rows";
        let ordered = q["order"].as_array().filter(|v| !v.is_empty());
        let mut order_index = None;
        let mut integer_page = None;
        let mut ranked = None;
        let mut composite = None;
        if let Some(terms) = ordered
            && offset > 0
            && !terms.is_empty()
            && !tab.composites.is_empty()
            && !grouped
            && !has_join
            && !wildcard
            && !logic.contains(&1)
            && access.scope.is_none()
            && access.full().is_ok()
            && self.changes.is_empty()
        {
            let order = terms
                .iter()
                .map(|term| {
                    let mut candidates = cols.iter().filter(|c| c["as"] == term[0]);
                    let c = candidates.next()?;
                    if candidates.next().is_some() || c["fn"] != "" {
                        return None;
                    }
                    Some(resolve(c["col"].as_str()?).ok()?.1)
                })
                .collect::<Option<Vec<_>>>();
            let predicates = filters
                .iter()
                .map(|p| {
                    Some((
                        resolve(p[0].as_str()?).ok()?.1,
                        p[1].as_str()?.to_owned(),
                        p[2].as_i64()?,
                    ))
                })
                .collect::<Option<Vec<_>>>();
            if let (Some(order), Some(predicates)) = (order, predicates) {
                composite = crate::rank::Selection::choose(
                    tab,
                    &order,
                    &terms.iter().map(|t| t[1] == true).collect::<Vec<_>>(),
                    &predicates,
                );
                if composite.is_some() {
                    integer_page = Some(terms[0][1] == true);
                }
            }
        }
        if let Some(terms) = ordered
            && composite.is_none()
            && !views.contains_key(&t)
            && terms.len() == 1
            && !grouped
            && !has_join
            && access.scope.is_none()
            && access.full().is_ok()
            && self.changes.is_empty()
            && (!wildcard || cols.len() == 1 && q.get("select").is_none())
        {
            let mut candidates = cols.iter().filter(|c| c["as"] == terms[0][0]);
            if wildcard && plan.scan() {
                let column = terms[0][0].as_str().ok_or_else(|| invalid("order"))?;
                order_index = self.ordered_index(&t, column.into(), terms[0][1] == true, None)?;
            } else if !wildcard
                && let Some(c) = candidates.next()
                && candidates.next().is_none()
                && c["fn"] == ""
            {
                let column = resolve(text(c, "col")?)?.1;
                // Compute half-open bounds in a wider type so both signed
                // endpoints and inclusive comparisons are representable.
                let primary = column == tab.schema.pk;
                let directory = if primary {
                    tab.rank.as_ref()
                } else {
                    tab.secondary_ranks.get(&column)
                };
                let mut bounds = (i64::MIN as i128, i64::MAX as i128 + 1);
                if offset > 0
                    && let Some(rank) = directory
                    && !logic.contains(&1)
                    && filters.iter().all(|p| {
                        let Some(n) = p[2].as_i64().map(i128::from) else {
                            return false;
                        };
                        if !p[0]
                            .as_str()
                            .and_then(|f| resolve(f).ok())
                            .is_some_and(|(_, c)| c == column)
                        {
                            return false;
                        }
                        match p[1].as_str() {
                            Some(">") => bounds.0 = bounds.0.max(n + 1),
                            Some(">=") => bounds.0 = bounds.0.max(n),
                            Some("<") => bounds.1 = bounds.1.min(n),
                            Some("<=") => bounds.1 = bounds.1.min(n + 1),
                            Some("=") => {
                                bounds.0 = bounds.0.max(n);
                                bounds.1 = bounds.1.min(n + 1);
                            }
                            _ => return false,
                        }
                        true
                    })
                {
                    let source = if primary {
                        &tab.rows
                    } else {
                        tab.idx
                            .get(&column)
                            .ok_or_else(|| invalid("missing ranked index"))?
                    };
                    ranked = Some((rank, source, column, bounds));
                    integer_page = Some(terms[0][1] == true);
                } else if plan.scan()
                    && offset > 0
                    && filters.is_empty()
                    && column == tab.schema.pk
                    && !tab.schema.collection
                    && matches!(
                        domain(tab.schema.fields.get(&column)),
                        Some(Domain::Integer)
                    )
                {
                    integer_page = Some(terms[0][1] == true);
                } else if plan.scan() {
                    order_index =
                        self.ordered_index(&t, column, terms[0][1] == true, Some(&needed))?;
                }
            }
        }
        if order_index
            .as_ref()
            .is_some_and(|i| i.compact && !i.covering && !filters.is_empty())
        {
            order_index = None;
        }
        let compact = order_index
            .as_ref()
            .filter(|i| i.compact)
            .map(|i| (i.column.clone(), i.covering));
        let indexed = integer_page.is_some() || order_index.is_some() && compact.is_none();
        // A workflow link may be found from either endpoint. Probe every
        // membership arm or none, then recheck the complete expression.
        // Ordered primary keys preserve scan order and remove duplicate hits.
        let union_keys = if !has_join
            && !indexed
            && compact.is_none()
            && q.get("page").is_none()
            && q["stream"] != true
            && !tab.schema.collection
            && access.scope.is_none()
            && access.full().is_ok()
            && (2..=8).contains(&filters.len())
            && !logic.contains(&2)
            && logic.contains(&1)
            && filters.iter().all(|p| p[1] == "in")
        {
            let mut keys = std::collections::BTreeSet::new();
            let mut budget = 1usize << 20;
            'probe: {
                for p in &filters {
                    let (_, c) = resolve(p[0].as_str().ok_or_else(|| invalid("column"))?)?;
                    if !tab.idx.contains_key(&c) || c == tab.schema.pk {
                        break 'probe None;
                    }
                    for v in p[2].as_array().ok_or_else(|| invalid("list"))? {
                        self.check_cancel()?;
                        for item in tab.lookup(&c, v)? {
                            let pk = item?;
                            if keys.len() >= 4096 || pk.len() + 64 > budget {
                                break 'probe None;
                            }
                            budget -= pk.len() + 64;
                            keys.insert(pk);
                        }
                    }
                }
                charge.add(&self.s.pool, (1usize << 20) - budget)?;
                Some(keys)
            }
        } else {
            None
        };
        let mut report = V::Null;
        if q["op"] == "explain" {
            let mut description = plan.describe(self.user().admin && !self.agent);
            if !views.is_empty() {
                description["views"] = json!(views.keys().collect::<Vec<_>>());
            }
            if union_keys.is_some() {
                description["method"] = json!("index_union");
            }
            if self.user().admin && !self.agent {
                description["statistics_available"] = json!(outer_table.stats().is_some());
                if let Some(cost) = join_cost {
                    description["join_cost"] = json!(cost);
                }
            }
            description["join"] = json!(join.is_some());
            if join.is_some() {
                description["join_outer"] = json!(if reversed { b } else { a });
                description["join_method"] = json!(if use_hash {
                    "hash"
                } else if join_key.is_some() {
                    "indexed"
                } else {
                    "nested"
                });
            }
            description["join_access"] =
                json!(join.map(|_| join_key.as_ref().map_or("scan", |(_, c)| c.as_str())));
            description["group"] = json!(group);
            if let Some(index) = &order_index {
                description["sort"] = json!(if index.compact {
                    "index_merge"
                } else {
                    "index"
                });
                description["order_index"] = json!(index.column);
                description["covering"] = json!(index.covering);
                description["method"] = json!("ordered_index");
                description["access"] = json!(index.column);
            } else if let Some(index) = &composite {
                description["sort"] = json!("composite_rank");
                description["method"] = json!("ordered_index");
                description["access"] = json!(index.column);
                description["rank_filtered"] = json!(!filters.is_empty());
            } else if integer_page.is_some() {
                description["sort"] = json!(if ranked
                    .as_ref()
                    .is_some_and(|(_, _, c, _)| c != &tab.schema.pk)
                {
                    "secondary_rank"
                } else if tab.rank.is_some() {
                    "persistent_rank"
                } else if tab.rows.len() > 65536 {
                    "integer_rank_page"
                } else {
                    "integer_page"
                });
                description["access"] =
                    json!(ranked.as_ref().map_or(&tab.schema.pk, |(_, _, c, _)| c));
                description["rank_filtered"] = json!(ranked.is_some() && !filters.is_empty());
            } else if ordered.is_some() {
                description["sort"] = json!("merge");
            }
            description["subquery"] = json!(subquery);
            if let Some(g) = &graph {
                g.describe(&mut description, self.user().admin && !self.agent);
            }
            if !analyze {
                return Ok(description);
            }
            report = description;
        }
        let stream = q["stream"] == true;
        let budget = result_budget(q, stream)?;
        let restart = stream && !indexed && (grouped || ordered.is_some() || has_join);
        let paged = restart
            || (stream && indexed)
            || q.get("page").is_some()
                && !aggregate
                && group.is_empty()
                && !has_join
                && q["order"].as_array().is_none_or(Vec::is_empty);
        if stream && (!paged || !self.pinned() || !self.changes.is_empty()) {
            fail!("streaming requires a read-only transaction")
        }
        let materialize = grouped || ordered.is_some() && !indexed || stream && graph.is_some();
        let mut page_size = 0;
        let mut consumed = 0;
        // Keep normal binding, permission, plan and output handling. Only
        // replace accumulation for eligible unscoped scans.
        let column_result = if !paged
            && !has_join
            && plan.scan()
            && union_keys.is_none()
            && access.scope.is_none()
            && aggregate
            && logic.is_empty()
        {
            scan::aggregate(
                self,
                tab,
                scan::Inputs {
                    filters: &filters,
                    fields: &filter_columns,
                    predicates: &computed_filters,
                    projection: &projection,
                    expressions: &expressions,
                    keys: &group_columns,
                    full_read: access.full().is_ok(),
                    top: if having.is_empty() {
                        ordered.map(Vec::as_slice).zip(
                            q["limit"]
                                .as_u64()
                                .and_then(|n| usize::try_from(n).ok()?.checked_add(offset)),
                        )
                    } else {
                        None
                    },
                },
            )?
        } else {
            None
        };
        let mut rows: Records<'_> = if column_result.is_some() {
            Box::new(std::iter::empty())
        } else if paged {
            access.read(&tab.schema.pk)?;
            let p = &q["page"];
            page_size = p["size"]
                .as_u64()
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| invalid("Choose a page size from 1 to 1000 rows"))?
                as usize;
            if p["cursor"].is_null() {
                if let Some(index) = order_index {
                    index.open(tab, None)?
                } else if restart {
                    plan.open(outer_table, &bindings)?
                } else {
                    Box::new(tab.rows.values())
                }
            } else {
                let cursor = &p["cursor"];
                consumed = cursor["read"]
                    .as_u64()
                    .filter(|n| {
                        if restart && has_join {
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
                if let Some(index) = order_index {
                    index.open(tab, Some(after.into()))?
                } else if restart {
                    plan.open(outer_table, &bindings)?
                } else {
                    Box::new(tab.rows.after(after))
                }
            }
        } else if let Some(desc) = integer_page {
            let limit =
                q["limit"]
                    .as_u64()
                    .unwrap_or(1000)
                    .min(if depth > 0 { 65537 } else { 10000 }) as usize;
            let page = if let Some(index) = composite {
                Some(index.page(offset, limit, || self.check_cancel())?)
            } else if let Some((rank, source, _, bounds)) = ranked {
                Some(rank.page(source, offset, limit, desc, bounds, || self.check_cancel())?)
            } else {
                None
            };
            if let Some(page) = page {
                Box::new(page.into_iter().map(move |entry| {
                    let pk = entry.split_once('\0').map_or(entry.as_str(), |v| v.1);
                    tab.rows
                        .get(pk)?
                        .ok_or_else(|| invalid("missing ranked row"))
                }))
            } else {
                self.integer_page(tab, offset, limit, desc)?
            }
        } else if let Some(index) = order_index {
            index.open(tab, None)?
        } else if let Some(keys) = union_keys {
            Box::new(keys.into_iter().map(|pk| {
                tab.rows
                    .get(&pk)?
                    .ok_or_else(|| invalid("missing index row"))
            }))
        } else {
            plan.open(outer_table, &bindings)?
        };
        let distinct_at = cols.iter().position(|c| c["fn"] == "count_distinct");
        if distinct_at.is_some() && cols.iter().filter(|c| c["fn"] != "").count() != 1 {
            fail!("COUNT(DISTINCT) requires a single aggregate")
        }
        let mut distinct_pairs = window::Sorter::new(vec![false, false]);
        let mut groups = window::Groups::default();
        // Keep shared-memory accounting on the existing charged path.
        let mut integers = if expressions.is_empty() && !has_join && self.s.pool.memory.is_none() {
            window::IntegerGroups::bind(tab, &group_columns, &projection)
        } else {
            None
        };
        let mut global = if grouped && group.is_empty() {
            vec![(V::Null, 0); cols.len()]
        } else {
            vec![]
        };
        let mut sorted = window::Ordered::new(ordered.map_or(&[][..], Vec::as_slice), having);
        if ordered.is_some() {
            sorted.sorter.top = q["limit"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok()?.checked_add(offset))
                .filter(|n| *n <= 1024);
        }
        // Wide, already ordered projections (including EF aliases) can
        // clone one key layout and fill it in ordinal order. Keep the
        // general reader for paths, expressions, and charged queries.
        let mut wide = if projection.len() >= 8
            && self.s.pool.memory.is_none()
            && projection.windows(2).all(|p| p[0].0 < p[1].0)
            && projection.iter().all(|(_, f, source)| {
                f.is_empty()
                    && source.as_ref().is_some_and(|(_, c)| {
                        !c.contains('.')
                            && c.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase())
                    })
            }) {
            let mut shape = serde_json::Map::new();
            let mut fields = Vec::with_capacity(projection.len());
            for (alias, _, source) in &projection {
                shape.insert((*alias).to_owned(), V::Null);
                let (right, c) = source.as_ref().expect("plain projection");
                let name = if *right && single_right {
                    c.strip_prefix("1:")
                        .ok_or_else(|| invalid("joined column"))?
                } else {
                    c.as_str()
                };
                fields.push((*right, name, usize::MAX));
            }
            Some((shape, fields))
        } else {
            None
        };
        // Only a negotiated, top-level join can return positional rows.
        // ORDER BY still sees hidden keys. Charge the exact object size
        // (encoded names and colons) against both sort and result limits.
        let positional = columns.filter(|_| {
            wide.is_some()
                && has_join
                && !grouped
                && !paged
                && !stream
                && compact.is_none()
                && number.is_none()
                && count.is_none()
                && having.is_empty()
                && q["op"] == "select"
                && q["distinct"] != true
                && depth == 0
                && sink.is_none()
        });
        let mut names_size = 0;
        if positional.is_some() {
            for (name, _, _) in &projection {
                names_size += serde_json::to_string(name)?.len() + 1;
            }
            sorted.sorter.names_size = names_size;
            sorted.positions = ordered
                .into_iter()
                .flatten()
                .map(|term| projection.iter().position(|(name, _, _)| term[0] == *name))
                .collect();
        }
        let mut output = vec![];
        let mut work = 0;
        let max = if stream || sink.is_some() {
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
                .min(if depth > 0 { 65537 } else { 10000 }) as usize
        };
        let unordered = !materialize;
        let max = max.saturating_sub(consumed);
        let mut skip = if integer_page.is_some() {
            0
        } else if restart && !materialize {
            consumed
        } else {
            offset
        };
        let mut identity = String::new();
        let mut cached = None;
        if stream && materialize {
            let mut bound = q.clone();
            bound
                .as_object_mut()
                .ok_or_else(|| invalid("query"))?
                .remove("page");
            identity = crate::storage::digest(&serde_json::to_vec(&(&self.db, &bound))?);
            let pin = self.pin.as_ref().ok_or_else(|| invalid("snapshot"))?;
            let mut slot = pin.sorted.lock().map_err(|_| crate::Error::Unknown)?;
            if consumed > 0 {
                if q["page"]["cursor"]["after"] != identity {
                    fail!("invalid sorted cursor")
                }
                cached = slot
                    .take()
                    .filter(|c| c.position == consumed && c.identity == identity);
                if cached.is_some() {
                    rows = Box::new(std::iter::empty());
                }
            } else {
                slot.take();
            }
        }
        let mut more = false;
        let mut last = None;
        let mut result_bytes = 2usize;
        let overflow = |bytes: usize, count: usize| {
            invalid(&format!(
                "Result exceeds {budget} bytes. Try LIMIT {} or select fewer columns. For a full table use Export NDJSON.",
                (budget.saturating_mul(count) / bytes.max(1)).max(1)
            ))
        };
        let hash = if use_hash && cached.is_none() {
            let (_, col) = join_key.as_ref().ok_or_else(|| invalid("hash key"))?;
            let hash = hash_join(self, inner_table.ok_or_else(|| invalid("hash table"))?, col)?;
            if hash.is_none() {
                join_key = None;
                if analyze {
                    report["join_method"] = json!("nested");
                    report["join_access"] = json!("scan");
                }
            }
            hash
        } else {
            None
        };
        let mut visited = 0usize;
        if let Some(result) = column_result {
            match result {
                scan::Output::Global(state) => global = state,
                scan::Output::Groups(states) => {
                    for state in states.into_values() {
                        sorted.push(self, window::grouped_row(cols, &state)?)?;
                    }
                }
            }
            visited = tab.rows.len();
            if analyze {
                report["column_scan"] = json!(true);
            }
        }
        let pairs: join_graph::Pairs<'_> = if let Some(g) = &graph
            && cached.is_none()
        {
            g.rows(&needed)?
        } else {
            Box::new(rows.map(|r| Ok((r?, None))))
        };
        let mut emitted = 0;
        'scan: for pair in pairs {
            self.check_cancel()?;
            if unordered && output.len() + emitted >= max {
                break;
            }
            let (base, mut extra) = pair?;
            let r = base.as_ref();
            visited += 1;
            if !outer_access.visible(r) {
                continue;
            }
            // Stream the inner side. A broad join cannot pin all matching pages.
            let mut inner: Option<Records<'_>> = match (inner_table, &join_key) {
                (Some(other), Some((outer, col))) => {
                    let v = self.field(r, outer)?;
                    Some(if v.is_null() {
                        Box::new(std::iter::empty())
                    } else if exact(other.schema.fields.get(col), &v) {
                        if let Some(keys) = &hash {
                            let matches = keys.keys.get(&v.to_string()).into_iter().flatten();
                            Box::new(matches.map(move |pk| {
                                other
                                    .rows
                                    .get(pk)?
                                    .ok_or_else(|| invalid("missing hash match"))
                            })) as Records<'_>
                        } else {
                            probe(other, col, &v)?
                        }
                    } else {
                        Box::new(other.rows.values())
                    })
                }
                (Some(other), None) => Some(Box::new(other.rows.values())),
                (None, _) => None,
            };
            let mut matched = false;
            'outer: loop {
                let other = if let Some(record) = extra.take() {
                    Some(record)
                } else if let Some(row) = inner.as_mut().and_then(Iterator::next) {
                    work += 1;
                    if work % 64 == 0 {
                        self.check_cancel()?;
                    }
                    if work > 1000000 {
                        fail!("join budget")
                    }
                    let row = row?;
                    if !inner_access.visible(&row) {
                        continue;
                    }
                    let (l, rhs): (&Record, &Record) = if reversed { (&row, r) } else { (r, &row) };
                    if !test(
                        &read(l, Some(rhs), &resolve(text(j, "a")?)?)?,
                        "=",
                        &read(l, Some(rhs), &resolve(text(j, "b")?)?)?,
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
                let (r, o) = if reversed {
                    (
                        other.as_deref().ok_or_else(|| invalid("join row"))?,
                        Some(r),
                    )
                } else {
                    (r, other.as_deref())
                };
                let evaluate = |i: usize| -> Result<bool> {
                    let p = &filters[i];
                    let value = if let Some(expr) = computed_filters.get(&i) {
                        expr.eval(&|field| read(r, o, field))?
                    } else {
                        read(r, o, &filter_columns[i])?
                    };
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
                        return Ok(value.as_str().is_some_and(|v| {
                            pattern.is_match(v) == matches!(p[1].as_str(), Some("like" | "ilike"))
                        }));
                    }
                    test(&value, p[1].as_str().unwrap_or(""), &p[2])
                };
                if !matches_filters(filters.len(), &logic, &mut stack, evaluate)? {
                    continue 'outer;
                }
                if aggregate || !group.is_empty() {
                    if let Some(fast) = &mut integers {
                        if fast.push(r)? {
                            continue 'outer;
                        }
                        if let Some(prefix) = integers.take() {
                            prefix.transfer(&mut groups)?;
                        }
                    }
                    let k = group_columns
                        .iter()
                        .map(|g| read(r, o, g))
                        .collect::<Result<Vec<_>>>()?;
                    let mut values = Vec::with_capacity(cols.len());
                    for (i, (_, _, source)) in projection.iter().enumerate() {
                        values.push(if let Some(bound) = source {
                            read(r, o, bound)?
                        } else if let Some(expr) = expressions.get(&i) {
                            expr.eval(&|field| read(r, o, field))?
                        } else {
                            json!(1)
                        });
                    }
                    if let Some(i) = distinct_at {
                        distinct_pairs.push(
                            self,
                            vec![
                                V::String(serde_json::to_string(&k)?),
                                V::String(serde_json::to_string(&values[i])?),
                            ],
                            V::Array(values),
                        )?;
                    } else if group.is_empty() {
                        window::accumulate(&mut global, cols, V::Array(values))?;
                        if existence_only {
                            break 'scan;
                        }
                    } else {
                        groups.push(self, cols, serde_json::to_string(&k)?, V::Array(values))?;
                    }
                } else {
                    if !materialize && skip > 0 {
                        skip -= 1;
                        continue 'outer;
                    }
                    if paged && output.len() == page_size {
                        more = true;
                        break 'scan;
                    }
                    if let Some((col, _)) = &compact {
                        let pk = tuple(&tab.schema.pk, |c| r.get(c))
                            .ok_or_else(|| invalid("sort key"))?;
                        sorted.sorter.push(self, vec![self.field(r, col)?], pk)?;
                        continue 'outer;
                    }
                    let mut row = if let Some((shape, fields)) = &mut wide {
                        let cell = |(right, name, slot): &mut (bool, &str, usize)| -> Result<V> {
                            let record = if *right { o } else { Some(r) };
                            match record.and_then(|src| src.get_with_hint(name, slot)) {
                                Some(v) if v.is_object() => crate::model::expand_charged(
                                    &self.dir,
                                    v,
                                    Some(&self.s.pool.transient),
                                ),
                                Some(v) => Ok(v.clone()),
                                None => Ok(V::Null),
                            }
                        };
                        if positional.is_some() {
                            let mut values = Vec::with_capacity(fields.len());
                            for field in fields {
                                values.push(cell(field)?);
                            }
                            V::Array(values)
                        } else {
                            let mut values = shape.clone();
                            for (dst, field) in values.values_mut().zip(fields) {
                                *dst = cell(field)?;
                            }
                            V::Object(values)
                        }
                    } else {
                        let mut row = json!({});
                        for (i, (alias, fun, source)) in projection.iter().enumerate() {
                            if let Some(bound) = source {
                                row[*alias] = project_value(fun, read(r, o, bound)?)?
                            } else if let Some(expr) = expressions.get(&i) {
                                row[*alias] = expr.eval(&|field| read(r, o, field))?;
                            } else {
                                row = access.project(self, r, &q["select"])?;
                                if views.contains_key(&t) {
                                    row.as_object_mut().unwrap().remove(crate::views::ORDINAL);
                                }
                            }
                        }
                        row
                    };
                    if !has_join
                        && self.s.pool.layout == crate::RowLayout::Adaptive
                        && let Some(pk) = tuple(&tab.schema.pk, |c| r.get(c))
                        && let Ok(id) = key(&pk)
                    {
                        self.s.pool.samples.observe(&t, &id, r, |name| {
                            cols.iter().any(|c| {
                                let col = c["col"].as_str().unwrap_or_default();
                                if col == "*" {
                                    row.get(name).is_some()
                                } else {
                                    col.rsplit('.').next() == Some(name)
                                }
                            })
                        });
                    }
                    if materialize {
                        sorted.push_with(self, row, |i| {
                            let field = sort_sources[i]
                                .as_ref()
                                .ok_or_else(|| invalid("order by projected field"))?;
                            read(r, o, field)
                        })?;
                        continue 'outer;
                    }
                    assign_number(&mut row, output.len())?;
                    if let Some(emit) = sink.as_mut() {
                        emit(row)?;
                        emitted += 1;
                        if emitted == max {
                            break 'scan;
                        }
                        continue 'outer;
                    }
                    let size = names_size + result_size(&row)? + usize::from(!output.is_empty());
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
                    charge.add(&self.s.pool, size + size_of::<V>())?;
                    charge.output(&self.s.pool, &row)?;
                    output.push(row);
                    if unordered && output.len() >= max {
                        break 'scan;
                    }
                }
            }
        }
        let mut spills = 0;
        if materialize {
            let mut cursor = if let Some(cursor) = cached {
                cursor
            } else {
                if distinct_at.is_some() {
                    spills += distinct_pairs.spills;
                    let mut cursor = distinct_pairs.finish(self)?;
                    let mut prev = Vec::new();
                    while let Some((keys, row)) = cursor.next()? {
                        self.check_cancel()?;
                        if keys == prev {
                            continue;
                        }
                        if group.is_empty() {
                            window::accumulate(&mut global, cols, row)?;
                        } else {
                            groups.push(
                                self,
                                cols,
                                keys[0]
                                    .as_str()
                                    .ok_or_else(|| invalid("group key"))?
                                    .to_owned(),
                                row,
                            )?;
                        }
                        prev = keys;
                    }
                }
                if grouped {
                    if group.is_empty() {
                        sorted.push(self, window::grouped_row(cols, &global)?)?;
                    } else {
                        if let Some(fast) = integers {
                            fast.transfer(&mut groups)?;
                        }
                        spills += groups.finish(self, cols, &mut sorted)?;
                    }
                }
                spills += sorted.sorter.spills;
                let mut cursor = sorted.sorter.finish(self)?;
                cursor.identity = identity.clone();
                while cursor.position < consumed {
                    self.check_cancel()?;
                    cursor
                        .next()?
                        .ok_or_else(|| invalid("sorted cursor position"))?;
                    cursor.position += 1;
                }
                cursor
            };
            if let Some(alias) = count {
                let mut n = 0u64;
                while cursor.next()?.is_some() {
                    self.check_cancel()?;
                    n += 1;
                }
                return Ok(json!([{(alias):n}]));
            }
            while output.len() + emitted < max {
                self.check_cancel()?;
                let Some(mut entry) = cursor.next()? else {
                    break;
                };
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let mut projected = if let Some((col, cover)) = &compact {
                    let pk = key(&entry.1)?;
                    let record = if *cover {
                        let value = entry.0.first().ok_or_else(|| invalid("sort entry"))?;
                        covered_record(
                            tab,
                            &Record::from(Row::from([(col.clone(), value.clone())])),
                            &pk,
                        )?
                    } else {
                        tab.rows
                            .get(&pk)?
                            .ok_or_else(|| invalid("missing sorted row"))?
                    };
                    if wildcard {
                        Some(access.project(self, &record, &q["select"])?)
                    } else {
                        let mut row = json!({});
                        for (i, (alias, fun, source)) in projection.iter().enumerate() {
                            if let Some(expr) = expressions.get(&i) {
                                row[*alias] = expr.eval(&|field| read(&record, None, field))?;
                                continue;
                            }
                            let bound = source
                                .as_ref()
                                .ok_or_else(|| invalid("sorted projection"))?;
                            row[*alias] = project_value(fun, read(&record, None, bound)?)?;
                        }
                        Some(row)
                    }
                } else {
                    None
                };
                assign_number(projected.as_mut().unwrap_or(&mut entry.1), output.len())?;
                if let Some(emit) = sink.as_mut() {
                    emit(projected.unwrap_or(entry.1))?;
                    emitted += 1;
                    continue;
                }
                let size = names_size
                    + result_size(projected.as_ref().unwrap_or(&entry.1))?
                    + usize::from(!output.is_empty());
                if stream
                    && (output.len() == page_size
                        || result_bytes + size > budget && !output.is_empty())
                {
                    cursor.put_back(entry);
                    more = true;
                    last = Some(identity);
                    let pin = self.pin.as_ref().ok_or_else(|| invalid("snapshot"))?;
                    *pin.sorted.lock().map_err(|_| crate::Error::Unknown)? = Some(cursor);
                    break;
                }
                if result_bytes + size > budget {
                    return Err(overflow(result_bytes + size, output.len() + 1));
                }
                result_bytes += size;
                charge.add(&self.s.pool, size + size_of::<V>())?;
                let result = projected.unwrap_or(entry.1);
                charge.output(&self.s.pool, &result)?;
                output.push(result);
                cursor.position += 1;
            }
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
        output.truncate(max);
        if let Some(start) = started {
            report["actual_rows"] = json!(output.len());
            if self.user().admin && !self.agent {
                report["elapsed_us"] = json!(start.elapsed().as_micros());
                report["visited"] = json!(visited);
                report["spill_runs"] = json!(spills);
                report["join_candidates"] = json!(work);
                if let Some(g) = &graph {
                    g.actual(&mut report);
                }
            }
            return Ok(report);
        }
        if !output.is_empty()
            && let Some(names) = positional
        {
            names.extend(projection.iter().map(|(name, _, _)| (*name).to_owned()));
        }
        Ok(V::Array(output))
    }
}

// Measure a positional projection without running a serializer for every
// scalar. Nested data and strings needing escapes keep serde's exact rules.
fn array_size(values: &[V]) -> Result<usize> {
    let mut bytes = 2 + values.len().saturating_sub(1);
    for v in values {
        bytes += match v {
            V::Null | V::Bool(true) => 4,
            V::Bool(false) => 5,
            V::Number(n) => n.as_str().len(),
            V::String(s) if !s.bytes().any(|b| b < 32 || b == b'"' || b == b'\\') => s.len() + 2,
            _ => encoded_size(v)?,
        };
    }
    Ok(bytes)
}

#[test]
fn positional_result_budget_matches_named_rows() {
    let cells = json!([null,true,false,-32,1.25,9007199254740993_i64,"Rīga ✓", "a\n\"\\\u{1}", [1,2], {"a":"b"}]);
    let mut object = json!({});
    let mut overhead = 0;
    for (i, v) in cells.as_array().unwrap().iter().enumerate() {
        let name = format!("p\"\n{i}");
        overhead += serde_json::to_string(&name).unwrap().len() + 1;
        object[name] = v.clone();
    }
    assert_eq!(
        result_size(&cells).unwrap() + overhead,
        serde_json::to_vec(&object).unwrap().len()
    );
    assert_eq!(array_size(&[]).unwrap(), 2);
}

fn result_size(row: &V) -> Result<usize> {
    match row {
        V::Array(values) => array_size(values),
        _ => encoded_size(row),
    }
}

pub(crate) fn encoded_size(row: &V) -> Result<usize> {
    let mut size = crate::snapshots::Count::default();
    serde_json::to_writer(&mut size, row)?;
    Ok(size.0 as usize)
}

fn result_budget(q: &V, stream: bool) -> Result<usize> {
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

    let budget = match q.get("result_bytes") {
        None => ceiling,
        Some(n) => {
            n.as_u64()
                .filter(|n| (1024..=67108864).contains(n))
                .ok_or_else(|| invalid("result_bytes must be 1024..67108864"))? as usize
        }
    }
    .min(ceiling)
    .min(if stream { 3 << 20 } else { usize::MAX });
    Ok(budget)
}

impl Txn {
    fn union_rows(&self, q: &V) -> Result<V> {
        let mut charge = crate::budget::QueryCharge::default();
        charge.resize(&self.s.pool, 1024)?;
        let mut left = q.clone();
        let right = left["union"].take();
        let object = left.as_object_mut().ok_or_else(|| invalid("union"))?;
        for key in [
            "union",
            "union_all",
            "set_op",
            "order",
            "offset",
            "limit",
            "set_count",
        ] {
            object.remove(key);
        }
        let mut names = Vec::new();
        let mut types = Vec::new();
        let kind = q.get("set_op").map_or(Some("union"), V::as_str);
        let all = q["union_all"] == true;
        if !matches!(kind, Some("union" | "intersect" | "except")) || all && kind != Some("union") {
            fail!("unsupported set operation")
        }
        let mut sets = window::Sorter::new(vec![false]);
        let mut count = 0usize;
        let order = q["order"].as_array().map_or(&[][..], Vec::as_slice);
        if order.len() > 16 {
            fail!("union order limit")
        }
        let mut out = window::Ordered::new(order, &[]);
        let budget = result_budget(q, false)?;
        for (index, branch) in [left, right].into_iter().enumerate() {
            if branch["op"] != "select"
                || [
                    "page",
                    "stream",
                    "order",
                    "offset",
                    "limit",
                    "union",
                    "set_count",
                    "group",
                    "having",
                    "join",
                ]
                .iter()
                .any(|k| branch.get(k).is_some())
            {
                fail!("UNION requires two simple selects")
            }
            let table = self.target(&branch)?;
            let views = self.view_sources(&json!({"op":"explain","table":table}))?;
            let (tab, access) = self.source(&views, &table)?;
            let schema = &tab.schema;
            let mut aliases = Vec::new();
            let mut kinds = Vec::new();
            for c in branch["cols"]
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| invalid("union columns"))?
            {
                let field = text(c, "col")?.rsplit('.').next().unwrap_or_default();
                access.read(field)?;
                let alias = text(c, "as")?.to_owned();
                if c["fn"] != ""
                    || aliases.len() >= 256
                    || alias.len() > 256
                    || aliases.contains(&alias)
                {
                    fail!("expected distinct column names")
                }
                aliases.push(alias);
                kinds.push(
                    schema
                        .fields
                        .get(field)
                        .ok_or_else(|| invalid("expected typed union column"))?
                        .clone(),
                );
            }
            if index == 0 {
                names = aliases.clone();
                types = kinds;
            } else if types != kinds {
                fail!("union types or width differ")
            }
            if order
                .iter()
                .any(|term| !names.iter().any(|n| term[0] == *n))
            {
                fail!("order by union output alias")
            }
            self.query_level(
                &branch,
                None,
                0,
                None,
                Some(&mut |mut row| {
                    self.check_cancel()?;
                    let mut mapped = json!({});
                    for (name, alias) in names.iter().zip(&aliases) {
                        mapped[name] = row[alias].take();
                    }
                    if all {
                        count += 1;
                        if q.get("set_count").is_none() {
                            out.push(self, mapped)?;
                        }
                    } else {
                        sets.push(
                            self,
                            vec![V::String(serde_json::to_string(&mapped)?)],
                            json!(1u8 << index),
                        )?;
                    }
                    Ok(())
                }),
            )?;
        }
        if !all {
            // Merge equal projected rows, retaining one membership bit per input.
            let mut cursor = sets.finish(self)?;
            let mut previous: Option<String> = None;
            let mut mask = 0;
            let mut flush = |key: &str, bits: u64| -> Result<()> {
                if kind == Some("union")
                    || kind == Some("intersect") && bits == 3
                    || kind == Some("except") && bits == 1
                {
                    count += 1;
                    if q.get("set_count").is_none() {
                        out.push(self, serde_json::from_str(key)?)?;
                    }
                }
                Ok(())
            };
            while let Some((mut keys, side)) = cursor.next()? {
                self.check_cancel()?;
                let Some(V::String(key)) = keys.pop() else {
                    fail!("set key")
                };
                if let Some(old) = previous.as_ref()
                    && old != &key
                {
                    flush(old, mask)?;
                    mask = 0;
                }
                previous = Some(key);
                mask |= side.as_u64().ok_or_else(|| invalid("set side"))?;
            }
            if let Some(key) = previous {
                flush(&key, mask)?;
            }
        }
        if let Some(alias) = q["set_count"].as_str() {
            return Ok(json!([{(alias):count}]));
        }
        let number = |key: &str, default: u64| {
            q.get(key)
                .map_or(Ok(default), |v| v.as_u64().ok_or_else(|| invalid(key)))
        };
        let mut skip = number("offset", 0)?;
        let limit = number("limit", 1000)?.min(10000) as usize;
        let mut cursor = out.sorter.finish(self)?;
        let mut result = Vec::new();
        let mut remaining = crate::commit::JsonBudget(budget.saturating_sub(2));
        while result.len() < limit {
            self.check_cancel()?;
            let Some((_, row)) = cursor.next()? else {
                break;
            };
            if skip > 0 {
                skip -= 1;
                continue;
            }
            serde_json::to_writer(&mut remaining, &row)
                .map_err(|_| invalid("union result byte budget"))?;
            if !result.is_empty() {
                remaining.0 = remaining
                    .0
                    .checked_sub(1)
                    .ok_or_else(|| invalid("union result byte budget"))?;
            }
            charge.resize(
                &self.s.pool,
                1024 + budget - remaining.0 + (result.len() + 1) * size_of::<V>(),
            )?;
            charge.output(&self.s.pool, &row)?;
            result.push(row);
        }
        Ok(V::Array(result))
    }
}

use crate::{Result, engine::Txn, fail, model::*};
use rust_decimal::Decimal;
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc};

type Records<'a> = Box<dyn Iterator<Item = Result<Arc<Record>>> + 'a>;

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
    equality: &BTreeMap<String, &V>,
) -> Result<Records<'a>> {
    let keys = tab.lookup(columns, value)?;
    let mut bound = Row::new();
    for col in columns.split(',') {
        let v = equality
            .get(col)
            .ok_or_else(|| invalid("missing index binding"))?;
        bound.insert(col.into(), (*v).clone());
    }
    let template = Record::from(bound);
    Ok(Box::new(keys.map(move |key| {
        let id: V = serde_json::from_str(&key?)?;
        let delta = Row::from([(tab.schema.pk.clone(), id)]);
        Ok(Arc::new(Record::patch(Some(&template), &delta)))
    })))
}

fn cmp(a: &V, b: &V) -> std::cmp::Ordering {
    if a.is_number()
        && b.is_number()
        && let (Some(x), Some(y)) = (dec(a), dec(b))
    {
        return x.cmp(&y);
    }
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return x.cmp(y);
    }
    a.to_string().cmp(&b.to_string())
}
fn test(a: &V, op: &str, b: &V) -> Result<bool> {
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
            if !matches!(f, "" | "count" | "sum" | "avg" | "min" | "max") {
                fail!("aggregate")
            }
            aggregate |= !f.is_empty();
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
        let mut equality = BTreeMap::new();
        let mut multi = None;
        for (position, pred) in filters.iter_mut().enumerate() {
            let f = pred[0].as_str().ok_or_else(|| invalid("filter"))?;
            let (right, c) = resolve(f)?;
            needed.push(c.clone());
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
                if !right && (c == tab.schema.pk || (multi.is_none() && tab.idx.contains_key(&c))) {
                    multi = Some((c, position));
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
                    equality.insert(c, v);
                }
            }
        }
        let index = if let Some(v) = equality.get(&tab.schema.pk) {
            Some((tab.schema.pk.clone(), (*v).clone()))
        } else {
            tab.idx
                .keys()
                .filter_map(|cols| {
                    let values = cols
                        .split(',')
                        .map(|c| equality.get(c).copied())
                        .collect::<Option<Vec<_>>>()?;
                    let value = if values.len() == 1 {
                        values[0].clone()
                    } else {
                        json!(values)
                    };
                    Some((cols.clone(), value, values.len()))
                })
                .max_by_key(|(_, _, len)| *len)
                .map(|(cols, v, _)| (cols, v))
        };
        let group = q["group"].as_array().cloned().unwrap_or_default();
        for g in &group {
            needed.push(resolve(g.as_str().ok_or_else(|| invalid("group"))?)?.1);
        }
        if aggregate || !group.is_empty() {
            for c in &cols {
                if c["fn"] == "" && !group.contains(&c["col"]) {
                    fail!("ungrouped column")
                }
            }
        }
        // Secondary equality probes encode both the exact bound JSON values
        // and the primary key. Use these only when they cover every input.
        // Predicates, grouping, ordering and result limits still run below.
        let pk = &tab.schema.pk;
        let covering = access.scope.is_none()
            && !wildcard
            && join.is_none()
            && index.as_ref().is_some_and(|(columns, _)| {
                columns != pk
                    && needed
                        .iter()
                        .all(|field| field == pk || columns.split(',').any(|c| c == field))
            });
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
        // Equality probes keep their existing covering path. Otherwise open
        // just one exact range at a time, even for long membership lists.
        if index.is_some() {
            multi = None;
        }
        if q["op"] == "explain" {
            let join_access = join.map(|_| join_key.as_ref().map_or("scan", |(_, c)| c.as_str()));
            let mut plan = json!({"access":index.as_ref().map(|(c,_)|c.as_str()).unwrap_or("scan"),"join":join.is_some(),"join_access":join_access,"group":group,"covering":covering});
            if let Some((c, position)) = multi {
                let values = filters[position][2]
                    .as_array()
                    .ok_or_else(|| invalid("IN values"))?;
                plan["access"] = json!(c);
                plan["probes"] = json!(values.len());
            }
            return Ok(plan);
        }
        let rows: Records<'_> = match index {
            Some((c, v)) if covering => covered(tab, &c, &v, &equality)?,
            Some((c, v)) => probe(tab, &c, &v)?,
            None => match multi {
                Some((c, position)) => Box::new(
                    filters[position][2]
                        .as_array()
                        .ok_or_else(|| invalid("IN values"))?
                        .iter()
                        .flat_map(move |v| {
                            probe(tab, &c, v).unwrap_or_else(|e| Box::new(std::iter::once(Err(e))))
                        }),
                ),
                None => Box::new(tab.rows.values()),
            },
        };
        let mut groups = BTreeMap::<String, Vec<(V, u64)>>::new();
        if aggregate && group.is_empty() {
            groups.insert("[]".into(), vec![(V::Null, 0); cols.len()]);
        }
        let mut output = vec![];
        let mut work = 0;
        let max = if q["limit"].is_null() {
            1000
        } else {
            q["limit"]
                .as_u64()
                .ok_or_else(|| invalid("limit"))?
                .min(10000) as usize
        };
        let unordered =
            !aggregate && group.is_empty() && q["order"].as_array().is_none_or(Vec::is_empty);
        let mut result_bytes = 0usize;
        'scan: for r in rows {
            self.check_cancel()?;
            if unordered && output.len() >= max {
                break;
            }
            let r = &*r?;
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
                for p in &filters {
                    if !test(
                        &field(r, o, p[0].as_str().unwrap_or(""))?,
                        p[1].as_str().unwrap_or(""),
                        &p[2],
                    )? {
                        continue 'outer;
                    }
                }
                if aggregate || !group.is_empty() {
                    let k = group
                        .iter()
                        .map(|g| field(r, o, g.as_str().unwrap_or("")))
                        .collect::<Result<Vec<_>>>()?;
                    let acc = groups
                        .entry(serde_json::to_string(&k)?)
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
                    }
                } else {
                    let mut row = json!({});
                    for c in &cols {
                        let k = text(c, "col")?;
                        if k == "*" {
                            row = access.project(self, r, &q["select"])?
                        } else {
                            row[text(c, "as")?] = field(r, o, k)?
                        }
                    }
                    result_bytes += serde_json::to_vec(&row)?.len();
                    if result_bytes > 16 << 20 {
                        fail!("result byte budget")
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
        for acc in groups.values() {
            self.check_cancel()?;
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
            output.push(row);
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
        Ok(V::Array(output))
    }
}

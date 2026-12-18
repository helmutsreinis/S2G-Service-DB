use crate::{Result, engine::Txn, fail, model::*};
use rust_decimal::Decimal;
use serde_json::{Value as V, json};
use std::collections::BTreeMap;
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
        self.user().check(&t, READ)?;
        let tab = self.s.get(&t)?;
        let a = q["alias"]
            .as_str()
            .unwrap_or(t.split('.').next_back().unwrap_or(""));
        let j = &q["join"];
        let join = if !j.is_null() {
            let jt = self.target(j)?;
            self.user().check(&jt, READ)?;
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
                resolve(k)?;
            } else if !matches!(f, "" | "count") {
                fail!("unexpected *")
            }
        }
        let filters = q["where"].as_array().cloned().unwrap_or_default();
        let mut equality = BTreeMap::new();
        for pred in &filters {
            let f = pred[0].as_str().ok_or_else(|| invalid("filter"))?;
            let (right, c) = resolve(f)?;
            if !matches!(
                pred[1].as_str(),
                Some("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" | "is")
            ) {
                fail!("operator")
            }
            if !right && pred[1] == "=" {
                let v = &pred[2];
                // Probe only when serialized equality agrees with SQL comparison.
                let exact = match tab.schema.fields.get(&c).map(String::as_str) {
                    Some("int" | "bigint") => v.is_i64(),
                    Some("boolean" | "bool") => v.is_boolean(),
                    Some("varchar" | "text" | "uuid" | "date" | "datetime" | "timestamp") => {
                        v.as_str().is_some_and(|s| s.len() <= 32768)
                    }
                    _ => false,
                };
                if exact {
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
            resolve(g.as_str().ok_or_else(|| invalid("group"))?)?;
        }
        if aggregate || !group.is_empty() {
            for c in &cols {
                if c["fn"] == "" && !group.contains(&c["col"]) {
                    fail!("ungrouped column")
                }
            }
        }
        if q["op"] == "explain" {
            return Ok(
                json!({"access":index.as_ref().map(|(c,_)|c.as_str()).unwrap_or("scan"),"join":join.is_some(),"group":group}),
            );
        }
        let rows: Box<dyn Iterator<Item = Result<std::sync::Arc<Record>>> + '_> =
            if let Some((c, v)) = index {
                let keys = tab.lookup(&c, &v)?;
                Box::new(keys.map(|k| {
                    tab.rows
                        .get(&k?)?
                        .ok_or_else(|| invalid("missing index row"))
                }))
            } else {
                Box::new(tab.rows.values())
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
            if unordered && output.len() >= max {
                break;
            }
            let r = &*r?;
            // Stream the inner side. A broad join cannot pin all matching pages.
            let mut inner = join.map(|other| other.rows.values());
            let mut matched = false;
            'outer: loop {
                let other = if let Some(row) = inner.as_mut().and_then(Iterator::next) {
                    work += 1;
                    if work > 1000000 {
                        fail!("join budget")
                    }
                    let row = row?;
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
                            row = self.project(r, &q["select"])?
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

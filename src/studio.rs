//! Studio reads. Neither command can publish a transaction or stage events.
use super::*;
use crate::{budget::QueryCharge, commit::JsonBudget};
use std::collections::{BTreeMap, BTreeSet};

type Key = (String, String);
const MAX_ROWS: usize = 500;

#[derive(Default)]
pub(super) struct Impact {
    direct: BTreeSet<Key>,
    moves: BTreeMap<Key, String>,
}

impl Txn {
    // Capture actual target keys after predicate binding, including no-op
    // assignments. The cascade engine can touch other rows in the same table.
    pub(crate) fn impact_target(&mut self, table: &str, key: &str) -> Result<()> {
        if let Some(review) = &mut self.impact {
            review.direct.insert((table.into(), key.into()));
            if review.direct.len() > MAX_ROWS {
                fail!("more than 500 rows in impact preview. Narrow the filter")
            }
        }
        Ok(())
    }

    pub(crate) fn impact_move(&mut self, table: &str, key: &str, dest: &str) {
        if let Some(review) = &mut self.impact {
            review.moves.insert((table.into(), key.into()), dest.into());
        }
    }

    pub(super) fn sql_impact(mut self, statement: &V) -> Result<V> {
        let delete = match text(statement, "op")? {
            "update" | "update_set" | "increment" | "decrement" => false,
            "delete" | "delete_set" => true,
            _ => fail!("select one UPDATE or DELETE statement to preview"),
        };
        let table = self.target(statement)?;
        let access = self.access(&table, READ | if delete { DELETE } else { UPDATE })?;
        access.read(&self.s.get(&table)?.schema.pk)?;
        self.impact = Some(Box::default());
        self.execute(statement)?;
        let review = self.impact.take().ok_or(Error::Unknown)?;
        // Compare the initial and final private roots. Repeated SET NULLs and
        // physical delete/insert pairs for a key move are one logical row.
        let mut keys = review.direct.clone();
        let mut writes = BTreeSet::new();
        for change in &self.changes {
            if let Change::Write(t, k, _) = change {
                writes.insert((t.clone(), k.clone()));
                if self.base.get(t)?.rows.contains_key(k)? {
                    keys.insert((t.clone(), k.clone()));
                }
            }
        }
        if keys.len() > MAX_ROWS {
            fail!("more than 500 rows in impact preview. Narrow the filter")
        }
        let mut rows = Vec::new();
        let mut budget = JsonBudget(2 << 20);
        let mut charge = QueryCharge::default();
        for origin @ (t, k) in &keys {
            self.check_cancel()?;
            let access = self.access(t, READ)?;
            let original = self.base.get(t)?;
            access.read(&original.schema.pk)?;
            let before = original.rows.get(k)?.ok_or(Error::Conflict)?;
            let dest = review.moves.get(origin).unwrap_or(k);
            let after = self.s.get(t)?.rows.get(dest)?;
            if !access.visible(&before) || after.as_ref().is_some_and(|r| !access.visible(r)) {
                return Err(Error::Denied);
            }
            let direct = review.direct.contains(origin);
            let effect = if after.is_none() {
                "Delete"
            } else if !writes.contains(origin) {
                "Unchanged"
            } else if delete {
                "Set null"
            } else {
                "Update"
            };
            let mut fields = Vec::new();
            let columns: BTreeSet<_> = before
                .iter()
                .map(|(c, _)| c)
                .chain(after.iter().flat_map(|r| r.iter().map(|(c, _)| c)))
                .collect();
            for c in columns {
                if !access.readable(c) {
                    continue;
                }
                let previous = before.get(c);
                let next = after.as_ref().and_then(|r| r.get(c));
                if after.is_some() && previous == next {
                    continue;
                }
                let generated =
                    after.is_some() && original.schema.rules.row_version.as_deref() == Some(c);
                // JSON text preserves exact decimals and 64-bit keys in WebView.
                let encode = |v: &V| -> Result<String> {
                    Ok(expand_charged(&self.dir, v, Some(&self.s.pool.transient))?.to_string())
                };
                let field = json!({"column":c,"before":previous.map(encode).transpose()?,
                    "after":next.filter(|_| !generated).map(encode).transpose()?,"generated":generated});
                serde_json::to_writer(&mut budget, &field).map_err(|_| {
                    invalid("complete impact preview exceeds 2 MiB. Narrow the filter")
                })?;
                fields.push(field);
            }
            let mut row =
                json!({"table":t,"key":k,"pk":original.schema.pk,"direct":direct,"effect":effect});
            serde_json::to_writer(&mut budget, &row)
                .map_err(|_| invalid("complete impact preview exceeds 2 MiB. Narrow the filter"))?;
            row["fields"] = V::Array(fields);
            charge.output(&self.s.pool, &row)?;
            rows.push(row);
        }
        let mut result = json!({"table":table,"operation":if delete {"DELETE"} else {"UPDATE"},
            "matched":review.direct.len(),"all":statement["all"] == true,"sequence":self.base.seq.to_string()});
        result["rows"] = V::Array(rows);
        serde_json::to_writer(JsonBudget(2 << 20), &result)
            .map_err(|_| invalid("complete impact preview exceeds 2 MiB. Narrow the filter"))?;
        Ok(result)
    }

    // One explicit table per request keeps audit targets and cancellation
    // independent. Check visibility before expanding even an external value.
    pub(super) fn search_values(&self, q: &V) -> Result<V> {
        let table = self.target(q)?;
        let access = self.access(&table, READ)?;
        let tab = self.s.get(&table)?;
        let needle = text(q, "term")?;
        if needle.is_empty() || needle.len() > 512 {
            fail!("enter a search term of 1 to 512 bytes")
        }
        let limit = q
            .get("limit")
            .map_or(Some(100), V::as_u64)
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| invalid("search limit must be 1..100"))?;
        let pattern = regex::escape(needle);
        let pattern = if q["exact"] == true {
            format!(r"\A{pattern}\z")
        } else {
            pattern
        };
        let regex = regex::RegexBuilder::new(&pattern)
            .case_insensitive(q["case_sensitive"] != true)
            .build()
            .map_err(|_| invalid("invalid search term"))?;
        let mut search = Search {
            tx: self,
            regex,
            limit: limit as usize,
            hits: Vec::new(),
            budget: JsonBudget(1 << 20),
            charge: QueryCharge::default(),
        };
        let pk = &tab.schema.pk;
        let mut truncated = false;
        'rows: for item in tab.rows.iter() {
            self.check_cancel()?;
            let (key, _, row) = item?;
            if !access.visible(&row) {
                continue;
            }
            let id = access.readable(pk).then_some(key.as_str());
            for (column, v) in row.iter() {
                if !access.readable(column) {
                    continue;
                }
                let expanded;
                let value = if v.get("$pulse").is_some() {
                    expanded = expand_charged(&self.dir, v, Some(&self.s.pool.transient))?;
                    &expanded
                } else {
                    v
                };
                if search.visit(value, id, &mut column.to_owned())? {
                    truncated = true;
                    break 'rows;
                }
            }
        }
        let mut result = json!({"pk":pk,"truncated":truncated});
        result["hits"] = V::Array(search.hits);
        Ok(result)
    }
}

struct Search<'a> {
    tx: &'a Txn,
    regex: regex::Regex,
    limit: usize,
    hits: Vec<V>,
    budget: JsonBudget,
    charge: QueryCharge,
}

impl Search<'_> {
    // Match scalar leaves, never property names or JSON punctuation.
    fn visit(&mut self, value: &V, key: Option<&str>, path: &mut String) -> Result<bool> {
        self.tx.check_cancel()?;
        let len = path.len();
        let scalar = match value {
            V::Object(obj) => {
                for (field, child) in obj {
                    if field.is_empty() || !field.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        path.push_str(&format!("[{}]", json!(field)));
                    } else {
                        path.push('.');
                        path.push_str(field);
                    }
                    if self.visit(child, key, path)? {
                        return Ok(true);
                    }
                    path.truncate(len);
                }
                return Ok(false);
            }
            V::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    path.push_str(&format!("[{i}]"));
                    if self.visit(child, key, path)? {
                        return Ok(true);
                    }
                    path.truncate(len);
                }
                return Ok(false);
            }
            V::String(s) => s.as_str(),
            V::Number(n) => n.as_str(),
            V::Bool(true) => "true",
            V::Bool(false) => "false",
            V::Null => "null",
        };
        let Some(hit) = self.regex.find(scalar) else {
            return Ok(false);
        };
        if self.hits.len() == self.limit {
            return Ok(true);
        }
        let start = scalar.ceil_char_boundary(hit.start().saturating_sub(72));
        let end = scalar.floor_char_boundary((hit.end() + 104).min(scalar.len()));
        let item = json!({"key":key,"path":path,"prefix":&scalar[start..hit.start()],
            "match":hit.as_str(),"suffix":&scalar[hit.end()..end],"left":start>0,"right":end<scalar.len()});
        serde_json::to_writer(&mut self.budget, &item)
            .map_err(|_| invalid("search results exceed 1 MiB. Narrow the search"))?;
        self.charge.output(&self.tx.s.pool, &item)?;
        self.hits.push(item);
        Ok(false)
    }
}

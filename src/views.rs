//! Persistent invoker-rights views. Only the SELECT and its column contract
//! are durable. A query's intermediate rows never enter the database state.
use crate::{Error, Result, ddl::Edit, engine::Txn, fail, model::*, security::Access};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct View {
    sql: String,
    fields: BTreeMap<String, String>,
}

pub(crate) type Sources = BTreeMap<String, Table>;
// Not a valid SQL identifier. Needed for duplicate rows, joins and cursors.
pub(crate) const ORDINAL: &str = "$ordinal";

fn joins(q: &V) -> &[V] {
    match &q["join"] {
        V::Null => &[],
        V::Array(a) => a,
        j => std::slice::from_ref(j),
    }
}

impl View {
    // Bind unqualified sources to the view's database, never to the
    // reader's USE setting. Keep wildcard expansion fixed across ADD COLUMN.
    fn bind(&self, id: &str, state: &State) -> Result<(V, BTreeMap<String, String>)> {
        let (db, _) = id.split_once('.').ok_or_else(|| invalid("view name"))?;
        if table("", id)? != id || !state.dbs.contains(db) {
            return Err(Error::DatabaseNotFound);
        }
        if self.sql.len() > 65536
            || !self
                .sql
                .trim_start()
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("select"))
        {
            fail!("a view needs one SELECT of at most 64 KiB")
        }
        let mut q = crate::sql::parse(&self.sql, &V::Null)?;
        if q["op"] != "select"
            || q.get("union").is_some()
            || q.get("row_number").is_some()
            || q.get("set_count").is_some()
            || q["where"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| matches!(p[1].as_str(), Some("exists" | "in_select")))
        {
            fail!("use one SELECT without subqueries, windows or set operations")
        }
        if q.get("limit").is_some_and(|v| !v.is_u64()) {
            fail!("invalid view limit")
        }
        let mut sources = Vec::new();
        let mut qualify = |src: &mut V| -> Result<()> {
            let t = table(db, text(src, "table")?)?;
            if state.views.contains_key(&t) {
                fail!("view definitions must reference base tables")
            }
            let schema = &state.get(&t)?.schema;
            if schema.collection {
                fail!("view definitions require typed tables")
            }
            let alias = src["alias"]
                .as_str()
                .unwrap_or(t.rsplit('.').next().unwrap());
            sources.push((alias.to_owned(), schema));
            src["table"] = json!(t);
            Ok(())
        };
        qualify(&mut q)?;
        if let Some(join) = q.get_mut("join") {
            if let Some(links) = join.as_array_mut() {
                for link in links {
                    qualify(link)?;
                }
            } else {
                qualify(join)?;
            }
        }
        let cols = q["cols"]
            .as_array_mut()
            .ok_or_else(|| invalid("view columns"))?;
        if cols.iter().any(|c| c["col"] == "*" && c["fn"] == "") {
            if sources.len() != 1 || cols.len() != 1 {
                fail!("list the columns of a joined view and give each a unique name with AS")
            }
            let fields = if self.fields.is_empty() {
                &sources[0].1.fields
            } else {
                &self.fields
            };
            *cols = fields
                .keys()
                .map(|c| json!({"col":c,"as":c,"fn":""}))
                .collect();
        }
        if !(1..=256).contains(&cols.len()) {
            fail!("a view needs 1 to 256 columns")
        }
        let mut fields = BTreeMap::new();
        let mut renamed = BTreeMap::new();
        for col in cols {
            let label = text(col, "as")?;
            let key = text(col, "col")?;
            let short = if label == key {
                key.rsplit('.').next().unwrap()
            } else {
                label
            };
            let output = name(short)
                .map_err(|_| invalid("give each expression a simple column name with AS"))?;
            let (source, field) = key
                .split_once('.')
                .and_then(|(a, k)| {
                    sources
                        .iter()
                        .find(|(alias, _)| alias == a)
                        .map(|(_, schema)| (*schema, k))
                })
                .unwrap_or((sources[0].1, key));
            let ty = match text(col, "fn")? {
                "count" | "count_distinct" | "length" | "octet_length" => "bigint",
                "upper" | "lower" => "text",
                "sum" | "avg" | "sum_zero" => "decimal",
                "expr" => "json",
                _ => source.fields.get(field).map_or("json", String::as_str),
            };
            if fields.insert(output.clone(), ty.to_owned()).is_some() {
                fail!("duplicate view column {output}; use AS to give each column a unique name")
            }
            if label != output {
                renamed.insert(label.to_owned(), output.clone());
                col["as"] = json!(output);
            }
        }
        for clause in ["order", "having"] {
            for term in q
                .get_mut(clause)
                .and_then(V::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(to) = term[0].as_str().and_then(|s| renamed.get(s)) {
                    term[0] = json!(to);
                }
            }
        }
        Ok((q, fields))
    }
    fn check(&self, id: &str, tx: &Txn) -> Result<BTreeMap<String, String>> {
        let (mut q, fields) = self.bind(id, &tx.s)?;
        q["op"] = json!("explain");
        tx.query(&q)?;
        Ok(fields)
    }
}

impl State {
    pub fn validate_definitions(&self) -> Result<()> {
        self.validate_procedures()?;
        if self.views.is_empty() {
            return Ok(());
        }
        if self.views.len() > 128 || self.ddl.is_none() {
            fail!("invalid view catalog")
        }
        // EXPLAIN runs the same column, join, filter and grouping binder as
        // SELECT, without loading rows or needing a live database handle.
        let admin = self
            .users
            .iter()
            .find(|(_, u)| u.admin)
            .ok_or(Error::Denied)?
            .0;
        let tx = Txn::reader(
            Arc::new(self.clone()),
            admin.clone(),
            String::new(),
            false,
            Default::default(),
        );
        for (id, view) in &self.views {
            if self.tables.contains_key(id) || view.check(id, &tx)? != view.fields {
                fail!("invalid or changed view columns")
            }
        }
        Ok(())
    }
}

impl Txn {
    pub(crate) fn visible_views(&self) -> Result<Vec<&str>> {
        let mut names = Vec::new();
        for (id, view) in &self.s.views {
            self.check_cancel()?;
            if self.user().admin || view.check(id, self).is_ok() {
                names.push(id.as_str());
            }
        }
        Ok(names)
    }
    pub(crate) fn view_command(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        if op == "views" {
            return Ok(json!(self.visible_views()?));
        }
        let id = table(&self.db, text(q, "name")?)?;
        let existing = self.s.views.get(&id);
        let admin = self.user().admin && !self.agent;
        if op == "describe_view" {
            let view = existing.ok_or_else(|| invalid("unknown view"))?;
            view.check(&id, self)?;
            let mut answer = json!({"name": id, "fields": view.fields, "read_only": true});
            if admin {
                answer["sql"] = json!(view.sql);
            }
            return Ok(answer);
        }
        if !admin {
            return Err(Error::Denied);
        }
        let definition = if op == "create_view" {
            if self.s.tables.contains_key(&id) {
                return Err(Error::TableExists);
            }
            if existing.is_some() {
                if q["if_not_exists"] == true {
                    return Ok(json!(false));
                }
                fail!("view {id} already exists")
            }
            let mut view = View {
                sql: text(q, "sql")?.to_owned(),
                fields: Default::default(),
            };
            view.fields = view.check(&id, self)?;
            Some(view)
        } else {
            if existing.is_none() {
                if q["if_exists"] == true {
                    return Ok(json!(false));
                }
                fail!("unknown view {id}")
            }
            None
        };
        self.put(Change::Ddl(Edit::View(id.clone(), definition)))?;
        self.put(Change::Audit(
            json!({"action":op,"view":id,"user":self.actor,"time":now(),"seq":self.s.seq+1}),
        ))?;
        Ok(json!(true))
    }

    pub(crate) fn source<'a>(
        &'a self,
        views: &'a Sources,
        t: &str,
    ) -> Result<(&'a Table, Access<'a>)> {
        // Only query-local results which passed the caller's source checks
        // can take this path. Physical table privileges remain unchanged.
        if let Some(tab) = views.get(t) {
            return Ok((tab, Access::default()));
        }
        let access = self.access(t, READ)?;
        Ok((self.s.get(t)?, access))
    }

    pub(crate) fn view_sources(&self, q: &V) -> Result<Sources> {
        let mut out = Sources::new();
        if self.s.views.is_empty() {
            return Ok(out);
        }
        if joins(q).len() > 7 {
            fail!("expected at most seven joins")
        }
        let mut bytes = 0;
        for src in std::iter::once(q).chain(joins(q)) {
            let id = self.target(src)?;
            let Some(view) = self.s.views.get(&id) else {
                continue;
            };
            if out.contains_key(&id) {
                continue;
            }
            let mut tab = Table::new(Schema {
                fields: view.fields.clone(),
                pk: ORDINAL.into(),
                ..Default::default()
            });
            if q["op"] == "explain" && q["analyze"] != true {
                view.check(&id, self)?;
            } else {
                let (query, _) = view.bind(&id, &self.s)?;
                // Sink mode bypasses the normal client result limit. Never
                // run a join or aggregate over a silently truncated view.
                self.query_level(&query, None, 0, None, Some(&mut |value| {
                    let n = tab.rows.len();
                    bytes += crate::query::encoded_size(&value)?;
                    if n >= 65536 || bytes > 32 << 20 {
                        fail!("view result too large; narrow the saved SELECT (65536 rows per view, 32 MiB total)")
                    }
                    let V::Object(obj) = value else { fail!("invalid view result") };
                    let mut row: Row = obj.into_iter().collect();
                    let ordinal = json!(format!("{n:05}"));
                    let k = key(&ordinal)?;
                    row.insert(ORDINAL.to_owned(), ordinal);
                    tab.rows.put(&k, false, Some(Arc::new(row.into())), self.s.seq, &self.s.pool)
                }))?;
            }
            out.insert(id, tab);
        }
        Ok(out)
    }
}

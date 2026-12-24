//! Session-owned SQL templates. Parameter values are never parsed as SQL or
//! retained between executions. Only value positions can create bind slots.
use super::*;
use std::collections::BTreeMap;

pub(super) struct Template {
    pub(super) preview: Option<Arc<str>>,
    command: V,
    database: String,
    pub plan: crate::query::PlanCache,
}
pub(super) type Statements = BTreeMap<String, Template>;

// Build the command in one traversal. Never allocate a clone of a bind
// marker only to replace it, or interpret a supplied value as a template.
fn bind(v: &V, args: &V, budget: &mut crate::commit::JsonBudget) -> Result<V> {
    match v {
        V::Object(o) => {
            if let Some(p) = o.get("$bind").and_then(V::as_str) {
                let value = args.get(p).ok_or_else(|| invalid("missing parameter"))?;
                serde_json::to_writer(&mut *budget, value)
                    .map_err(|_| invalid("expanded parameters too large"))?;
                Ok(value.clone())
            } else {
                let mut out = serde_json::Map::with_capacity(o.len());
                for (key, x) in o {
                    out.insert(key.clone(), bind(x, args, budget)?);
                }
                Ok(V::Object(out))
            }
        }
        V::Array(a) => {
            let mut out = Vec::with_capacity(a.len());
            for x in a {
                out.push(bind(x, args, budget)?);
            }
            Ok(V::Array(out))
        }
        _ => Ok(v.clone()),
    }
}

impl Session {
    pub fn prepare(&mut self, id: &str, sql: &str) -> Result<V> {
        self.run(json!({"op":"prepare","name":id,"sql":sql}))
    }
    pub fn execute_prepared(&mut self, id: &str, params: V) -> Result<V> {
        self.run(json!({"op":"execute_prepared","name":id,"params":params}))
    }
    pub fn deallocate(&mut self, id: &str) -> Result<V> {
        self.run(json!({"op":"deallocate","name":id}))
    }
    pub(super) fn statement_control(&mut self, q: &V) -> Result<V> {
        let id = name(text(q, "name")?)?;
        match text(q, "op")? {
            "deallocate" => Ok(json!(self.prepared.remove(&id).is_some())),
            "prepared_stats" => {
                let p = &self
                    .prepared
                    .get(&id)
                    .ok_or_else(|| invalid("unknown statement"))?
                    .plan;
                Ok(json!({"hits":p.hits,"misses":p.misses}))
            }
            _ => {
                let sql = text(q, "sql")?;
                if sql.len() > 32768 || self.prepared.len() >= 32 || self.prepared.contains_key(&id)
                {
                    fail!("statement name in use or prepared statement limit")
                }
                let mut preview = None;
                let command = crate::sql::observed(sql, None, &mut preview)?;
                if !matches!(
                    text(&command, "op")?,
                    "select"
                        | "insert"
                        | "insert_many"
                        | "upsert"
                        | "update_set"
                        | "delete_set"
                        | "bulk_insert"
                        | "update"
                        | "delete"
                        | "increment"
                        | "decrement"
                ) {
                    fail!("prepare requires SELECT or DML")
                }
                serde_json::to_writer(crate::commit::JsonBudget(65536), &command)
                    .map_err(|_| invalid("prepared template too large"))?;
                self.prepared.insert(
                    id,
                    Template {
                        preview,
                        command,
                        database: self.selected.clone(),
                        plan: Default::default(),
                    },
                );
                Ok(json!(true))
            }
        }
    }
    pub(super) fn bind_prepared(&self, q: &V) -> Result<(String, V)> {
        let id = name(text(q, "name")?)?;
        let p = self
            .prepared
            .get(&id)
            .ok_or_else(|| invalid("unknown statement"))?;
        if self.selected != p.database {
            fail!("selected database changed")
        }
        let mut cmd = bind(
            &p.command,
            &q["params"],
            &mut crate::commit::JsonBudget(MAX - 65536),
        )?;
        if cmd["op"] != "select" {
            for k in ["operation_id", "operation_seq"] {
                if let Some(value) = q.get(k) {
                    cmd[k] = value.clone()
                }
            }
        }
        Ok((id, cmd))
    }
}

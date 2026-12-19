//! Restricted, invoker-rights procedures. Store a validated set of operations,
//! never executable text. The same validator handles SQL, JSON and recovery.
use crate::{Error, Result, commit::JsonBudget, engine::Txn, fail, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Procedure {
    definition: Definition,
    accounts: BTreeSet<String>,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Definition {
    params: Vec<String>,
    steps: Vec<Step>,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Step {
    kind: Kind,
    table: String,
    columns: Vec<String>,
    values: Vec<String>,
    key: Option<[String; 2]>,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Insert,
    Update,
    Select,
}

fn qualified(s: &str) -> Result<&str> {
    if table("", s)? != s {
        fail!("expected canonical database.object")
    }
    s.split_once('.')
        .map(|p| p.0)
        .ok_or_else(|| invalid("qualify the procedure and its tables"))
}
fn bounded<T: Serialize>(v: &T, limit: usize) -> Result<()> {
    serde_json::to_writer(JsonBudget(limit), v).map_err(|_| invalid("procedure size limit"))
}
impl Procedure {
    pub fn validate(&self, id: &str, s: &State) -> Result<()> {
        let db = qualified(id)?;
        if self.accounts.len() > 64
            || self
                .accounts
                .iter()
                .any(|a| s.users.get(a).is_none_or(|u| u.admin || u.ai || u.role))
        {
            fail!("invalid procedure grants")
        }
        let d = &self.definition;
        bounded(d, 16384)?;
        if !(1..=16).contains(&d.params.len()) || !(1..=8).contains(&d.steps.len()) {
            fail!("expected 1..16 parameters and 1..8 steps")
        }
        let mut params = BTreeSet::new();
        for p in &d.params {
            let Some(k) = p.strip_prefix('@') else {
                fail!("expected @parameter")
            };
            name(k)?;
            if !params.insert(p) {
                fail!("duplicate parameter")
            }
        }
        let mut used = BTreeSet::new();
        for (i, step) in d.steps.iter().enumerate() {
            if qualified(&step.table)? != db {
                fail!("cross-database procedure")
            }
            let schema = &s.get(&step.table)?.schema;
            let fields = step.columns.iter().collect::<BTreeSet<_>>();
            if schema.collection
                || !(1..=16).contains(&fields.len())
                || fields.len() != step.columns.len()
                || fields.iter().any(|c| !schema.fields.contains_key(*c))
            {
                fail!("invalid procedure columns")
            }
            if step.kind == Kind::Select {
                if !step.values.is_empty() || i + 1 != d.steps.len() {
                    fail!("one final projection allowed")
                }
            } else if step.columns.len() != step.values.len() {
                fail!("procedure arity")
            }
            used.extend(step.values.iter());
            if step.kind == Kind::Insert {
                if step.key.is_some()
                    || !fields.contains(&schema.pk)
                    || !schema.required.iter().all(|c| fields.contains(c))
                {
                    fail!("invalid insert fields")
                }
            } else {
                let [col, param] = step
                    .key
                    .as_ref()
                    .ok_or_else(|| invalid("expected primary key"))?;
                if *col != schema.pk || (step.kind == Kind::Update && fields.contains(&schema.pk)) {
                    fail!("invalid procedure key")
                }
                used.insert(param);
            }
        }
        if params != used {
            fail!("parameters must match the procedure body")
        }
        Ok(())
    }
}
impl State {
    pub fn validate_procedures(&self) -> Result<()> {
        if self.procedures.len() > 128 {
            fail!("procedure capacity reached")
        }
        for (id, p) in &self.procedures {
            p.validate(id, self)?;
        }
        Ok(())
    }
}
impl Txn {
    fn record_procedure(&mut self, action: &str, id: &str, account: Option<&str>) -> Result<()> {
        self.put(Change::Audit(json!({"action":action,"procedure":id,"account":account,"user":self.actor,"time":now(),"seq":self.s.seq+1})))
    }
    pub fn procedure(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        if self.agent || (!self.user().admin && op != "call") {
            return Err(Error::Denied);
        }
        if op == "procedures" {
            if q["details"] == true {
                return Ok(json!(self.s.procedures));
            }
            return Ok(json!(self.s.procedures.keys().collect::<Vec<_>>()));
        }
        let id = text(q, "name")?;
        qualified(id)?;
        let existing = self.s.procedures.get(id).cloned();
        if op == "describe_procedure" {
            return existing
                .map(|p| json!(p))
                .ok_or_else(|| invalid("unknown procedure"));
        }
        if op == "call" {
            let p = existing
                .filter(|p| self.user().admin || p.accounts.contains(&self.actor))
                .ok_or(Error::Denied)?;
            let args = q["args"]
                .as_array()
                .ok_or_else(|| invalid("expected arguments"))?;
            return self.invoke(id, &p.definition, args);
        }
        let mut account = None;
        let next = match op {
            "create_procedure" => {
                if existing.is_some() {
                    fail!("procedure exists")
                }
                bounded(&q["definition"], 16384)?;
                let definition = serde_json::from_value(q["definition"].clone())
                    .map_err(|_| invalid("invalid procedure definition"))?;
                Some(Procedure {
                    definition,
                    accounts: Default::default(),
                })
            }
            "drop_procedure" => {
                if existing.is_none() {
                    fail!("unknown procedure")
                }
                None
            }
            "grant_execute" | "revoke_execute" => {
                let mut p = existing.ok_or_else(|| invalid("unknown procedure"))?;
                let user = name(text(q, "user")?)?;
                let u = self
                    .s
                    .users
                    .get(&user)
                    .ok_or_else(|| invalid("unknown account"))?;
                if u.role || u.ai || u.admin {
                    fail!("expected ordinary account")
                }
                if op == "grant_execute" {
                    Arc::make_mut(&mut p).accounts.insert(user.clone());
                } else {
                    Arc::make_mut(&mut p).accounts.remove(&user);
                }
                account = Some(user);
                Some((*p).clone())
            }
            _ => return Err(Error::Denied),
        };
        self.put(Change::Procedure(id.to_owned(), next))?;
        self.record_procedure(op, id, account.as_deref())?;
        Ok(json!(true))
    }
    fn invoke(&mut self, id: &str, d: &Definition, args: &[V]) -> Result<V> {
        if args.len() != d.params.len() || args.iter().any(|v| v.is_array() || v.is_object()) {
            fail!("expected scalar arguments")
        }
        bounded(&args, 65536)?;
        let bound = d.params.iter().zip(args).collect::<BTreeMap<_, _>>();
        let value = |k: &String| {
            bound
                .get(k)
                .copied()
                .ok_or_else(|| invalid("missing argument"))
        };
        // Check the entire body before attempting any mutation.
        for step in &d.steps {
            let access = self.access(
                &step.table,
                match step.kind {
                    Kind::Insert => INSERT,
                    Kind::Update => READ | UPDATE,
                    Kind::Select => READ,
                },
            )?;
            for col in &step.columns {
                if step.kind == Kind::Select {
                    access.read(col)?
                } else {
                    access.write(col)?
                }
            }
        }
        let mut results = Vec::new();
        for step in &d.steps {
            let mut command = json!({"table":step.table});
            if let Some([col, p]) = &step.key {
                command["pk"] = json!(col);
                command["id"] = value(p)?.clone();
            }
            if step.kind == Kind::Select {
                command["op"] = json!("get");
                command["select"] = json!(step.columns);
            } else {
                command["op"] = json!(step.kind);
                let mut row = serde_json::Map::new();
                for (col, p) in step.columns.iter().zip(&step.values) {
                    row.insert(col.clone(), value(p)?.clone());
                }
                command["row"] = V::Object(row);
            }
            results.push(self.execute(&command)?);
        }
        bounded(&results, 1 << 20)?;
        self.record_procedure("call", id, None)?;
        Ok(V::Array(results))
    }
}

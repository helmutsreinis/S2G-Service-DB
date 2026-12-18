use crate::{Error, Result, fail, storage::*};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use imbl::{OrdMap, OrdSet, Vector};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    path::Path,
    str::FromStr,
    sync::Arc,
};

pub type Row = Map<String, V>;
pub(crate) use crate::record::Record;
pub fn invalid(s: &str) -> Error {
    Error::Invalid(s.into())
}
pub fn name(s: &str) -> Result<String> {
    if s.len() > 100 || s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        fail!("invalid identifier")
    }
    Ok(s.to_ascii_lowercase())
}
pub fn table(db: &str, t: &str) -> Result<String> {
    let (d, t) = t.split_once('.').unwrap_or((db, t));
    Ok(format!("{}.{}", name(d)?, name(t)?))
}
pub fn text<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| invalid(&format!("missing {k}")))
}
pub fn dec(v: &V) -> Option<Decimal> {
    Decimal::from_str(
        v.as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string())
            .as_str(),
    )
    .ok()
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}
pub fn key(v: &V) -> Result<String> {
    if !(v.is_i64() || v.is_u64() || v.is_string()) || v.to_string().len() > 1024 {
        fail!("expected integer or string key")
    }
    Ok(v.to_string())
}
// Use a JSON tuple for composite keys to keep column boundaries unambiguous.
fn index_key(r: &Record, columns: &str) -> Option<String> {
    if !columns.contains(',') {
        return r.get(columns).map(V::to_string);
    }
    let values = columns
        .split(',')
        .map(|c| r.get(c))
        .collect::<Option<Vec<_>>>()?;
    serde_json::to_string(&values).ok()
}
pub fn expand(dir: &Path, v: &V) -> Result<V> {
    if let Some(id) = v.get("$pulse").and_then(V::as_str) {
        Ok(serde_json::from_slice(&read_blob(dir, id)?)?)
    } else {
        Ok(v.clone())
    }
}
pub fn external(dir: &Path, v: &V) -> Result<V> {
    if v.get("$pulse").is_some() {
        fail!("reserved field")
    }
    if v.is_object() || v.is_array() || v.as_str().is_some_and(|s| s.len() > 32768) {
        let b = serde_json::to_vec(v)?;
        if b.len() > 32768 {
            return Ok(json!({"$pulse":save_blob(dir,&b)?,"bytes":b.len()}));
        }
    }
    Ok(v.clone())
}
pub fn normalize(v: &V) -> Result<Row> {
    let mut r = Row::new();
    for (k, v) in v.as_object().ok_or_else(|| invalid("row expected"))? {
        if r.insert(name(k)?, v.clone()).is_some() {
            fail!("duplicate field")
        }
    }
    Ok(r)
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub role: bool,
    pub roles: Set<String>,
    pub inherited: Map<String, u8>,
    pub blocked: Map<String, u8>,
    pub hash: String,
    pub admin: bool,
    pub ai: bool,
    pub active: bool,
    pub generation: u64,
    pub rights: Map<String, u8>,
    pub deny: Map<String, u8>,
}
impl User {
    pub fn new(password: &str, admin: bool, ai: bool) -> Result<Self> {
        if !(12..=256).contains(&password.len()) {
            fail!("use 12-256 password bytes")
        }
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map_err(|_| invalid("hashing failed"))?
            .to_string();
        Ok(Self {
            hash,
            admin,
            ai,
            active: true,
            generation: 1,
            ..Default::default()
        })
    }
    pub fn verify(&self, pw: &str) -> bool {
        !self.role
            && self.active
            && pw.len() <= 256
            && PasswordHash::new(&self.hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(pw.as_bytes(), &hash)
                    .is_ok()
            })
    }
    pub fn can(&self, t: &str, mask: u8) -> bool {
        if !self.active {
            return false;
        }
        if self.admin {
            return true;
        }
        let db = t.split('.').next().unwrap_or_default();
        let sum = |m: &Map<String, u8>| {
            m.get(t).copied().unwrap_or(0) | m.get(&format!("{db}.*")).copied().unwrap_or(0)
        };
        (sum(&self.rights) | sum(&self.inherited)) & !(sum(&self.deny) | sum(&self.blocked)) & mask
            == mask
    }
    pub fn check(&self, t: &str, m: u8) -> Result<()> {
        if self.can(t, m) {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
}
pub const READ: u8 = 1;
pub const INSERT: u8 = 2;
pub const UPDATE: u8 = 4;
pub const DELETE: u8 = 8;
pub fn mask(level: &str) -> Result<u8> {
    if level.contains(',') {
        return level
            .split(',')
            .try_fold(0, |bits, part| mask(part).map(|v| bits | v));
    }
    Ok(match level.to_lowercase().as_str() {
        "readonly" | "r" | "select" => READ,
        "readwrite" | "rw" => 15,
        "write" => 14,
        "insert" => INSERT,
        "update" => UPDATE,
        "delete" => DELETE,
        "all" => 31,
        _ => fail!("unknown permission"),
    })
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Schema {
    #[serde(default)]
    pub sizes: Map<String, (u32, u32)>,
    pub pk: String,
    pub fields: Map<String, String>,
    pub required: Set<String>,
    pub unique: Set<String>,
    pub foreign: Vec<Foreign>,
    pub collection: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Foreign {
    pub col: String,
    pub parent: String,
    pub target: String,
    pub action: String,
}
// Nodes are shared between snapshots. A write copies only its search paths,
// including the member set of a high-fanout reverse index.
pub type Index = OrdMap<String, OrdSet<String>>;
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Table {
    pub schema: Schema,
    // Only the two legacy JSON formats carried rows inside the catalog.
    #[serde(rename = "rows", skip_serializing)]
    pub legacy_rows: Option<OrdMap<String, Arc<Record>>>,
    #[serde(skip)]
    pub rows: crate::pages::Rows,
    pub idx: Map<String, Index>,
}
impl Table {
    pub fn new(schema: Schema) -> Self {
        let mut t = Self {
            schema,
            ..Default::default()
        };
        for c in t
            .schema
            .foreign
            .iter()
            .map(|f| &f.col)
            .chain(&t.schema.unique)
        {
            t.idx.entry(c.clone()).or_default();
        }
        t
    }
    // Clone only the keys actually visited, even for an index bucket with
    // millions of members and a small query or cascade budget.
    pub fn lookup<'a>(
        &'a self,
        col: &str,
        val: &V,
    ) -> Result<impl Iterator<Item = String> + use<'a>> {
        let mut single = None;
        let mut members = None;
        if col == self.schema.pk {
            if let Ok(k) = key(val)
                && self.rows.contains_key(&k)?
            {
                single = Some(k);
            }
        } else {
            members = self.idx.get(col).and_then(|i| i.get(&val.to_string()));
        }
        Ok(single
            .into_iter()
            .chain(members.into_iter().flat_map(|s| s.iter().cloned())))
    }
    pub fn index(&mut self, c: &str) -> Result<()> {
        if self.idx.contains_key(c) {
            fail!("index exists")
        }
        let mut cols = Set::new();
        for col in c.split(',') {
            if name(col)? != col
                || !cols.insert(col)
                || !self.schema.collection && !self.schema.fields.contains_key(col)
            {
                fail!("invalid index column")
            }
        }
        let mut idx = Index::new();
        for entry in self.rows.iter() {
            let (k, _, r) = entry?;
            if let Some(v) = index_key(&r, c) {
                idx.entry(v).or_default().insert(k);
            }
        }
        self.idx.insert(c.into(), idx);
        Ok(())
    }
    pub fn apply(
        &mut self,
        k: &str,
        patch: &Option<Row>,
        seq: u64,
        pool: &Arc<crate::pool::Pool>,
    ) -> Result<()> {
        let old = self.rows.get(k)?;
        let new = patch
            .as_ref()
            .map(|p| Arc::new(Record::patch(old.as_deref(), p)));
        for (c, i) in &mut self.idx {
            // Skip unrelated indexes before formatting any keys.
            if let (Some(_), Some(delta)) = (&old, patch)
                && !c.split(',').any(|col| delta.contains_key(col))
            {
                continue;
            }
            if let Some(x) = old.as_ref().and_then(|r| index_key(r, c))
                && let Some(set) = i.get_mut(&x)
            {
                set.remove(k);
                if set.is_empty() {
                    i.remove(&x);
                }
            }
            if let Some(v) = new.as_ref().and_then(|r| index_key(r, c)) {
                i.entry(v).or_default().insert(k.into());
            }
        }
        self.rows.put(k, old.is_some(), new, seq, pool)
    }
    // Verify every expected membership, then count actual memberships.
    // This detects extras without constructing a duplicate table or index.
    pub fn verify_indexes(&self) -> Result<()> {
        for col in self
            .schema
            .foreign
            .iter()
            .map(|f| &f.col)
            .chain(&self.schema.unique)
        {
            if !self.idx.contains_key(col) {
                fail!("missing constraint index")
            }
        }
        for (columns, idx) in &self.idx {
            let mut expected = 0usize;
            for entry in self.rows.iter() {
                let (key, _, row) = entry?;
                if let Some(value) = index_key(&row, columns) {
                    if !idx.get(&value).is_some_and(|set| set.contains(&key)) {
                        fail!("index mismatch")
                    }
                    expected += 1;
                }
            }
            if idx.values().any(|set| set.is_empty())
                || idx.values().map(|s| s.len()).sum::<usize>() != expected
            {
                fail!("index mismatch")
            }
        }
        Ok(())
    }
}

// Preserve the original JSON field names, order and value types on disk.
// Avoid a five-field JSON tree and repeated field names per retained event.
#[derive(Serialize, Deserialize)]
pub(crate) struct RowEvent {
    #[serde(rename = "eventId")]
    pub id: String,
    pub key: V,
    pub operation: String,
    pub seq: u64,
    pub table: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(skip)]
    pub pool: Arc<crate::pool::Pool>,
    #[serde(default)]
    pub streams: crate::streams::Streams,
    #[serde(default)]
    pub receipts: OrdMap<String, Arc<V>>,
    pub seq: u64,
    pub dbs: Set<String>,
    pub tables: Map<String, Arc<Table>>,
    pub users: Arc<Map<String, User>>,
    pub hooks: OrdMap<String, V>,
    pub queue: OrdMap<String, Arc<V>>,
    pub plans: OrdMap<String, V>,
    pub audit: Vector<Arc<V>>,
    pub events: Vector<Arc<RowEvent>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Change {
    Receipt(String, V),
    Database(String),
    Create(String, Schema),
    Index(String, String),
    Write(String, String, Option<Row>),
    Account(String, User),
    Hook(String, V),
    Delivery(String, V),
    Plan(String, V),
    Audit(V),
    Event(Arc<RowEvent>),
    Cursor(String, String),
    Retain(u64),
}
impl State {
    fn memberships(&mut self) -> Result<()> {
        let raw = self.users.clone();
        for (key, user) in Arc::make_mut(&mut self.users) {
            user.inherited.clear();
            user.blocked.clear();
            let mut pending = user.roles.iter().collect::<Vec<_>>();
            let mut visited = Set::new();
            while let Some(k) = pending.pop() {
                if key == k {
                    fail!("role cycle")
                }
                if !visited.insert(k) {
                    continue;
                }
                let r = raw
                    .get(k)
                    .filter(|r| r.role)
                    .ok_or_else(|| invalid("unknown role"))?;
                if !r.active {
                    continue;
                }
                for (s, m) in &r.rights {
                    *user.inherited.entry(s.clone()).or_default() |= *m;
                }
                for (s, m) in &r.deny {
                    *user.blocked.entry(s.clone()).or_default() |= *m;
                }
                pending.extend(r.roles.iter());
            }
        }
        Ok(())
    }
    pub fn get(&self, t: &str) -> Result<&Table> {
        self.tables
            .get(t)
            .map(Arc::as_ref)
            .ok_or_else(|| invalid("unknown table"))
    }
    pub fn change(&mut self, c: &Change) -> Result<()> {
        use Change::*;
        match c {
            Receipt(k, v) => {
                self.receipts.insert(k.clone(), Arc::new(v.clone()));
            }
            Database(d) => {
                self.dbs.insert(d.clone());
            }
            Create(t, s) => {
                self.tables
                    .insert(t.clone(), Arc::new(Table::new(s.clone())));
            }
            Index(t, c) => {
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(|| invalid("table"))?).index(c)?
            }
            Write(t, k, p) => Arc::make_mut(
                self.tables.get_mut(t).ok_or_else(|| invalid("table"))?,
            )
            .apply(k, p, self.seq + 1, &self.pool)?,
            Account(u, a) => {
                Arc::make_mut(&mut self.users).insert(u.clone(), a.clone());
                self.memberships()?;
            }
            Hook(k, h) => {
                self.hooks.insert(k.clone(), h.clone());
            }
            Delivery(k, d) => {
                self.queue.insert(k.clone(), Arc::new(d.clone()));
            }
            Plan(k, p) => {
                self.plans.insert(k.clone(), p.clone());
            }
            Audit(v) => {
                self.audit.push_back(Arc::new(v.clone()));
            }
            Event(v) => {
                self.events.push_back(v.clone());
                self.trim_events()?;
            }
            Cursor(k, v) => {
                self.streams.cursors.insert(k.clone(), v.clone());
            }
            Retain(limit) => {
                self.streams.limit = Some(*limit);
                self.trim_events()?;
            }
        }
        Ok(())
    }
}

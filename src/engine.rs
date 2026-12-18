use crate::{Error, Result, fail, model::*, storage::*};
use base64::Engine;
use serde_json::{Value as V, json};
use std::str::FromStr;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use std::{collections::VecDeque, sync::mpsc};
struct Work {
    actor: String,
    db: String,
    agent: bool,
    generation: u64,
    q: V,
    reply: mpsc::SyncSender<Result<V>>,
}
struct Inner {
    readonly: bool,
    pending: Mutex<VecDeque<Work>>,
    log: Mutex<Log>,
    current: RwLock<Arc<State>>,
    dir: PathBuf,
}
#[derive(Clone)]
pub struct Database(Arc<Inner>);
pub struct Session {
    pub(crate) db: Database,
    actor: String,
    generation: u64,
    selected: String,
    tx: Option<Txn>,
    expires: u64,
    agent: bool,
}
pub(crate) struct Txn {
    pub base: Arc<State>,
    pub s: Arc<State>,
    pub actor: String,
    pub db: String,
    pub dir: PathBuf,
    pub changes: Vec<Change>,
    pub agent: bool,
}
impl Database {
    pub fn create(path: impl AsRef<Path>, password: &str) -> Result<Self> {
        let admin = User::new(password, true, false)?;
        let mut log = Log::open(path.as_ref(), true)?;
        let changes = vec![Change::Account("admin".into(), admin)];
        let mut s = State::default();
        s.change(&changes[0])?;
        s.seq = log.commit(&changes)?;
        Ok(Self::wrap(log, s))
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_inner(path.as_ref(), false)
    }
    pub fn inspect(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_inner(path.as_ref(), true)
    }
    fn open_inner(path: &Path, readonly: bool) -> Result<Self> {
        let mut log = Log::access(path, false, readonly)?;
        let mut s = log.load_checkpoint()?;
        log.replay(|c: Vec<Change>, seq| {
            for x in &c {
                s.change(x)?;
            }
            s.seq = seq;
            Ok(())
        })?;
        if !s.users.contains_key("admin") {
            fail!("bootstrap missing")
        }
        Ok(Self::wrap(log, s))
    }
    fn wrap(log: Log, s: State) -> Self {
        Self(Arc::new(Inner {
            readonly: log.readonly,
            pending: Mutex::new(VecDeque::new()),
            dir: log.dir.clone(),
            log: Mutex::new(log),
            current: RwLock::new(Arc::new(s)),
        }))
    }
    pub(crate) fn snapshot(&self) -> Arc<State> {
        self.0
            .current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn login(&self, user: &str, password: &str) -> Result<Session> {
        let user = name(user)?;
        let s = self.snapshot();
        let u = s.users.get(&user).ok_or(Error::Denied)?;
        if !u.verify(password) {
            return Err(Error::Denied);
        }
        Ok(Session {
            db: self.clone(),
            actor: user,
            generation: u.generation,
            selected: String::new(),
            tx: None,
            expires: now() + 3600,
            agent: u.ai,
        })
    }
    pub(crate) fn publish(&self, mut tx: Txn) -> Result<u64> {
        if tx.changes.is_empty() {
            return Ok(tx.s.seq);
        }
        tx.events()?;
        let mut log = self.0.log.lock().map_err(|_| Error::Unknown)?;
        if tx.s.seq != log.seq {
            return Err(Error::Conflict);
        }
        let seq = log.commit(&tx.changes)?;
        Arc::make_mut(&mut tx.s).seq = seq;
        *self.0.current.write().map_err(|_| Error::Unknown)? = tx.s;
        Ok(seq)
    }
    #[cfg(feature = "network")]
    pub(crate) fn begin(&self, actor: String, db: String, agent: bool) -> Txn {
        let base = self.snapshot();
        Txn {
            actor,
            db,
            dir: self.0.dir.clone(),
            s: base.clone(),
            base,
            changes: vec![],
            agent,
        }
    }
    // Contending writers queue before taking the log lock. One caller drains
    // each group. Every accepted request observes its predecessors in order.
    fn grouped(&self, session: &Session, q: V) -> Result<V> {
        let (reply, rx) = mpsc::sync_channel(1);
        {
            let mut queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
            if queue.len() >= 128 {
                fail!("writer queue full")
            }
            queue.push_back(Work {
                actor: session.actor.clone(),
                db: session.selected.clone(),
                agent: session.agent,
                generation: session.generation,
                q,
                reply,
            });
        }
        loop {
            if let Ok(r) = rx.try_recv() {
                return r;
            }
            let mut log = self.0.log.lock().map_err(|_| Error::Unknown)?;
            if let Ok(r) = rx.try_recv() {
                return r;
            }
            let mut state = self.snapshot();
            let mut group = Vec::new();
            let mut buf = Vec::new();
            for _ in 0..32 {
                let Some(job) = self
                    .0
                    .pending
                    .lock()
                    .map_err(|_| Error::Unknown)?
                    .pop_front()
                else {
                    break;
                };
                match self.prepare(&job, &state) {
                    Err(e) => {
                        let _ = job.reply.send(Err(e));
                    }
                    Ok((next, frame, v)) => {
                        buf.extend(frame);
                        state = next;
                        group.push((job.reply, v));
                        if buf.len() >= 4 << 20 {
                            break;
                        }
                    }
                }
            }
            if !buf.is_empty() {
                if log.append(&buf, state.seq).is_err() {
                    for (reply, _) in group {
                        let _ = reply.send(Err(Error::Unknown));
                    }
                    return Err(Error::Unknown);
                }
                *self.0.current.write().map_err(|_| Error::Unknown)? = state;
            }
            for (reply, v) in group {
                let _ = reply.send(Ok(v));
            }
        }
    }
    fn prepare(&self, w: &Work, base: &Arc<State>) -> Result<(Arc<State>, Vec<u8>, V)> {
        let u = base.users.get(&w.actor).ok_or(Error::Denied)?;
        if u.generation != w.generation || !u.active {
            return Err(Error::Denied);
        }
        let mut tx = Txn {
            actor: w.actor.clone(),
            db: w.db.clone(),
            dir: self.0.dir.clone(),
            s: base.clone(),
            base: base.clone(),
            changes: Vec::new(),
            agent: w.agent,
        };
        let mut receipt = None;
        if let Some(id) = w.q.get("operation_id") {
            let id = id
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(|| invalid("operation_id"))?;
            let k = format!("{}:{id}", w.actor);
            let mut canonical = w.q.clone();
            if w.q["op"] != "execute" {
                canonical["table"] = json!(tx.target(&w.q)?);
            }
            let hash = digest(&serde_json::to_vec(&(canonical, w.agent, u))?);
            if let Some(r) = base.receipts.get(&k) {
                if r["hash"] != hash {
                    fail!("operation id already used")
                }
                return Ok((base.clone(), vec![], r["response"].clone()));
            }
            receipt = Some((k, hash));
        }
        let v = tx.execute(&w.q)?;
        if let Some((k, hash)) = receipt {
            tx.put(Change::Receipt(k, json!({"hash":hash,"response":v})))?;
        }
        tx.events()?;
        if tx.changes.is_empty() {
            return Ok((base.clone(), vec![], v));
        }
        let frame = Log::encode(base.seq + 1, &tx.changes)?;
        Arc::make_mut(&mut tx.s).seq = base.seq + 1;
        Ok((tx.s, frame, v))
    }
    pub fn stats(&self) -> Result<V> {
        let log = self.0.log.lock().map_err(|_| Error::Unknown)?;
        let s = self.snapshot();
        Ok(
            json!({"seq":s.seq,"wal_bytes":log.bytes,"tables":s.tables.len(),"rows":s.tables.values().map(|t|t.rows.len()).sum::<usize>(),"events":s.events.len(),"pending":s.queue.values().filter(|v|v["status"]=="pending").count()}),
        )
    }
}
impl Session {
    #[cfg(feature = "network")]
    pub(crate) fn fork_agent(&self) -> Self {
        Self {
            db: self.db.clone(),
            actor: self.actor.clone(),
            generation: self.generation,
            selected: self.selected.clone(),
            tx: None,
            expires: self.expires,
            agent: true,
        }
    }
    fn authorized_admin(&self) -> Result<Arc<State>> {
        let s = self.db.snapshot();
        if self.agent
            || self.tx.is_some()
            || now() >= self.expires
            || !s
                .users
                .get(&self.actor)
                .is_some_and(|u| u.active && u.admin && u.generation == self.generation)
        {
            return Err(Error::Denied);
        }
        Ok(s)
    }
    pub fn checkpoint(&self) -> Result<u64> {
        let mut log = self.db.0.log.lock().map_err(|_| Error::Unknown)?;
        let state = self.authorized_admin()?;
        if !log
            .dir
            .join(format!("gen-{:020}.active", state.seq))
            .exists()
        {
            log.checkpoint(&state)?;
        }
        Ok(state.seq)
    }
    pub fn integrity(&self) -> Result<V> {
        let state = self.authorized_admin()?;
        let mut payloads = 0;
        let mut rows = 0;
        for tab in state.tables.values() {
            let mut rebuilt = Table::new(tab.schema.clone());
            for c in tab.idx.keys() {
                rebuilt.idx.entry(c.clone()).or_default();
            }
            for (k, r) in &tab.rows {
                if key(r
                    .get(&tab.schema.pk)
                    .ok_or_else(|| invalid("missing primary key"))?)?
                    != *k
                {
                    fail!("primary key mismatch")
                }
                for f in &tab.schema.foreign {
                    if let Some(v) = r.get(&f.col)
                        && !v.is_null()
                        && !state.get(&f.parent)?.rows.contains_key(&key(v)?)
                    {
                        fail!("orphan foreign key")
                    }
                }
                for v in r.values() {
                    if v.get("$pulse").is_some() {
                        expand(&self.db.0.dir, v)?;
                        payloads += 1;
                    }
                }
                rebuilt.apply(k, &Some((**r).clone()));
                rows += 1;
            }
            if tab.idx != rebuilt.idx {
                fail!("index mismatch")
            }
        }
        Ok(json!({"seq":state.seq,"rows":rows,"payloads":payloads,"tables":state.tables.len()}))
    }
    pub fn backup(&self, destination: &Path) -> Result<u64> {
        let state = self.authorized_admin()?;
        let mut log = Log::open(destination, true)?;
        for tab in state.tables.values() {
            for r in tab.rows.values() {
                for v in r.values() {
                    if let Some(id) = v.get("$pulse").and_then(V::as_str) {
                        save_blob(destination, &read_blob(&self.db.0.dir, id)?)?;
                    }
                }
            }
        }
        log.checkpoint(&state)?;
        drop(log);
        let verify = Database::inspect(destination)?;
        if verify.snapshot().seq != state.seq {
            fail!("backup verification")
        }
        Ok(state.seq)
    }
    pub fn as_agent(mut self) -> Self {
        self.agent = true;
        self
    }
    pub fn sql(&mut self, sql: &str, params: V) -> Result<V> {
        self.run(json!({"op":"sql","sql":sql,"params":params}))
    }
    pub fn run(&mut self, q: V) -> Result<V> {
        let current = self.db.snapshot();
        let u = current.users.get(&self.actor).ok_or(Error::Denied)?;
        if !u.active || self.generation != u.generation || now() >= self.expires {
            self.tx = None;
            return Err(Error::Denied);
        }
        let q = if q["op"] == "sql" {
            crate::sql::parse(text(&q, "sql")?, &q["params"])?
        } else {
            q
        };
        let op = text(&q, "op")?;
        if op == "rollback" {
            self.tx = None;
            return Ok(json!(true));
        }
        if self.tx.as_ref().is_some_and(|t| {
            t.base.users[&self.actor].rights != u.rights
                || t.base.users[&self.actor].deny != u.deny
                || t.base.users[&self.actor].inherited != u.inherited
                || t.base.users[&self.actor].blocked != u.blocked
        }) {
            self.tx = None;
            return Err(Error::Denied);
        }
        if self.db.0.readonly
            && !matches!(
                op,
                "select"
                    | "use"
                    | "get"
                    | "list"
                    | "describe"
                    | "explain"
                    | "tree"
                    | "stats"
                    | "preview"
                    | "changes"
                    | "audit"
                    | "hooks"
                    | "deliveries"
                    | "grants"
                    | "users"
                    | "plans"
            )
        {
            fail!("read-only inspection")
        }
        if self.tx.is_none() && matches!(op, "insert" | "update" | "patch" | "delete" | "execute") {
            return self.db.grouped(self, q);
        }
        if q.get("operation_id").is_some() {
            fail!("operation IDs require a single mutation")
        }
        if self.tx.is_some() && matches!(op, "approve" | "execute" | "submit") {
            fail!("approval requires autocommit")
        }
        let make = || Txn {
            base: current.clone(),
            s: current.clone(),
            actor: self.actor.clone(),
            db: self.selected.clone(),
            dir: self.db.0.dir.clone(),
            agent: self.agent,
            changes: vec![],
        };
        match op {
            "begin" => {
                if self.tx.is_some() {
                    fail!("transaction active")
                }
                self.tx = Some(make());
                Ok(json!(true))
            }
            "commit" => {
                let tx = self.tx.take().ok_or_else(|| invalid("no transaction"))?;
                Ok(json!({"seq":self.db.publish(tx)?}))
            }
            "use" => {
                let d = name(text(&q, "database")?)?;
                let catalog = self.tx.as_ref().map(|t| &t.s).unwrap_or(&current);
                if !(u.admin
                    || catalog
                        .tables
                        .keys()
                        .any(|t| t.starts_with(&format!("{d}.")) && u.can(t, READ)))
                    || !catalog.dbs.contains(&d)
                {
                    return Err(Error::Denied);
                }
                self.selected = d.clone();
                if let Some(tx) = &mut self.tx {
                    tx.db = d;
                }
                Ok(json!(true))
            }
            "stats" if u.admin => self.db.stats(),
            _ => {
                let open = self.tx.is_some();
                let mut tx = self.tx.take().unwrap_or_else(make);
                let result = tx.execute(&q)?;
                if open {
                    self.tx = Some(tx)
                } else {
                    self.db.publish(tx)?;
                }
                Ok(result)
            }
        }
    }
}
impl Txn {
    pub fn user(&self) -> &User {
        &self.base.users[&self.actor]
    }
    pub fn put(&mut self, c: Change) -> Result<()> {
        if self.changes.len() > 200000 {
            fail!("transaction limit")
        }
        Arc::make_mut(&mut self.s).change(&c)?;
        self.changes.push(c);
        Ok(())
    }
    pub fn audit(&mut self, op: &str) -> Result<()> {
        self.put(Change::Audit(
            json!({"user":self.actor,"action":op,"seq":self.s.seq+1,"time":now()}),
        ))
    }
    pub fn target(&self, q: &V) -> Result<String> {
        table(&self.db, text(q, "table")?)
    }
    pub fn execute(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        let admin = self.user().admin;
        if let Some(pk) = q["pk"].as_str() {
            let t = self.target(q)?;
            self.user().check(&t, READ)?;
            if self.s.get(&t)?.schema.pk != pk {
                fail!("expected primary key predicate")
            }
        }
        if self.agent
            && !self.user().ai
            && !matches!(
                op,
                "select" | "get" | "list" | "describe" | "tree" | "preview" | "explain"
            )
        {
            return Err(Error::Denied);
        }
        match op {
            "list" => Ok(json!(
                self.s
                    .tables
                    .keys()
                    .filter(|t| self.user().can(t, READ))
                    .collect::<Vec<_>>()
            )),
            "describe" => {
                let t = self.target(q)?;
                self.user().check(&t, READ)?;
                let mut schema = self.s.get(&t)?.schema.clone();
                schema.foreign.retain(|f| self.user().can(&f.parent, READ));
                Ok(json!(schema))
            }
            "get" => {
                let t = self.target(q)?;
                self.user().check(&t, READ)?;
                let tab = self.s.get(&t)?;
                match tab.rows.get(&key(&q["id"])?) {
                    Some(row) => self.project(row, &q["select"]),
                    None => Ok(V::Null),
                }
            }
            "select" | "explain" => self.query(q),
            "insert" | "update" => self.write(q),
            "patch" => {
                let t = self.target(q)?;
                self.user().check(&t, READ | UPDATE)?;
                let tab = self.s.get(&t)?;
                let r = tab
                    .rows
                    .get(&key(&q["id"])?)
                    .ok_or_else(|| invalid("missing key"))?;
                let (column, pointer) = text(q, "path")?
                    .split_once('/')
                    .ok_or_else(|| invalid("expected column/JSON-pointer"))?;
                let column = name(column)?;
                if !tab.schema.collection
                    && !tab
                        .schema
                        .fields
                        .get(&column)
                        .is_some_and(|ty| ty == "json")
                {
                    fail!("expected JSON column")
                }
                let mut value = self.field(r, &column)?;
                let item = value
                    .pointer_mut(&format!("/{pointer}"))
                    .ok_or_else(|| invalid("unknown path"))?;
                *item = q
                    .get("value")
                    .ok_or_else(|| invalid("missing value"))?
                    .clone();
                self.write(&json!({"op":"update","table":t,"id":q["id"],"row":{(column):value}}))
            }
            "delete" | "tree" | "preview" | "submit" | "execute" | "approve" => self.cascade(q),
            "changes" => {
                let t = self.target(q)?;
                self.user().check(&t, READ)?;
                let first = if let Some(cursor) = q.get("cursor") {
                    self.s
                        .events
                        .iter()
                        .position(|e| e["table"] == t && e["eventId"] == *cursor)
                        .ok_or_else(|| invalid("unknown cursor"))?
                        + 1
                } else {
                    let from = q["after"].as_u64().unwrap_or(0);
                    self.s
                        .events
                        .partition_point(|e| e["seq"].as_u64().unwrap_or(0) <= from)
                };
                let events = self.s.events[first..]
                    .iter()
                    .filter(|e| e["table"] == t)
                    .take(1000)
                    .collect::<Vec<_>>();
                Ok(json!(events))
            }
            "plans" if admin && !self.agent => Ok(json!(self.s.plans)),
            "audit" if admin => Ok(json!(
                self.s.audit.iter().rev().take(100).collect::<Vec<_>>()
            )),
            "hooks" if admin => Ok(json!(self.s.hooks)),
            "deliveries" if admin => Ok(json!(self.s.queue)),
            "grants" if admin => {
                let u = self
                    .s
                    .users
                    .get(&name(text(q, "user")?)?)
                    .ok_or_else(|| invalid("unknown user"))?;
                let effective: Row = self
                    .s
                    .tables
                    .keys()
                    .map(|t| {
                        let access = json!({"read":u.can(t,READ),"insert":u.can(t,INSERT),
 "update":u.can(t,UPDATE),"delete":u.can(t,DELETE)});
                        (t.clone(), access)
                    })
                    .collect();
                Ok(
                    json!({"direct":u.rights,"denied":u.deny,"roles":u.roles,"inherited":u.inherited,"blocked":u.blocked,"effective":effective}),
                )
            }
            "users" if admin => self.list_users(),
            _ if admin && !self.agent => self.admin(q),
            _ => Err(Error::Denied),
        }
    }
    fn list_users(&self) -> Result<V> {
        let users=self.s.users.iter().map(|(k,u)|json!({
 "name":k,"role":u.role,"roles":u.roles,"inherited":u.inherited,
 "inherited_deny":u.blocked,"active":u.active,"ai":u.ai,"rights":u.rights,"deny":u.deny
 })).collect::<Vec<_>>();
        Ok(json!(users))
    }
    fn admin(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        match op {
            "database" => {
                let d = name(text(q, "name")?)?;
                if self.s.dbs.contains(&d) {
                    fail!("database exists")
                }
                self.put(Change::Database(d))?
            }
            "create" | "collection" => {
                let t = self.target(q)?;
                if !self.s.dbs.contains(t.split('.').next().unwrap_or_default())
                    || self.s.tables.contains_key(&t)
                {
                    fail!("invalid database or existing table")
                }
                let mut schema: Schema = if op == "collection" {
                    Schema {
                        pk: "id".into(),
                        collection: true,
                        ..Default::default()
                    }
                } else {
                    serde_json::from_value(q["schema"].clone())?
                };
                if op == "create" {
                    if schema.collection
                        || !schema.fields.get(&schema.pk).is_some_and(|ty| {
                            matches!(ty.as_str(), "int" | "bigint" | "text" | "varchar" | "uuid")
                        })
                    {
                        fail!("integer or string primary key required")
                    }
                    schema.required.insert(schema.pk.clone());
                    for col in schema
                        .fields
                        .keys()
                        .chain(&schema.required)
                        .chain(&schema.unique)
                    {
                        if name(col)? != *col || !schema.fields.contains_key(col) {
                            fail!("invalid column")
                        }
                    }
                    for (col, &(width, scale)) in &schema.sizes {
                        if !schema.fields.contains_key(col) || width == 0 || scale > width {
                            fail!("invalid column size")
                        }
                    }
                }
                for f in &mut schema.foreign {
                    f.parent = table(t.split('.').next().unwrap_or_default(), &f.parent)?;
                    if !schema.fields.contains_key(&f.col)
                        || !matches!(f.action.as_str(), "cascade" | "restrict" | "set null")
                        || f.action == "set null" && schema.required.contains(&f.col)
                    {
                        fail!("invalid foreign key")
                    }
                    let (pk, fields) = if f.parent == t {
                        (&schema.pk, &schema.fields)
                    } else {
                        let parent = &self.s.get(&f.parent)?.schema;
                        (&parent.pk, &parent.fields)
                    };
                    if pk != &f.target || fields.get(pk) != schema.fields.get(&f.col) {
                        fail!("reference a matching primary key")
                    }
                }
                self.put(Change::Create(t, schema))?
            }
            "index" => {
                let t = self.target(q)?;
                let c = text(q, "column")?.to_lowercase();
                self.s.get(&t)?;
                self.put(Change::Index(t, c))?
            }
            "role" | "member" | "unmember" | "user" | "grant" | "deny" | "revoke" | "enable"
            | "disable" | "password" => {
                let k = name(text(q, "user")?)?;
                let u = if op == "role" {
                    if self.s.users.contains_key(&k) {
                        fail!("principal exists")
                    }
                    User {
                        role: true,
                        active: true,
                        ..Default::default()
                    }
                } else if op == "user" {
                    if self.s.users.contains_key(&k) {
                        fail!("user exists")
                    }
                    User::new(text(q, "password")?, false, q["ai"] == true)?
                } else {
                    let mut u = self
                        .s
                        .users
                        .get(&k)
                        .cloned()
                        .ok_or_else(|| invalid("unknown user"))?;
                    match op {
                        "member" | "unmember" => {
                            let role = name(text(q, "role")?)?;
                            if op == "member" {
                                u.roles.insert(role);
                            } else {
                                u.roles.remove(&role);
                            }
                        }
                        "password" => {
                            u.hash = User::new(text(q, "password")?, false, false)?.hash;
                            u.generation += 1;
                        }
                        "enable" | "disable" => {
                            if k == "admin" || u.role {
                                fail!("expected non-bootstrap user")
                            };
                            u.active = op == "enable";
                            u.generation += 1;
                        }
                        _ => {
                            let scope = text(q, "scope")?.to_lowercase();
                            let (d, t) = scope
                                .split_once('.')
                                .ok_or_else(|| invalid("use database.table"))?;
                            if !self.s.dbs.contains(d)
                                || t != "*" && !self.s.tables.contains_key(&scope)
                            {
                                fail!("unknown scope")
                            }
                            let bits = mask(text(q, "level")?)?;
                            let rights = if op == "deny" || q["denial"] == true {
                                &mut u.deny
                            } else {
                                &mut u.rights
                            };
                            let v = rights.entry(scope).or_default();
                            if op == "revoke" {
                                *v &= !bits
                            } else {
                                *v |= bits
                            }
                        }
                    }
                    u
                };
                self.put(Change::Account(k, u))?
            }
            "hook" => {
                let t = self.target(q)?;
                self.s.get(&t)?;
                let k = name(text(q, "name")?)?;
                if self.s.hooks.contains_key(&k) {
                    fail!("hook exists")
                }
                let mut h = q.clone();
                h["table"] = json!(t);
                h["owner"] = json!(self.actor);
                h["enabled"] = json!(true);
                crate::events::validate_hook(&h, self.s.get(&t)?)?;
                self.put(Change::Hook(k, h))?
            }
            "pause" | "resume" => {
                let k = name(text(q, "name")?)?;
                let mut h = self
                    .s
                    .hooks
                    .get(&k)
                    .cloned()
                    .ok_or_else(|| invalid("unknown hook"))?;
                h["enabled"] = json!(op == "resume");
                self.put(Change::Hook(k, h))?
            }
            _ => fail!("unknown operation"),
        }
        self.audit(op)?;
        Ok(json!(true))
    }
    pub fn project(&self, row: &Row, fields: &V) -> Result<V> {
        let mut r = Row::new();
        if let Some(fields) = fields.as_array() {
            for c in fields {
                let c = c.as_str().ok_or_else(|| invalid("field"))?;
                r.insert(c.into(), self.field(row, c)?);
            }
        } else {
            for (c, v) in row {
                r.insert(c.clone(), expand(&self.dir, v)?);
            }
        }
        Ok(json!(r))
    }
    pub fn field(&self, row: &Row, c: &str) -> Result<V> {
        let mut parts = c.split('.');
        let Some(value) = row.get(&parts.next().unwrap_or_default().to_lowercase()) else {
            return Ok(V::Null);
        };
        let mut value = expand(&self.dir, value)?;
        for part in parts {
            value = if value.is_array() {
                value.get(part.parse::<usize>().unwrap_or(usize::MAX))
            } else {
                value.get(part)
            }
            .cloned()
            .unwrap_or_default();
        }
        Ok(value)
    }
    fn write(&mut self, q: &V) -> Result<V> {
        let insert = q["op"] == "insert";
        let t = self.target(q)?;
        self.user()
            .check(&t, if insert { INSERT } else { UPDATE })?;
        let tab = self.s.get(&t)?;
        let schema = &tab.schema;
        let mut patch = normalize(&q["row"])?;
        if schema.collection && insert && !patch.contains_key(&schema.pk) {
            patch.insert(schema.pk.clone(), json!(token()));
        }
        let id = if insert {
            patch
                .get(&schema.pk)
                .cloned()
                .ok_or_else(|| invalid("missing primary key"))?
        } else {
            q["id"].clone()
        };
        let k = key(&id)?;
        let old = tab.rows.get(&k);
        if old.is_some() == insert {
            fail!("duplicate or missing key")
        }
        if !insert && patch.contains_key(&schema.pk) {
            fail!("key updates unsupported")
        }
        if insert && schema.required.iter().any(|c| !patch.contains_key(c)) {
            fail!("required field missing")
        }
        for (c, v) in &mut patch {
            if v.is_null() {
                if schema.required.contains(c) {
                    fail!("required field")
                }
                if !schema.collection && !schema.fields.contains_key(c) {
                    fail!("unknown field")
                }
                continue;
            }
            if !schema.collection {
                let ty = schema
                    .fields
                    .get(c)
                    .ok_or_else(|| invalid("unknown column"))?;
                let ok = match ty.as_str() {
                    "int" => v.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
                    "bigint" => v.is_i64(),
                    "boolean" | "bool" => v.is_boolean(),
                    "decimal" => {
                        let num = dec(v).ok_or_else(|| invalid("invalid decimal"))?;
                        *v = V::Number(serde_json::Number::from_str(&num.normalize().to_string())?);
                        true
                    }
                    "double" => v.as_f64().is_some(),
                    "json" => true,
                    "blob" | "binary" => v.as_str().is_some_and(|s| {
                        base64::engine::general_purpose::STANDARD.decode(s).is_ok()
                    }),
                    "varchar" | "text" | "uuid" | "date" | "datetime" | "timestamp" => {
                        v.is_string()
                    }
                    _ => false,
                };
                if !ok {
                    fail!("invalid type for {c}")
                }
                if let Some(&(width, scale)) = schema.sizes.get(c) {
                    if ty == "decimal" {
                        let n = dec(v).ok_or_else(|| invalid("decimal"))?;
                        if n.scale() > scale
                            || n.trunc().abs().to_string().trim_start_matches('0').len()
                                > (width - scale) as usize
                        {
                            fail!("decimal precision")
                        }
                    }
                    if ty == "varchar"
                        && v.as_str()
                            .is_some_and(|s| s.chars().count() > width as usize)
                    {
                        fail!("varchar length")
                    }
                }
            }

            for fk in schema.foreign.iter().filter(|f| &f.col == c) {
                if !(fk.parent == t && v == &id
                    || self.s.get(&fk.parent)?.rows.contains_key(&key(v)?))
                {
                    fail!("foreign key")
                }
            }
            *v = external(&self.dir, v)?;
            if schema.unique.contains(c) && tab.lookup(c, v).iter().any(|x| x != &k) {
                fail!("unique constraint")
            }
        }
        if let Some(r) = old {
            patch.retain(|c, v| r.get(c) != Some(v));
        }
        if !patch.is_empty() {
            self.put(Change::Write(t, k, Some(patch)))?;
        }
        Ok(json!({"id":id}))
    }
}

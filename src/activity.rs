//! Per-store, in-memory login and request state. A snapshot never locks a
//! Session (which can hold that lock for the entire duration of a query).
use super::*;
use std::collections::BTreeMap;
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
pub(super) struct Registry {
    next: AtomicU64,
    pub(super) commits: Gate,
    pub(super) migrations: Gate,
    logins: Mutex<BTreeMap<u64, Weak<Login>>>,
}

type Key = (u64, u64);
thread_local! {static CURRENT: std::cell::Cell<Key>=const{std::cell::Cell::new((0,0))};}
struct Context(Key);
impl Drop for Context {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}
#[derive(Default)]
pub(super) struct Gate(Mutex<Option<Key>>, Mutex<BTreeMap<Key, Instant>>);
pub(super) struct Wait<'a>(&'a Gate, Key);
pub(super) struct Holder<'a>(&'a Gate);
impl Gate {
    pub(super) fn wait(&self) -> Wait<'_> {
        let k = CURRENT.get();
        self.1.lock().unwrap().insert(k, Instant::now());
        Wait(self, k)
    }
    pub(super) fn hold(&self) -> Holder<'_> {
        *self.0.lock().unwrap() = Some(CURRENT.get());
        Holder(self)
    }
    fn describe(&self, k: Key, kind: &str) -> Option<V> {
        let since = *self.1.lock().unwrap().get(&k)?;
        let owner = *self.0.lock().unwrap();
        Some(
            json!({"kind":kind,"ms":since.elapsed().as_millis(),"blocker":owner.filter(|o|o.0!=0 && *o!=k)}),
        )
    }
}
impl Drop for Wait<'_> {
    fn drop(&mut self) {
        self.0.1.lock().unwrap().remove(&self.1);
    }
}
impl Drop for Holder<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = None;
    }
}
struct Login {
    closed: std::sync::atomic::AtomicBool,
    #[cfg(feature = "network")]
    stop: tokio::sync::watch::Sender<bool>,
    store: Weak<Inner>,
    id: u64,
    user: String,
    generation: u64,
    since: u64,
    expires: u64,
    #[cfg(feature = "network")]
    orbit: crate::orbit::Recorder,
    info: Mutex<Info>,
}

impl Drop for Login {
    fn drop(&mut self) {
        if let Some(db) = self.store.upgrade() {
            db.activity
                .logins
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.id);
        }
    }
}

struct Info {
    source: &'static str,
    database: String,
    transaction: Option<Instant>,
    rollback: bool,
    last_end: Instant,
    count: u64,
    running: Vec<Query>,
    last_query: Option<Completed>,
}

#[derive(Clone)]
struct Query {
    control: Option<Statement>,
    id: u64,
    start: Instant,
    operation: String,
    sql: Option<Arc<str>>,
    agent: bool,
}

#[derive(Clone)]
struct Completed {
    query: Query,
    duration: Duration,
    success: bool,
    ended: u64,
}

pub(super) struct Client {
    login: Arc<Login>,
    primary: bool,
}

impl Client {
    pub(super) fn new(db: &Database, user: &str, generation: u64, expires: u64) -> Self {
        let registry = &db.0.activity;
        let id = registry.next.fetch_add(1, Ordering::Relaxed) + 1;
        let login = Arc::new(Login {
            closed: Default::default(),
            #[cfg(feature = "network")]
            stop: tokio::sync::watch::channel(false).0,
            store: Arc::downgrade(&db.0),
            id,
            user: user.into(),
            generation,
            since: now(),
            expires,
            #[cfg(feature = "network")]
            orbit: Default::default(),
            info: Mutex::new(Info {
                source: "Embedded",
                database: String::new(),
                transaction: None,
                rollback: false,
                last_end: Instant::now(),
                count: 0,
                running: Vec::new(),
                last_query: None,
            }),
        });
        registry
            .logins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::downgrade(&login));
        Self {
            login,
            primary: true,
        }
    }
    // Read channels, exports and HTTP controls belong to the original login.
    // Their private transactions must never overwrite its transaction state.
    pub(super) fn fork(&self) -> Self {
        Self {
            login: self.login.clone(),
            primary: false,
        }
    }
    fn begin(&self, op: &str, agent: bool, statement: Option<&Statement>) -> Request {
        let mut info = self.login.info.lock().unwrap_or_else(|e| e.into_inner());
        info.count += 1;
        let id = info.count;
        info.running.push(Query {
            control: statement.cloned(),
            id,
            start: Instant::now(),
            operation: audit::action(op).into(),
            sql: None,
            agent,
        });
        Request {
            login: self.login.clone(),
            id,
        }
    }
    pub(super) fn transaction(&self, session: &Session) {
        if !self.primary {
            return;
        }
        let mut info = self.login.info.lock().unwrap_or_else(|e| e.into_inner());
        if session.tx.is_some() {
            info.transaction.get_or_insert_with(Instant::now);
        } else {
            info.transaction = None;
        }
        info.rollback = session.needs_rollback();
        if info.database != session.selected {
            info.database.clone_from(&session.selected);
        }
    }
}

pub(super) struct Request {
    login: Arc<Login>,
    id: u64,
}

impl Request {
    pub(super) fn describe(&self, op: &str, sql: Option<Arc<str>>) {
        let mut info = self.login.info.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = info.running.iter_mut().find(|r| r.id == self.id) {
            item.operation = audit::action(op).into();
            item.sql = sql;
        }
    }
    fn finish(&mut self, success: bool) {
        let mut info = self.login.info.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = info.running.iter().position(|q| q.id == self.id) {
            let mut query = info.running.swap_remove(i);
            query.control = None;
            info.last_end = Instant::now();
            if query.sql.is_some() {
                let duration = query.start.elapsed();
                info.last_query = Some(Completed {
                    query,
                    duration,
                    success,
                    ended: now(),
                });
            }
        }
        self.id = 0;
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if self.id != 0 {
            self.finish(false)
        }
    }
}

impl Session {
    #[cfg(feature = "network")]
    pub(crate) fn mcp_recorder(&self) -> crate::orbit::Recorder {
        self.live
            .as_ref()
            .map(|c| c.login.orbit.clone())
            .unwrap_or_default()
    }

    #[cfg(feature = "network")]
    pub(crate) fn set_source(&self, source: &'static str) {
        if let Some(c) = &self.live {
            c.login
                .info
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .source = source;
        }
    }
    pub(super) fn run_inner(
        &mut self,
        q: V,
        statement: Option<&Statement>,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        let op = q["op"].as_str().unwrap_or_default();
        let mut request = self
            .live
            .as_ref()
            .filter(|_| !matches!(op, "sessions" | "monitor"))
            .map(|c| c.begin(op, self.agent, statement));
        if self.disconnected() {
            self.tx = None;
            return Err(Error::Denied);
        }
        let _context =
            Context(CURRENT.replace(request.as_ref().map_or((0, 0), |r| (r.login.id, r.id))));
        let result = self.run_logged(q, statement, request.as_ref(), columns);
        if let Some(c) = &self.live {
            c.transaction(self);
        }
        if let Some(r) = &mut request {
            r.finish(result.is_ok());
        }
        result
    }

    pub(super) fn disconnected(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|c| c.login.closed.load(Ordering::Acquire))
    }
    #[cfg(feature = "network")]
    pub(crate) fn disconnect_signal(&self) -> tokio::sync::watch::Receiver<bool> {
        self.live
            .as_ref()
            .expect("authenticated login")
            .login
            .stop
            .subscribe()
    }
    pub(super) fn session_control(&self, q: &V) -> Result<V> {
        let id = q["session"].as_u64().ok_or(Error::Denied)?;
        if self.live.as_ref().is_none_or(|c| c.login.id == id) || self.tx.is_some() {
            return Err(Error::Denied);
        }
        let login = self
            .db
            .0
            .activity
            .logins
            .lock()
            .map_err(|_| Error::Unknown)?
            .get(&id)
            .and_then(Weak::upgrade)
            .ok_or_else(|| invalid("session ended"))?;
        let info = login.info.lock().map_err(|_| Error::Unknown)?;
        if login.closed.load(Ordering::Acquire) {
            fail!("session ended")
        }
        if q["op"] == "kill_query" {
            let query = q["query"].as_u64().ok_or(Error::Denied)?;
            let ok = info
                .running
                .iter()
                .find(|r| r.id == query)
                .and_then(|r| r.control.as_ref())
                .is_some_and(Statement::cancel);
            return Ok(json!({"cancelled":ok}));
        }
        login.closed.store(true, Ordering::Release);
        for r in &info.running {
            if let Some(s) = &r.control {
                s.cancel();
            }
        }
        #[cfg(feature = "network")]
        login.stop.send_replace(true);
        Ok(json!({"disconnected":true}))
    }
    pub(super) fn session_report(&self, current: &State, _request: &V) -> V {
        let own = self.live.as_ref().map(|c| c.login.id);
        let registry = &self.db.0.activity;
        // Never drop a last strong reference under the registry lock.
        let clients: Vec<_> = registry
            .logins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        let mut rows = Vec::new();
        #[cfg(feature = "network")]
        let mut orbit = crate::orbit::Report::default();
        let mut truncated = false;
        let time = now();
        for login in clients {
            if login.closed.load(Ordering::Acquire)
                || time >= login.expires
                || current.expired(&login.user)
                || current
                    .users
                    .get(&login.user)
                    .is_none_or(|u| !u.active || u.generation != login.generation)
            {
                continue;
            }
            #[cfg(feature = "network")]
            if _request["orbit"] == true {
                orbit.include(&login.orbit, login.id, &login.user, login.since, _request);
                continue;
            }
            if rows.len() == 512 {
                truncated = true;
                break;
            }
            let info = login.info.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = info.running.clone();
            let last = info.last_query.clone();
            let (source, database, tx, rollback, count, idle) = (
                info.source,
                info.database.clone(),
                info.transaction,
                info.rollback,
                info.count,
                info.last_end.elapsed(),
            );
            drop(info);
            active.sort_by_key(|r| r.start);
            let requests: Vec<_> = active
                .iter()
                .map(|q| {
                    json!({
                        "cancellable":q.control.is_some(),"wait":registry.commits.describe((login.id,q.id),"Group commit").or_else(||registry.migrations.describe((login.id,q.id),"Migration")),
 "id": q.id, "operation": q.operation, "sql": q.sql.as_deref(),
                        "elapsed_ms": q.start.elapsed().as_millis(), "agent": q.agent
                    })
                })
                .collect();
            let previous = last.map(|c| {
                json!({
                    "operation":c.query.operation,"sql":c.query.sql.as_deref(),
                    "elapsed_ms":c.duration.as_millis(),"success":c.success,"ended":c.ended
                })
            });
            rows.push(json!({
                "id":login.id,"user":login.user,"source":source,"database":database,
                "self":own == Some(login.id),"login":login.since,"commands":count,
                "idle_ms":active.is_empty().then_some(idle.as_millis()),
                "transaction_ms":tx.map(|t|t.elapsed().as_millis()),"rollback_required":rollback,
                "requests":requests,"last_query":previous
            }));
        }
        #[cfg(feature = "network")]
        if _request["orbit"] == true {
            return json!(orbit);
        }
        json!({"sessions":rows,"truncated":truncated})
    }
}

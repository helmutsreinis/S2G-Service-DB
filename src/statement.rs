//! A cancellation request and admission to persistence race on one atomic
//! word. Once admitted, the coordinator must finish, even if the caller left.
use super::*;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

const OPEN: u8 = 0;
const CANCELLED: u8 = 1;
const SEALED: u8 = 2;

#[derive(Default)]
struct Control {
    claimed: AtomicBool,
    state: AtomicU8,
    deadline: Option<Instant>,
}

/// Single-use cooperative cancellation handle. Pass a clone to another thread.
#[derive(Clone, Default)]
pub struct Statement(Arc<Control>);

impl Statement {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_timeout(timeout: Duration) -> Result<Self> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| invalid("invalid statement timeout"))?;
        Ok(Self(Arc::new(Control {
            deadline: Some(deadline),
            ..Default::default()
        })))
    }
    /// True only when this request won the race with completion.
    pub fn cancel(&self) -> bool {
        self.0
            .state
            .compare_exchange(OPEN, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub(crate) fn check(&self) -> Result<()> {
        if self.0.deadline.is_some_and(|d| Instant::now() >= d) {
            self.cancel();
        }
        if self.0.state.load(Ordering::Acquire) == CANCELLED {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
    pub(super) fn seal(&self) -> Result<()> {
        self.check()?;
        match self
            .0
            .state
            .compare_exchange(OPEN, SEALED, Ordering::AcqRel, Ordering::Acquire)
        {
            Err(CANCELLED) => Err(Error::Cancelled),
            _ => Ok(()),
        }
    }
}

type Key = (String, u64, bool, String);

#[derive(Default)]
pub(super) struct Registry(Mutex<HashMap<Key, Statement>>);
struct Registration(Database, Key);
impl Drop for Registration {
    fn drop(&mut self) {
        self.0
            .0
            .statements
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
}

impl Session {
    fn statement_key(&self, id: &str) -> Result<Key> {
        if !(16..=96).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            fail!("use a fresh 16..96 character statement_id")
        }
        Ok((self.actor.clone(), self.generation, self.agent, id.into()))
    }

    /// Cancel only within the same store, principal, credential generation and
    /// agent mode. A missing, foreign, or already sealed request returns false.
    pub fn cancel_statement(&self, id: &str) -> Result<bool> {
        let key = self.statement_key(id)?;
        let state = self.db.snapshot();
        if state.expired(&self.actor)
            || now() >= self.expires
            || state
                .users
                .get(&self.actor)
                .is_none_or(|u| !u.active || u.generation != self.generation)
        {
            return Err(Error::Denied);
        }
        Ok(self
            .db
            .0
            .statements
            .0
            .lock()
            .map_err(|_| Error::Unknown)?
            .get(&key)
            .is_some_and(Statement::cancel))
    }

    pub fn run(&mut self, q: V) -> Result<V> {
        self.run_projected(q, None)
    }

    /// The native transport may request positional rows. Metadata is
    /// local to this one execution, never stored on a session or plan.
    pub(crate) fn run_projected(
        &mut self,
        mut q: V,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        let _permit = self.db.enter()?;
        if self.disconnected() {
            self.tx = None;
            return Err(Error::Denied);
        }
        if q["op"] == "cancel" {
            return Ok(json!({"cancelled":self.cancel_statement(text(&q,"statement_id")?)?}));
        }
        if q.get("statement_id").is_none() && q.get("statement_timeout_ms").is_none() {
            if self.live.is_some()
                && matches!(
                    q["op"].as_str(),
                    Some(
                        "sql"
                            | "sql_impact"
                            | "generate_rows"
                            | "search_values"
                            | "select"
                            | "execute_prepared"
                            | "stream_page"
                            | "explain"
                            | "read_batch"
                    )
                )
            {
                return self.controlled(q, &Statement::new(), columns);
            }
            return self.run_inner(q, None, columns);
        }
        let fields = q
            .as_object_mut()
            .ok_or_else(|| invalid("expected object"))?;
        let statement = if let Some(timeout) = fields.remove("statement_timeout_ms") {
            let ms = timeout
                .as_u64()
                .filter(|n| (1..=86_400_000).contains(n))
                .ok_or_else(|| invalid("statement_timeout_ms must be 1..86400000"))?;
            Statement::with_timeout(Duration::from_millis(ms))?
        } else {
            Statement::new()
        };
        let _entry = if let Some(id) = fields.remove("statement_id") {
            let key = self.statement_key(id.as_str().unwrap_or_default())?;
            let mut active = self.db.0.statements.0.lock().map_err(|_| Error::Unknown)?;
            if active.len() >= 512 || active.contains_key(&key) {
                fail!("statement_id in use or active statement limit")
            }
            active.insert(key.clone(), statement.clone());
            Some(Registration(self.db.clone(), key))
        } else {
            None
        };
        self.controlled(q, &statement, columns)
    }

    /// Cancellation discards an explicit transaction, including its private
    /// writes and snapshot pin. Use a fresh handle for each statement.
    pub fn run_cancellable(&mut self, q: V, statement: &Statement) -> Result<V> {
        let _permit = self.db.enter()?;
        self.controlled(q, statement, None)
    }
    fn controlled(
        &mut self,
        q: V,
        statement: &Statement,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        if q.get("statement_timeout_ms").is_some() || q.get("statement_id").is_some() {
            fail!("supply either a handle or statement options")
        }
        if statement.0.claimed.swap(true, Ordering::AcqRel) {
            fail!("statement handle already used")
        }
        let result = statement
            .check()
            .and_then(|_| self.run_inner(q, Some(statement), columns));
        if statement.seal().is_err() {
            self.tx = None;
            if let Some(c) = &self.live {
                c.transaction(self);
            }
            return Err(Error::Cancelled);
        }
        result
    }
}

impl Txn {
    #[inline]
    pub(crate) fn check_cancel(&self) -> Result<()> {
        if let Some(s) = &self.statement {
            s.check()?;
        }
        Ok(())
    }
}

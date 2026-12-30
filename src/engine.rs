#[path = "activity.rs"]
mod activity;
#[path = "atomic.rs"]
mod atomic;
#[path = "automation.rs"]
mod automation;
#[path = "load.rs"]
mod load;
#[path = "prepared.rs"]
mod prepared;
pub use automation::AutomaticMaintenance;

/// Opening a store, before accepting sessions. Replay counters include only
/// verified, applied frames in the active WAL, excluding its file header.
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum OpenProgress {
    Checkpoint,
    Replay {
        bytes: u64,
        total: u64,
        frames: u64,
        checkpoint: bool,
    },
    Finalize,
}
#[path = "audit.rs"]
mod audit;
#[path = "drain.rs"]
mod drain;
#[path = "export.rs"]
pub(crate) mod export;
#[cfg(test)]
#[path = "faults.rs"]
mod faults;
#[path = "generator.rs"]
mod generator;
#[path = "jobs.rs"]
mod jobs;
#[path = "revalidate.rs"]
mod revalidate;
#[path = "statement.rs"]
mod statement;
#[path = "studio.rs"]
mod studio;
use crate::commit::{CommitOptions, WriteStats, nanos};
use crate::{Error, PageOptions, Result, fail, model::*, pages, pool::Pool, storage::*};
use base64::Engine;
use serde_json::{Value as V, json};
pub use statement::Statement;
use std::str::FromStr;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};
use std::{
    sync::Condvar,
    time::{Duration, Instant},
};

use std::{collections::VecDeque, sync::mpsc};
struct Work {
    item: Item,
    queued: Instant,
    reply: mpsc::Sender<Notice>,
}
#[derive(Default)]
struct Preparation {
    apply_ns: u64,
    events_ns: u64,
    encode_ns: u64,
}
// Only engine code can construct a decision, including for unknown users.
// A client command always goes through normal session validation.
enum Item {
    Mutation(Mutation),
    Decision(V),
}
struct Mutation {
    statement: Option<Statement>,
    expires: u64,
    actor: String,
    db: String,
    agent: bool,
    generation: u64,
    q: V,
}
enum Notice {
    Lead,
    Done(Result<V>),
}
#[derive(Default)]
struct Queue {
    active: bool,
    // Number of simultaneous callers observed at the last durable publication.
    recent: Option<(Instant, usize, u64)>,
    // Preserve a slot for a frame that may be deferred by the byte limit.
    deferred_slot: bool,
    waiting_decisions: usize,
    peak: usize,
    jobs: VecDeque<Work>,
}
impl Queue {
    fn adaptive_budget_us(writers: usize, sync_ns: u64) -> u64 {
        // A straggler that misses a slow sync can cost the group two full
        // flushes. Give larger Linux cohorts up to one more millisecond,
        // still capped at one third of the last sync.
        let cap = if cfg!(target_os = "linux") && writers >= 3 {
            2000
        } else {
            1000
        };
        (sync_ns / 3000).min(cap)
    }

    // On Linux allow for the first client's round trip. Later arrivals
    // cannot extend the window. Keep publication as the anchor elsewhere:
    // on Windows shifting it increased tail latency without saving syncs.
    fn adaptive_wait(&self, first: Instant, now: Instant, max: usize) -> (usize, Duration) {
        let Some((published, writers, us)) = self.recent else {
            return (1, Duration::ZERO);
        };
        let budget = Duration::from_micros(us);
        let start = if cfg!(target_os = "linux") {
            let grace = (budget * 2).min(Duration::from_millis(2));
            first.max(published).min(published + grace)
        } else {
            published
        };
        (
            writers.min(max),
            budget.saturating_sub(now.saturating_duration_since(start)),
        )
    }

    fn push(
        &mut self,
        session: &Session,
        q: V,
        statement: Option<&Statement>,
    ) -> mpsc::Receiver<Notice> {
        self.enqueue(Item::Mutation(Mutation {
            statement: statement.cloned(),
            actor: session.actor.clone(),
            db: session.selected.clone(),
            agent: session.agent,
            generation: session.generation,
            expires: session.expires,
            q,
        }))
    }
    fn enqueue(&mut self, item: Item) -> mpsc::Receiver<Notice> {
        let (reply, rx) = mpsc::channel();
        self.jobs.push_back(Work {
            item,
            queued: Instant::now(),
            reply,
        });
        rx
    }
    fn occupied(&self) -> usize {
        self.jobs.len() + usize::from(self.deferred_slot)
    }
    fn observe_depth(&mut self) {
        self.peak = self.peak.max(self.jobs.len());
    }
}

// Only the oldest waiter needs to acquire the log. Followers whose requests
// have already been committed can return immediately, even during another sync.
struct Handoff<'a>(&'a Inner);
impl Drop for Handoff<'_> {
    fn drop(&mut self) {
        let mut queue = self.0.pending.lock().unwrap_or_else(|e| e.into_inner());
        // Wake blocked decisions even on fail-stop or an unwinding leader.
        queue.deferred_slot = false;
        self.0.space.notify_all();
        if let Some(next) = queue.jobs.front() {
            // The blocking caller owns its receiver until completion.
            let _ = next.reply.send(Notice::Lead);
        } else {
            queue.active = false;
        }
    }
}
// Memory reclamation may outlive durable publication. Bound that work
// to one generation and join before reclaim, rotation or close.
#[derive(Default)]
struct Retired(Mutex<Option<std::thread::JoinHandle<()>>>);
impl Retired {
    fn drain(&self) {
        if let Some(worker) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = worker.join();
        }
    }
}
impl Drop for Retired {
    fn drop(&mut self) {
        self.drain();
    }
}
struct Inner {
    retired: Retired,
    activity: activity::Registry,
    drain: drain::Drain,
    statements: statement::Registry,
    jobs: Mutex<jobs::Jobs>,
    webhooks: Arc<crate::WebhookRegistry>,
    logins: crate::login::Logins,
    checkpoint: Mutex<()>,
    migration: Mutex<()>,
    maintenance: crate::maintenance::Maintenance,
    automatic: automation::Scheduler,
    archive: export::Archive,
    snapshots: crate::snapshots::Registry,
    full: Condvar,
    adaptive_groups: bool,
    space: Condvar,
    options: CommitOptions,
    readonly: bool,
    pending: Mutex<Queue>,
    log: Mutex<Log>,
    current: RwLock<Arc<State>>,
    dir: PathBuf,
}
impl Inner {
    // Both commit paths have already synced the WAL here. Never allow
    // another group to prepare from an older sequence after publication fails.
    fn publish_view(&self, log: &mut Log, view: Arc<State>) -> Result<()> {
        *self.current.write().map_err(|_| {
            log.poisoned = true;
            Error::Unknown
        })? = view;
        Ok(())
    }

    // A panic while swapping views also poisons the enclosing log mutex.
    // Keep diagnostics and the queue's failure path available without
    // clearing either lock's poison or allowing further appends.
    fn log_or_halt(&self) -> std::sync::MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(|e| {
            let mut log = e.into_inner();
            log.poisoned = true;
            log
        })
    }
}
#[derive(Clone)]
pub struct Database(Arc<Inner>);
pub struct Session {
    live: Option<activity::Client>,
    worker: Option<u64>,
    prepared: prepared::Statements,
    pub(crate) db: Database,
    actor: String,
    generation: u64,
    selected: String,
    tx: Option<Txn>,
    expires: u64,
    agent: bool,
}
struct Savepoint {
    name: String,
    state: Arc<State>,
    changes: usize,
    staged: u64,
}

pub(crate) struct Txn {
    savepoints: Vec<Savepoint>,
    needs_rollback: bool,
    conflict_read: bool,
    correlation: Option<String>,
    statement: Option<Statement>,
    expires: Option<u64>,
    blob_writer: Option<BlobWriter>,
    impact: Option<Box<studio::Impact>>,
    pub(crate) pin: Option<crate::snapshots::Pin>,
    apply_ns: u64,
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
        Self::create_with_pages(path, password, PageOptions::default())
    }
    pub fn create_with_pages(
        path: impl AsRef<Path>,
        password: &str,
        options: PageOptions,
    ) -> Result<Self> {
        Self::create_with_limits(path, password, options, Default::default())
    }
    pub fn create_with_limits(
        path: impl AsRef<Path>,
        password: &str,
        options: PageOptions,
        limits: crate::StorageLimits,
    ) -> Result<Self> {
        Self::create_with_profile(
            path,
            password,
            crate::StorageProfile {
                pages: options,
                limits,
                ..Default::default()
            },
        )
    }
    pub fn create_with_profile(
        path: impl AsRef<Path>,
        password: &str,
        profile: crate::StorageProfile,
    ) -> Result<Self> {
        let admin = User::new(password, true, false)?;
        let mut log = Log::open(path.as_ref(), true)?;
        let changes = vec![
            Change::Account("admin".into(), admin),
            Change::AuditLimits(Default::default()),
        ];
        let mut s = State {
            pool: Pool::configured(profile),
            ..Default::default()
        };
        for change in &changes {
            s.change(change)?;
        }
        s.seq = log.commit(&changes)?;
        Ok(Self::wrap(log, s))
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_pages(path, PageOptions::default())
    }
    pub fn open_with_pages(path: impl AsRef<Path>, options: PageOptions) -> Result<Self> {
        Self::open_with_limits(path, options, Default::default())
    }
    pub fn open_with_limits(
        path: impl AsRef<Path>,
        options: PageOptions,
        limits: crate::StorageLimits,
    ) -> Result<Self> {
        Self::open_with_profile(
            path,
            crate::StorageProfile {
                pages: options,
                limits,
                ..Default::default()
            },
        )
    }
    pub fn open_with_profile(
        path: impl AsRef<Path>,
        profile: crate::StorageProfile,
    ) -> Result<Self> {
        Self::open_inner(path.as_ref(), false, profile)
    }
    pub fn inspect(path: impl AsRef<Path>) -> Result<Self> {
        Self::inspect_with_pages(path, PageOptions::default())
    }

    /// Observe startup without publishing a partially recovered database.
    /// Returning an error from the observer stops the open.
    pub fn open_with_progress(
        path: impl AsRef<Path>,
        profile: crate::StorageProfile,
        mut notify: impl FnMut(OpenProgress) -> Result<()>,
    ) -> Result<Self> {
        notify(OpenProgress::Checkpoint)?;
        let log = Log::access(path.as_ref(), false, false)?;
        Self::load_log(log, profile, false, Some(&mut notify)).map(|(db, _)| db)
    }
    pub fn inspect_with_pages(path: impl AsRef<Path>, options: PageOptions) -> Result<Self> {
        Self::inspect_with_limits(path, options, Default::default())
    }
    pub fn inspect_with_limits(
        path: impl AsRef<Path>,
        options: PageOptions,
        limits: crate::StorageLimits,
    ) -> Result<Self> {
        Self::inspect_with_profile(
            path,
            crate::StorageProfile {
                pages: options,
                limits,
                ..Default::default()
            },
        )
    }
    pub fn inspect_with_profile(
        path: impl AsRef<Path>,
        profile: crate::StorageProfile,
    ) -> Result<Self> {
        Self::open_inner(path.as_ref(), true, profile)
    }
    fn open_inner(path: &Path, readonly: bool, profile: crate::StorageProfile) -> Result<Self> {
        let log = Log::access(path, false, readonly)?;
        Self::load_log(log, profile, false, None).map(|(db, _)| db)
    }

    /// Inspect a verified WAL prefix and optionally checkpoint it into a fresh store.
    /// Only a wholly zero suffix at a frame boundary may be excluded. Even a
    /// successful integrity check cannot prove which writes preceded the damage.
    pub fn recover(
        source: &Path,
        destination: Option<&Path>,
        password: &str,
        profile: crate::StorageProfile,
    ) -> Result<V> {
        let log = Log::access(source, false, true)?;
        let (db, zeros) = Self::load_log(log, profile, true, None)?;
        let session = db.login("admin", password)?;
        let (wal, end, cut) = {
            let log = db.0.log.lock().map_err(|_| Error::Unknown)?;
            let wal = match &log.head {
                Some(head) => {
                    let stem = head
                        .split_whitespace()
                        .nth(1)
                        .ok_or_else(|| invalid("invalid manifest"))?;
                    format!("{stem}.wal")
                }
                None => "pulse.wal".into(),
            };
            (wal, log.bytes - zeros, log.cut)
        };
        let seq = db.snapshot().seq;
        // Compaction already enforces a fresh external directory, checks
        // the source and reopens the checkpoint for full integrity verification.
        let (integrity, copy) = match destination {
            Some(dest) => {
                let mut result = session.compact(dest)?;
                (result["before"].take(), result["after"].take())
            }
            None => (session.integrity()?, V::Null),
        };
        Ok(json!({
            "mode": if destination.is_some() { "recovered" } else { "preview" },
            "wal":wal, "checkpoint_seq":cut, "seq":seq, "valid_bytes":end,
            "zero_tail_bytes":zeros, "integrity":integrity, "copy_integrity":copy,
            "warning": (zeros > 0).then_some("Zeroed bytes may have replaced committed writes. Reconcile against external records before using the copy.")
        }))
    }

    fn load_log(
        mut log: Log,
        profile: crate::StorageProfile,
        recover: bool,
        progress: Option<&mut dyn FnMut(OpenProgress) -> Result<()>>,
    ) -> Result<(Self, u64)> {
        let path = log.dir.clone();
        let pool = Pool::configured(profile);
        let _ = pool.directory.set(Arc::new(log.dir.clone()));
        let mut s = log.load_checkpoint(pool)?;
        if let Some(policy) = &s.policy {
            policy.validate(&s)?;
        }
        s.rebuild_audit()?;
        if let Some(q) = &s.export {
            q.validate()?;
        }
        s.rebuild_outbox()?;
        let apply = |c: Vec<Change>, seq| s.replay_frame(&c, &path, seq);
        let zeros = if recover {
            log.replay_for_recovery(apply)?
        } else if let Some(notify) = progress {
            log.replay_with_progress(apply, notify)?;
            notify(OpenProgress::Finalize)?;
            0
        } else {
            log.replay(apply)?;
            0
        };
        s.validate_definitions()?;
        if !s.users.contains_key("admin") {
            fail!("bootstrap missing")
        }
        if !log.readonly {
            log.seal_recovery()?;
            log.clean_pending()?;
        }
        Ok((Self::wrap(log, s), zeros))
    }
    fn wrap(log: Log, s: State) -> Self {
        let _ = s.pool.directory.set(Arc::new(log.dir.clone()));
        if !log.readonly {
            s.clean_runs(&log.dir);
            let _ = s.pool.run_dir.set(log.dir.clone());
        }
        Self(Arc::new(Inner {
            retired: Retired::default(),
            drain: Default::default(),
            activity: Default::default(),
            statements: Default::default(),
            jobs: Default::default(),
            webhooks: Default::default(),
            logins: Default::default(),
            checkpoint: Mutex::new(()),
            migration: Mutex::new(()),
            maintenance: Default::default(),
            automatic: Default::default(),
            archive: Default::default(),
            snapshots: Default::default(),
            readonly: log.readonly,
            full: Condvar::new(),
            adaptive_groups: false,
            space: Condvar::new(),
            options: CommitOptions::default(),
            pending: Mutex::default(),
            dir: log.dir.clone(),
            log: Mutex::new(log),
            current: RwLock::new(Arc::new(s)),
        }))
    }
    /// Configure an exclusively owned handle before giving sessions to clients.
    pub fn with_commit_options(mut self, options: CommitOptions) -> Result<Self> {
        options.validate()?;
        Arc::get_mut(&mut self.0)
            .ok_or_else(|| invalid("database already shared"))?
            .options = options;
        Ok(self)
    }
    /// Let overlapping autocommits share the next flush after a slow sync.
    /// Explicit nonzero group waits take precedence.
    pub fn with_adaptive_groups(mut self, enabled: bool) -> Result<Self> {
        Arc::get_mut(&mut self.0)
            .ok_or_else(|| invalid("database already shared"))?
            .adaptive_groups = enabled;
        Ok(self)
    }
    /// Coordinate checkpoints and cleanup across stores and processes.
    /// Use the same private local directory for all stores sharing a disk.
    /// Zero fails immediately on contention. The maximum wait is 20 seconds.
    pub fn with_maintenance_dir(mut self, dir: impl AsRef<Path>, wait_ms: u64) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        if inner.readonly {
            fail!("read-only inspection")
        }
        inner.maintenance.coordinate(dir.as_ref(), wait_ms)?;
        Ok(self)
    }
    /// Pace checkpoint staging and reclamation using foreground write latency.
    /// Configure before sharing. The target is a signal, not a deadline.
    pub fn with_adaptive_maintenance(mut self, target_ms: u64) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        if inner.readonly {
            fail!("read-only inspection")
        }
        inner.maintenance.adapt(target_ms)?;
        Ok(self)
    }
    pub fn with_webhooks(mut self, policy: crate::WebhookRegistry) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        if inner.readonly {
            fail!("read-only inspection")
        }
        inner.webhooks = Arc::new(policy);
        Ok(self)
    }
    #[cfg(feature = "network")]
    pub(crate) fn webhook_registry(&self) -> Arc<crate::WebhookRegistry> {
        self.0.webhooks.clone()
    }
    /// Set a separate per-store column scan allowance before sharing the database.
    /// Explicit shared memory limits and a disabled page cache still take precedence.
    pub fn with_scan_cache_bytes(mut self, bytes: usize) -> Result<Self> {
        Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        self.snapshot()
            .pool
            .scan_budget
            .set(Arc::new(crate::budget::Budget::new(Some(bytes as u64))))
            .map_err(|_| invalid("scan budget already configured"))?;
        Ok(self)
    }
    pub fn page_stats(&self) -> Result<V> {
        self.snapshot().page_stats()
    }
    fn monitor_stats(&self) -> Result<V> {
        let log = self.0.log_or_halt();
        let state = self.snapshot();
        let depth = self
            .0
            .pending
            .lock()
            .map_err(|_| Error::Unknown)?
            .jobs
            .len();
        let auto = self.0.automatic.report(&log);
        let export = self.0.archive.report(&state);
        let history = state.history_stats();
        let queue = state.outbox_report();
        Ok(json!({
          "halted":log.poisoned,"queue_depth":depth,
          "writes":{"frames":log.writes.frames,"flushes":log.writes.flushes,"sync_ns":log.writes.sync_ns},
          "automatic":{"wal_bytes":auto["wal_bytes"],"rotations":auto["rotations"],"retired":auto["retired"],"cleanup_pending":auto["cleanup_pending"],"rotation_errors":auto["rotation"]["errors"],"reclamation_errors":auto["reclamation"]["errors"]},
          "audit_export":{"attached":export["attached"],"pending":export["pending"],"bytes":export["bytes"],"max_bytes":export["max_bytes"],"max_records":export["max_records"],"failures":export["worker"]["failures"]},
          "deliveries":{"pending":queue["pending"],"records":queue["records"],"reserved_bytes":queue["reserved_bytes"],"oldest_ms":queue["oldest_ms"],"dead_letters":state.outbox.dead_letters,"max_pending":queue["limits"]["max_pending"],"max_bytes":queue["limits"]["max_bytes"]},
          "history":{"events":history["events"],"audit":history["audit"],"receipts":history["receipts"]}
        }))
    }
    pub fn write_stats(&self) -> Result<V> {
        let log = self.0.log_or_halt();
        let queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
        Ok(
            json!({"options":self.0.options,"adaptive_groups":self.0.adaptive_groups,"writes":log.writes,"halted":log.poisoned,"publishing":log.mirror.is_some(),
            "queue_depth":queue.jobs.len(),"peak_queue":queue.peak,"waiting_decisions":queue.waiting_decisions,
            "maintenance":self.0.maintenance.stats(),
            "automatic":self.0.automatic.report(&log),
            "audit_export":self.0.archive.report(&self.snapshot()),
            "blob_directory":self.snapshot().pool.blobs.stats(),
            "checkpoint":log.checkpoint_stats,"pages":self.page_stats()?,"history":self.snapshot().history_stats(),"snapshots":self.0.snapshots.summary()}),
        )
    }
    pub(crate) fn snapshot(&self) -> Arc<State> {
        self.0
            .current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn login(&self, user: &str, password: &str) -> Result<Session> {
        let _permit = self.enter()?;
        let user = name(user).map_err(|_| Error::Denied)?;
        let s = self.snapshot();
        let candidate = s
            .users
            .get(&user)
            .filter(|u| u.active && !u.role && !s.expired(&user));
        // Use the existing bootstrap verifier for absent/disabled accounts.
        // Its result can never authorize a missing principal.
        let mut checked = false;
        let attempt = self.0.logins.check(&user, || {
            checked = true;
            let verifier = candidate.or_else(|| s.users.get("admin"));
            verifier.is_some_and(|u| u.verify(password)) && candidate.is_some()
        });
        if checked && s.policy.is_some() {
            let who = if s.users.contains_key(&user) {
                user.as_str()
            } else {
                "[unknown]"
            };
            self.record_access(
                who,
                false,
                s.tenant(&user),
                "login",
                if attempt.is_ok() {
                    "authenticated"
                } else {
                    "denied"
                },
                None,
            )?;
        }
        attempt?;
        let u = candidate.ok_or(Error::Denied)?;
        let live = self.snapshot();
        if live.expired(&user)
            || live
                .users
                .get(&user)
                .is_none_or(|current| !current.active || current.generation != u.generation)
        {
            return Err(Error::Denied);
        }
        let expires = now() + 3600;
        Ok(Session {
            live: Some(activity::Client::new(self, &user, u.generation, expires)),
            worker: None,
            prepared: Default::default(),
            db: self.clone(),
            actor: user,
            generation: u.generation,
            selected: String::new(),
            tx: None,
            expires,
            agent: u.ai,
        })
    }
    pub(crate) fn publish(&self, tx: Txn) -> Result<u64> {
        self.publish_worker(tx, None)
    }
    fn publish_worker(&self, mut tx: Txn, worker: Option<u64>) -> Result<u64> {
        if tx.changes.is_empty() {
            return Ok(tx.s.seq);
        }
        let _request = self.0.maintenance.foreground();
        // Drain large schema deltas on immutable snapshots before taking the writer gate.
        tx.prepare_schema(self)?;
        let originals = tx.changes.len();
        tx.check_cancel()?;
        tx.events(&self.0.webhooks)?;
        // The guard keeps these names protected while syncing outside
        // the WAL lock. A later conflict can leave only unreferenced files.
        if tx.blob_writer.is_some() {
            tx.s.pool.blobs.sync(&self.0.dir)?;
        }
        let mut rounds = 0;
        let mut log = loop {
            let log = self.0.log.lock().map_err(|_| Error::Unknown)?;
            if log.poisoned {
                return Err(Error::Unknown);
            }
            // A whole group can land between the last pass and acquiring
            // the gate. Never turn that race into a large locked scan.
            if tx.s.seq != log.seq
                && rounds < 64
                && !tx.pinned()
                && (matches!(tx.changes.first(), Some(Change::Ddl(_)))
                    || tx.key_validation().is_some())
            {
                let live = self.snapshot();
                let target = tx.validation_table();
                // Drain moderate bursts off-gate first, then allow the usual
                // bounded final pass to avoid chasing small writes forever.
                let cap = if target.is_some() && rounds < 4 {
                    32
                } else {
                    256
                };
                let parent = tx
                    .key_validation()
                    .and_then(|plan| plan.foreign)
                    .map(|fk| fk.parent.as_str());
                let mut trimmed = false;
                for t in [target, parent].into_iter().flatten() {
                    trimmed |= live
                        .streams
                        .trimmed
                        .get(t)
                        .map(|id| crate::streams::position(id))
                        .transpose()?
                        .is_some_and(|p| p.0 > tx.base.seq);
                }
                if (trimmed && (rounds < 4 || !tx.small_key_delta(&live)?))
                    || live.events.len() > cap
                        && live.events[live.events.len() - cap - 1].seq > tx.base.seq
                {
                    drop(log);
                    tx.prepare_schema(self)?;
                    rounds += 1;
                    continue;
                }
            }
            break log;
        };
        if tx.s.seq != log.seq {
            tx.changes.truncate(originals);
            tx.rebase(self.snapshot())?;
            tx.events(&self.0.webhooks)?;
        } else {
            // A checkpoint can replace the physical base without advancing seq.
            // Keep the new layout even for an already open explicit transaction.
            let mut current = self.snapshot();
            if !Arc::ptr_eq(&tx.base, &current) && tx.key_validation().is_some() {
                tx.catch_up_key(current, false)?;
            } else if !Arc::ptr_eq(&tx.base, &current) {
                if tx.rewrites_rows() {
                    return Err(Error::Conflict);
                }
                for change in &tx.changes {
                    tx.check_cancel()?;
                    if let Change::Index(t, c) = change {
                        let prepared = tx.s.get(t)?.idx.get(c).and_then(pages::Rows::initial_run);
                        Arc::make_mut(&mut current).create_index_with(
                            t,
                            c,
                            prepared,
                            tx.statement.as_ref(),
                        )?;
                    } else {
                        Arc::make_mut(&mut current).change(change)?;
                    }
                }
                tx.s = current;
            }
        }
        if let Some(id) = worker {
            let mut job = tx.s.jobs.get(&id).ok_or(Error::Conflict)?.finished(None);
            job.catch_up_rounds = rounds;
            tx.put(Change::Job(id, job))?;
        }
        if tx.s.expired(&tx.actor) || tx.expires.is_some_and(|end| now() >= end) {
            return Err(Error::Denied);
        }
        if let Some(s) = &tx.statement {
            s.seal()?;
        }
        let seq = log.commit(&tx.changes)?;
        tx.s.published_runs(&tx.changes);
        Arc::make_mut(&mut tx.s).seq = seq;
        self.0.publish_view(&mut log, tx.s)?;
        Ok(seq)
    }
    pub(crate) fn begin(&self, actor: String, db: String, agent: bool) -> Txn {
        Txn::reader(self.snapshot(), actor, db, agent, self.0.dir.clone())
    }
}
impl Txn {
    pub(crate) fn reader(
        base: Arc<State>,
        actor: String,
        db: String,
        agent: bool,
        dir: PathBuf,
    ) -> Self {
        Txn {
            conflict_read: false,
            savepoints: Vec::new(),
            needs_rollback: false,
            correlation: None,
            statement: None,
            expires: None,
            blob_writer: None,
            impact: None,
            pin: None,
            actor,
            db,
            dir,
            s: base.clone(),
            base,
            changes: vec![],
            apply_ns: 0,
            agent,
        }
    }
}
impl Database {
    // A caller drains the group under the same ordered lock as explicit
    // transactions and checkpoints. Never report a result based on tentative
    // predecessors until their sync and publication have succeeded.
    fn grouped(&self, session: &Session, q: V, statement: Option<&Statement>) -> Result<V> {
        let _request = self.0.maintenance.foreground();
        let mut queue = self.reserve(1)?;
        let rx = queue.push(session, q, statement);
        let lead = self.admit(queue);
        self.finish_write(rx, lead)
    }
    fn reserve(&self, count: usize) -> Result<std::sync::MutexGuard<'_, Queue>> {
        let queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
        // Reserve the next free slot for a mandatory decision already waiting
        // on saturation. New pipelines may still use the remaining capacity.
        if queue.occupied() + count + queue.waiting_decisions.min(1) > 128 {
            fail!("writer queue full")
        }
        Ok(queue)
    }
    fn admit(&self, mut queue: std::sync::MutexGuard<'_, Queue>) -> bool {
        queue.observe_depth();
        let options = self.0.options;
        if self.0.adaptive_groups || options.wait_us > 0 && queue.jobs.len() >= options.max_group {
            self.0.full.notify_one();
        }
        !std::mem::replace(&mut queue.active, true)
    }
    // A pipeline occupies contiguous FIFO positions. Each frame has its
    // own validation and outcome. Drain every receiver even after an error:
    // a later one might inherit leadership after a group split.
    fn pipeline(&self, session: &Session, mut q: V) -> Result<V> {
        if session.agent || session.tx.is_some() {
            return Err(Error::Denied);
        }
        let V::Array(mut commands) = q["commands"].take() else {
            fail!("expected pipeline commands")
        };
        if q.as_object().is_none_or(|o| o.len() != 2)
            || !(1..=32).contains(&commands.len())
            || commands.iter().any(|c| {
                c.get("statement_id").is_some()
                    || c.get("statement_timeout_ms").is_some()
                    || c.get("operation_seq").is_some() && c.get("operation_id").is_none()
            })
            || serde_json::to_writer(crate::commit::JsonBudget(4 << 20), &commands).is_err()
        {
            fail!("expected 1..32 independent writes within 4 MiB")
        }
        // Bind the entire envelope before reserving any FIFO slots. Never
        // dispatch arbitrary session commands from the commit coordinator.
        let has_sql = commands.iter().any(|c| c["op"] == "sql");
        let state = has_sql.then(|| self.snapshot());
        let mut budget = crate::commit::JsonBudget((4 << 20) - commands.len() - 1);
        for c in &mut commands {
            match text(c, "op")? {
                "sql" => {
                    if c.as_object().unwrap().keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "op" | "sql" | "params" | "operation_id" | "operation_seq"
                        )
                    }) {
                        fail!("unsupported pipeline SQL option")
                    }
                    let mut bound = crate::sql::parse(text(c, "sql")?, &c["params"])?;
                    crate::sql::bind_target(&mut bound, state.as_ref().unwrap(), &session.selected);
                    if !matches!(
                        bound["op"].as_str(),
                        Some(
                            "insert"
                                | "insert_many"
                                | "upsert"
                                | "update"
                                | "update_set"
                                | "increment"
                                | "decrement"
                        )
                    ) || bound.get("returning").is_some()
                    {
                        fail!("pipeline SQL requires INSERT or UPDATE without RETURNING")
                    }
                    for key in ["operation_id", "operation_seq"] {
                        if let Some(value) = c.get_mut(key) {
                            bound[key] = value.take();
                        }
                    }
                    *c = bound;
                }
                "atomic"
                    if c.get("versions").is_none()
                        && c["commands"].as_array().is_some_and(|steps| {
                            (1..=64).contains(&steps.len())
                                && steps.iter().all(|step| {
                                    matches!(
                                        step["op"].as_str(),
                                        Some(
                                            "guard"
                                                | "insert"
                                                | "update"
                                                | "decrement"
                                                | "increment"
                                        )
                                    )
                                })
                        }) => {}
                "insert" | "update" | "patch" | "increment" => {}
                _ => fail!("unsupported pipeline member"),
            }
            if has_sql {
                serde_json::to_writer(&mut budget, &c)
                    .map_err(|_| invalid("bound pipeline exceeds 4 MiB"))?;
            }
        }
        drop(state);
        let _request = self.0.maintenance.foreground();
        let mut queue = self.reserve(commands.len())?;
        let receivers: Vec<_> = commands
            .into_iter()
            .map(|q| queue.push(session, q, None))
            .collect();
        let lead = self.admit(queue);
        let mut replies = Vec::with_capacity(receivers.len());
        for (i, rx) in receivers.into_iter().enumerate() {
            replies.push(match self.finish_write(rx, i == 0 && lead) {
                Ok(v) => json!({"ok":v}),
                Err(e) => json!({"error":e.code()}),
            });
        }
        Ok(V::Array(replies))
    }
    fn finish_write(&self, rx: mpsc::Receiver<Notice>, lead: bool) -> Result<V> {
        if !lead {
            let _waiting = self.0.activity.commits.wait();
            match rx.recv().map_err(|_| Error::Unknown)? {
                Notice::Done(result) => return result,
                Notice::Lead => {}
            }
        }
        let handoff = Handoff(&self.0);
        {
            let _holder = self.0.activity.commits.hold();
            self.drain_group()?;
        }
        drop(handoff);
        match rx.recv().map_err(|_| Error::Unknown)? {
            Notice::Done(result) => result,
            Notice::Lead => Err(Error::Unknown),
        }
    }
    fn drain_group(&self) -> Result<()> {
        let options = self.0.options;
        let mut log = self.0.log_or_halt();
        if log.poisoned {
            for w in self
                .0
                .pending
                .lock()
                .map_err(|_| Error::Unknown)?
                .jobs
                .drain(..)
            {
                let _ = w.reply.send(Notice::Done(Err(Error::Unknown)));
            }
            return Err(Error::Unknown);
        }
        let mut timing = WriteStats::default();
        if options.wait_us > 0 && options.max_group > 1 {
            let queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
            if let Some(first) = queue.jobs.front() {
                let target = options.max_group;
                let remaining =
                    Duration::from_micros(options.wait_us).saturating_sub(first.queued.elapsed());
                if !remaining.is_zero() && queue.jobs.len() < target {
                    let start = Instant::now();
                    drop(
                        self.0
                            .full
                            .wait_timeout_while(queue, remaining, |q| q.jobs.len() < target)
                            .map_err(|_| Error::Unknown)?,
                    );
                    let actual = start.elapsed();
                    timing.waits = 1;
                    timing.wait_ns = nanos(actual);
                    timing.max_overshoot_ns = nanos(actual.saturating_sub(remaining));
                }
            }
        }
        let mut state = self.snapshot();
        let start_seq = state.seq;
        let mut sync_blobs = false;
        let mut replies = Vec::with_capacity(options.max_group.min(4));
        let mut buf = std::mem::take(&mut log.buffer);
        buf.clear();
        let adaptive = self.0.adaptive_groups && options.wait_us == 0 && options.max_group > 1;
        let mut oldest = None;
        for _ in 0..options.max_group {
            let offset = buf.len();
            let job = {
                let mut queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
                // Prepare ready work while clients return. Only park on an
                // empty queue, against the original deadline, and only if
                // there is already a frame worth sharing a sync with.
                if adaptive
                    && queue.jobs.is_empty()
                    && offset > 0
                    && let Some(first) = oldest
                {
                    let (target, remaining) =
                        queue.adaptive_wait(first, Instant::now(), options.max_group);
                    if replies.len() < target && !remaining.is_zero() {
                        let start = Instant::now();
                        (queue, _) = self
                            .0
                            .full
                            .wait_timeout_while(queue, remaining, |q| q.jobs.is_empty())
                            .map_err(|_| Error::Unknown)?;
                        let actual = start.elapsed();
                        timing.waits += 1;
                        timing.wait_ns += nanos(actual);
                        timing.max_overshoot_ns = timing
                            .max_overshoot_ns
                            .max(nanos(actual.saturating_sub(remaining)));
                    }
                }
                let Some(job) = queue.jobs.pop_front() else {
                    break;
                };
                oldest.get_or_insert(job.queued);
                queue.deferred_slot = offset > 0;
                job
            };
            let queued = nanos(job.queued.elapsed());
            let mut times = Preparation::default();
            let start = Instant::now();
            let prepared = match &job.item {
                Item::Mutation(w) => self.prepare(w, &state, &mut buf, &mut times),
                Item::Decision(entry) => {
                    Self::prepare_decision(entry, &state, &mut buf, &mut times)
                }
            };
            match prepared {
                Err(e) => replies.push((job.reply, Err(e))),
                Ok((next, v, external)) => {
                    // A frame cannot be split. Defer it to the next group and
                    // revalidate if an explicit commit intervenes.
                    if offset > 0 && buf.len() > options.max_bytes {
                        buf.truncate(offset);
                        let mut queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
                        queue.deferred_slot = false;
                        queue.jobs.push_front(job);
                        queue.observe_depth();
                        break;
                    }
                    // A later job can depend on this tentative state. Seal
                    // before exposing it, only after ruling out deferral.
                    if let Item::Mutation(w) = &job.item
                        && let Some(s) = &w.statement
                        && let Err(e) = s.seal()
                    {
                        buf.truncate(offset);
                        replies.push((job.reply, Err(e)));
                        continue;
                    }
                    if buf.len() > offset {
                        if matches!(job.item, Item::Decision(_)) {
                            timing.audit_frames += 1;
                            timing.audit_queue_ns += queued;
                            timing.audit_bytes += (buf.len() - offset) as u64;
                        }
                        sync_blobs |= external;
                        timing.queue_ns += queued;
                        timing.prepare_ns += nanos(start.elapsed());
                        timing.apply_ns += times.apply_ns;
                        timing.events_ns += times.events_ns;
                        timing.encode_ns += times.encode_ns;
                    }
                    state = next;
                    replies.push((job.reply, Ok(v)));
                    if buf.len() >= options.max_bytes {
                        break;
                    }
                }
            }
        }
        self.0.space.notify_all();
        if !buf.is_empty() {
            let frames = state.seq - start_seq - timing.audit_frames;
            if sync_blobs && let Err(error) = state.pool.blobs.sync(&self.0.dir) {
                for (reply, _) in replies {
                    let _ = reply.send(Notice::Done(Err(invalid(
                        "blob directory sync failed before commit",
                    ))));
                }
                return Err(error);
            }
            let Ok((append, sync)) = log.append(&buf, state.seq) else {
                for (reply, _) in replies {
                    let _ = reply.send(Notice::Done(Err(Error::Unknown)));
                }
                return Err(Error::Unknown);
            };
            let begin = Instant::now();
            self.0.publish_view(&mut log, state)?;
            let stats = &mut log.writes;
            stats.publish_ns += nanos(begin.elapsed());
            stats.flushes += 1;
            stats.groups += u64::from(frames != 0);
            stats.audit_groups += u64::from(timing.audit_frames != 0);
            stats.audit_frames += timing.audit_frames;
            stats.mixed_groups += u64::from(frames > 0 && timing.audit_frames > 0);
            if frames + timing.audit_frames > 1 {
                stats.shared_audit_frames += timing.audit_frames;
            }
            stats.audit_queue_ns += timing.audit_queue_ns;
            stats.audit_bytes += timing.audit_bytes;
            stats.peak_audit_group = stats.peak_audit_group.max(timing.audit_frames);
            stats.waits += timing.waits;
            stats.wait_ns += timing.wait_ns;
            stats.max_overshoot_ns = stats.max_overshoot_ns.max(timing.max_overshoot_ns);
            stats.frames += frames;
            stats.bytes += buf.len() as u64 - timing.audit_bytes;
            stats.peak_group = stats.peak_group.max(frames as usize);
            stats.queue_ns += timing.queue_ns;
            stats.prepare_ns += timing.prepare_ns;
            stats.apply_ns += timing.apply_ns;
            stats.events_ns += timing.events_ns;
            stats.encode_ns += timing.encode_ns;
            stats.append_ns += append;
            stats.sync_ns += sync;
            stats.append_histogram.observe(append);
            stats.sync_histogram.observe(sync);
            stats.prepare_histogram.observe(timing.prepare_ns);
            if self.0.adaptive_groups {
                let mut queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
                let writers = queue.jobs.len() + replies.len();
                queue.recent = (writers > 1 && sync >= 500_000).then(|| {
                    (
                        Instant::now(),
                        writers,
                        Queue::adaptive_budget_us(writers, sync),
                    )
                });
            }
        }
        if buf.capacity() <= 1 << 20 {
            log.buffer = buf;
        }
        for (reply, result) in replies {
            let _ = reply.send(Notice::Done(result));
        }
        Ok(())
    }
    fn prepare(
        &self,
        w: &Mutation,
        base: &Arc<State>,
        buf: &mut Vec<u8>,
        times: &mut Preparation,
    ) -> Result<(Arc<State>, V, bool)> {
        if let Some(s) = &w.statement {
            s.check()?;
        }
        let u = base.users.get(&w.actor).ok_or(Error::Denied)?;
        let deadline = base.grant_deadline(&w.actor);
        if u.generation != w.generation || !u.active || base.expired(&w.actor) || now() >= w.expires
        {
            return Err(Error::Denied);
        }
        let mut tx = Txn {
            conflict_read: false,
            savepoints: Vec::new(),
            needs_rollback: false,
            correlation: None,
            statement: w.statement.clone(),
            expires: Some(w.expires),
            blob_writer: None,
            impact: None,
            pin: None,
            actor: w.actor.clone(),
            db: w.db.clone(),
            dir: self.0.dir.clone(),
            s: base.clone(),
            base: base.clone(),
            changes: Vec::new(),
            apply_ns: 0,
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
            if w.q["op"] == "atomic" {
                canonical = json!([w.db, canonical]);
            } else if w.q["op"] != "execute" {
                canonical["table"] = json!(tx.target(&w.q)?);
            }
            let hash = if base.policy.is_some() {
                digest(&serde_json::to_vec(&(
                    canonical,
                    w.agent,
                    u,
                    base.revision(),
                    deadline,
                ))?)
            } else {
                digest(&serde_json::to_vec(&(canonical, w.agent, u))?)
            };
            if let Some(r) = base.receipts.get(&k) {
                if r["hash"] != hash {
                    fail!("operation id already used")
                }
                if now() >= deadline {
                    return Err(Error::Denied);
                }
                return Ok((base.clone(), r["response"].clone(), false));
            }
            base.check_window(&w.q)?;
            receipt = Some((k, hash));
        }
        let v = tx.execute(&w.q)?;
        if let Some((k, hash)) = receipt {
            tx.put(Change::Receipt(k, json!({"hash":hash,"response":v})))?;
        }
        times.apply_ns = tx.apply_ns;
        let begin = Instant::now();
        tx.events(&self.0.webhooks)?;
        if base.expired(&w.actor) || now() >= w.expires.min(deadline) {
            return Err(Error::Denied);
        }
        times.events_ns = nanos(begin.elapsed());
        if tx.changes.is_empty() {
            return Ok((base.clone(), v, false));
        }
        let begin = Instant::now();
        Log::encode_into(buf, base.seq + 1, &tx.changes)?;
        times.encode_ns = nanos(begin.elapsed());
        Arc::make_mut(&mut tx.s).seq = base.seq + 1;
        Ok((tx.s, v, tx.blob_writer.is_some()))
    }
    pub fn stats(&self) -> Result<V> {
        let log = self.0.log.lock().map_err(|_| Error::Unknown)?;
        let s = self.snapshot();
        Ok(
            json!({"seq":s.seq,"wal_bytes":log.bytes,"tables":s.tables.len(),"rows":s.tables.values().map(|t|t.rows.len()).sum::<usize>(),"events":s.events.len(),"pending":s.pending_hooks.len()}),
        )
    }
}
impl Session {
    #[cfg(feature = "network")]
    pub(crate) fn fork_agent(&self) -> Self {
        self.fork_session().as_agent()
    }
    pub(crate) fn fork_session(&self) -> Self {
        Self {
            live: self.live.as_ref().map(activity::Client::fork),
            worker: None,
            prepared: Default::default(),
            db: self.db.clone(),
            actor: self.actor.clone(),
            generation: self.generation,
            selected: self.selected.clone(),
            tx: None,
            expires: self.expires,
            agent: self.agent,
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
        let _permit = self.db.enter()?;
        self.checkpoint_inner(|| Ok(()), || Ok(()))
    }
    /// Inspect or retire superseded checkpoints while reads and writes continue.
    pub fn reclaim(&self, apply: bool) -> Result<V> {
        self.reclaim_with_options(ReclaimOptions {
            apply,
            ..Default::default()
        })
    }
    /// Limit cleanup work, pace verification or include external payloads.
    pub fn reclaim_with_options(&self, options: ReclaimOptions) -> Result<V> {
        let _permit = self.db.enter()?;
        self.reclaim_inner(options)
    }
    fn reclaim_inner(&self, options: ReclaimOptions) -> Result<V> {
        self.db
            .reclaim_with_authority(options, || self.authorized_admin())
    }
    fn checkpoint_inner(
        &self,
        after_cut: impl FnOnce() -> Result<()>,
        before_switch: impl FnOnce() -> Result<()>,
    ) -> Result<u64> {
        self.db.rotate_with_authority(
            || self.authorized_admin(),
            after_cut,
            before_switch,
            false,
            || Ok(()),
        )
    }
}
impl Database {
    // Never pin another snapshot waiting for a competing rotation or reclaim.
    fn checkpoint_guard(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        let guard = self.0.checkpoint.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => Error::MaintenanceBusy,
            std::sync::TryLockError::Poisoned(_) => Error::Unknown,
        })?;
        self.0.retired.drain();
        Ok(guard)
    }
    fn reclaim_with_authority(
        &self,
        options: ReclaimOptions,
        authorize: impl Fn() -> Result<Arc<State>>,
    ) -> Result<V> {
        authorize()?;
        let inner = &self.0;
        if options.apply && inner.readonly {
            fail!("read-only inspection")
        }
        let _guard = self.checkpoint_guard()?;
        let _permit = inner.maintenance.enter()?;
        let state = authorize()?;
        let mut plan = {
            let mut log = inner.log.lock().map_err(|_| Error::Unknown)?;
            Reclaim::capture(&mut log, &state.pool.blobs, options)?
        };
        plan.pacer = inner.maintenance.pacer();
        let pinned = state.pool.pinned()?;
        plan.run(
            &inner.dir,
            &pinned,
            || {
                authorize()?;
                if inner.log.lock().map_err(|_| Error::Unknown)?.poisoned {
                    return Err(Error::Unknown);
                }
                Ok(())
            },
            || Ok(()),
        )
    }
    fn rotate_with_authority(
        &self,
        authorize: impl Fn() -> Result<Arc<State>>,
        after_cut: impl FnOnce() -> Result<()>,
        before_switch: impl FnOnce() -> Result<()>,
        compact: bool,
        during_switch: impl FnOnce() -> Result<()>,
    ) -> Result<u64> {
        authorize()?;
        let inner = &self.0;
        let _guard = self.checkpoint_guard()?;
        let _permit = inner.maintenance.enter()?;
        let started = Instant::now();
        let lock = || inner.log.lock().map_err(|_| Error::Unknown);
        let log = lock()?;
        let cut_wait_us = started.elapsed().as_micros() as u64;
        let mut copy_wait = std::time::Duration::ZERO;
        let mut catchup_wait = std::time::Duration::ZERO;
        let begin = Instant::now();
        if log.readonly || log.poisoned {
            return Err(Error::Unknown);
        }
        let state = authorize()?;
        if state.seq != log.seq {
            return Err(Error::Unknown);
        }
        let offset = log.bytes;
        let _pin = inner.snapshots.pin(&state, true);
        drop(log);
        let mut held = begin.elapsed();
        if inner
            .dir
            .join(format!("gen-{:020}.active", state.seq))
            .try_exists()?
        {
            return Ok(state.seq);
        }
        after_cut()?;
        let mut stage = Checkpoint::stage(&inner.dir, &state, inner.maintenance.pacer(), compact)?;
        stage.pages.stage_us = started.elapsed().as_micros() as u64;
        let mut synced_names = false;
        let mut carried = state.clone();
        // Amortize waits for the writer mutex when catching up a long
        // WAL. Keep the final locked copy at the original CHUNK ceiling.
        let copy_size = if stage.segment_bytes >= 8 << 20 && state.pool.memory.is_none() {
            1 << 20
        } else {
            CHUNK
        };
        let mut buf = vec![0; copy_size];
        let mut through = offset;
        let mut hook = Some(before_switch);
        // Copy immutable committed bytes in bounded pieces. The current WAL
        // remains authoritative until the new continuation is complete.
        let (mut log, begin) = loop {
            if through - offset > 512 << 20 {
                fail!("checkpoint cannot keep up with writes")
            }
            let waiting = Instant::now();
            let mut log = lock()?;
            copy_wait += waiting.elapsed();
            let begin = Instant::now();
            let len = log.read_committed(through, &mut buf)?;
            #[cfg(test)]
            {
                stage.disk_full = matches!(log.fault, Some(Fault::ContinuationFull));
            }
            drop(log);
            held += begin.elapsed();
            stage.append(&buf[..len])?;
            through += len as u64;
            if len == buf.len() {
                continue;
            }
            let sync_start = Instant::now();
            if synced_names {
                stage.sync_wal()?;
            } else {
                stage.sync_files(&inner.dir)?;
                synced_names = true;
            }
            stage.pages.continuation_sync_us += sync_start.elapsed().as_micros() as u64;
            let snapshot = self.snapshot();
            pages::advance(&mut stage.view, &carried, &snapshot)?;
            carried = snapshot;
            if let Some(f) = hook.take() {
                f()?;
            }
            let waiting = Instant::now();
            let log = lock()?;
            catchup_wait += waiting.elapsed();
            let begin = Instant::now();
            if log.poisoned || log.bytes < through {
                return Err(Error::Unknown);
            }
            if log.bytes - through <= CHUNK as u64 {
                break (log, begin);
            }
            drop(log);
            held += begin.elapsed();
        };
        authorize()?;
        let (end, latest) = (log.bytes, log.seq);
        if end != through {
            let len = log.read_committed(through, &mut buf)?;
            stage.append(&buf[..len])?;
        }
        let segment_bytes = stage.segment_bytes;
        let latest_view = self.snapshot();
        if latest_view.seq != latest {
            return Err(Error::Unknown);
        }
        pages::advance(&mut stage.view, &carried, &latest_view)?;
        stage.view.blob_epoch = Arc::new(());
        let view = Arc::new(std::mem::take(&mut stage.view));
        // Install the logically identical base while both WAL cursors are
        // aligned. Later DDL and writes then build on the new base directly.
        stage.mirror(&mut log)?;
        inner.publish_view(&mut log, view)?;
        latest_view.pool.blobs.rotate(&latest_view.blob_epoch);
        drop(log);
        held += begin.elapsed();
        // Keep the checkpoint/reclamation guard, but allow durable writes
        // to both recovery paths during the tail sync and manifest barriers.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if end != through {
                let t = Instant::now();
                stage.sync_wal().map_err(|_| Error::Unknown)?;
                stage.pages.tail_sync_us = t.elapsed().as_micros() as u64;
                stage.pages.continuation_sync_us += stage.pages.tail_sync_us;
            }
            during_switch()?;
            let start = Instant::now();
            let published = stage.publish(&inner.dir)?;
            Ok::<_, Error>((published, start.elapsed().as_micros() as u64))
        }));
        let waiting = Instant::now();
        let mut log = inner.log_or_halt();
        let begin = Instant::now();
        let handoff_wait_us = waiting.elapsed().as_micros() as u64;
        if log.mirror.take().is_none() || log.poisoned {
            log.poisoned = true;
            return Err(Error::Unknown);
        }
        log.poisoned = true;
        let (published, publish_us) = result.ok().and_then(Result::ok).ok_or(Error::Unknown)?;
        let published_seq = log.seq;
        let mut pages = published.activate(&mut log, published_seq)?;
        pages.publish_us = publish_us;
        latest_view.pool.samples.calibrate(&pages);
        log.checkpoint_stats = CheckpointStats {
            pages,
            seq: state.seq,
            published_seq,
            mirrored_commits: published_seq - latest,
            handoff_wait_us,
            cut_wait_us,
            copy_wait_us: copy_wait.as_micros() as u64,
            catchup_wait_us: catchup_wait.as_micros() as u64,
            elapsed_ns: nanos(started.elapsed()),
            lock_ns: nanos(held + begin.elapsed()),
            segment_bytes,
            copied_bytes: end - offset,
            final_copy_bytes: end - through,
        };
        drop(log);
        state.retire_runs(&inner.dir);
        let seq = state.seq;
        if segment_bytes >= 8 << 20
            && state.pool.metadata.ceiling() == u64::MAX
            && state.pool.memory.is_none()
        {
            drop(_pin);
            // Publication, mirror teardown and run retirement are complete.
            // If spawning fails the closure is dropped on this thread.
            let task = std::thread::Builder::new()
                .name("pulse-retire".into())
                .spawn(move || drop((latest_view, carried, state)));
            *inner.retired.0.lock().unwrap_or_else(|e| e.into_inner()) = task.ok();
        }
        Ok(seq)
    }
}
impl Session {
    pub fn integrity(&self) -> Result<V> {
        let _permit = self.db.enter()?;
        let state = self.authorized_admin()?;
        Self::verify_state(&state, &self.db.0.dir)
    }
    fn verify_state(state: &State, dir: &Path) -> Result<V> {
        let mut payloads = 0;
        let mut checked = std::collections::BTreeSet::new();
        let mut rows = 0;
        for tab in state.tables.values() {
            tab.verify_indexes()?;
            for entry in tab.rows.integrity_rows() {
                let ((k, _, r), ids) = entry?;
                payloads += ids.len();
                for id in ids {
                    if checked.insert(id.clone()) {
                        verify_payload(dir, &id)?;
                    }
                }
                if key(&tuple(&tab.schema.pk, |c| r.get(c))
                    .ok_or_else(|| invalid("missing primary key"))?)?
                    != k
                {
                    fail!("primary key mismatch")
                }
                if tab.duplicate(&k, |c| r.get(c), |_| true)? {
                    return Err(Error::DuplicateKey);
                }
                tab.schema.rules.check(dir, |c| r.get(c))?;
                for f in &tab.schema.foreign {
                    if let Some(v) = tuple(&f.col, |c| r.get(c))
                        && state
                            .get(&f.parent)?
                            .lookup(&f.target, &v)?
                            .next()
                            .transpose()?
                            .is_none()
                    {
                        fail!("orphan foreign key")
                    }
                }
                for (_, v) in r.iter() {
                    if v.get("$pulse").is_some() {
                        let id = text(v, "$pulse")?;
                        if checked.insert(id.to_owned()) {
                            expand(dir, v)?;
                        }
                        payloads += 1;
                    }
                }
                rows += 1;
            }
        }
        let mut bytes = 0u64;
        let mut historical = 0u64;
        let mut historical_bytes = 0u64;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let blob = name.len() == 64 && name.bytes().all(|c| c.is_ascii_hexdigit());
            if blob
                || name == "pulse.wal"
                || name.starts_with("gen-")
                    && [".wal", ".seg", ".active", ".retired"]
                        .iter()
                        .any(|suffix| name.ends_with(suffix))
            {
                let len = entry.metadata()?.len();
                bytes += len;
                if blob && !checked.contains(name.as_ref()) {
                    historical += 1;
                    historical_bytes += len;
                }
            }
        }
        Ok(
            json!({"seq":state.seq,"rows":rows,"payloads":payloads,"tables":state.tables.len(),
            "live_blobs":checked.len(),"historical_blobs":historical,"historical_bytes":historical_bytes,"store_bytes":bytes}),
        )
    }
    /// Offline compaction builds a separate, verified generation. The original
    /// directory stays intact, including every previous recovery point.
    pub fn compact(&self, destination: &Path) -> Result<V> {
        let _permit = self.db.enter()?;
        if !self.db.0.readonly {
            fail!("open the source with Database::inspect for offline compaction")
        }
        let source = self.db.0.dir.canonicalize()?;
        let dest = std::path::absolute(destination)?;
        if dest
            .parent()
            .ok_or_else(|| invalid("missing parent"))?
            .canonicalize()?
            .starts_with(source)
        {
            fail!("choose a fresh destination outside the source directory")
        }
        let start = Instant::now();
        let before = Self::verify_state(self.authorized_admin()?.as_ref(), &self.db.0.dir)?;
        let seq = self.backup_inner(destination)?;
        let copy = Database::inspect_with_profile(
            destination,
            self.db.snapshot().pool.verification_profile(),
        )?;
        let after = Self::verify_state(&copy.snapshot(), destination)?;
        Ok(
            json!({"seq":seq,"before":before,"after":after,"elapsed_us":start.elapsed().as_micros()}),
        )
    }
    pub fn backup(&self, destination: &Path) -> Result<u64> {
        let _permit = self.db.enter()?;
        self.backup_inner(destination)
    }
    fn backup_inner(&self, destination: &Path) -> Result<u64> {
        let state = self.authorized_admin()?;
        let mut log = Log::open(destination, true)?;
        let mut copied = std::collections::BTreeSet::new();
        for tab in state.tables.values() {
            for r in tab.rows.values() {
                let r = r?;
                for (_, v) in r.iter() {
                    if let Some(id) = v.get("$pulse").and_then(V::as_str)
                        && copied.insert(id.to_owned())
                    {
                        save_blob(destination, &read_blob(&self.db.0.dir, id)?)?;
                    }
                }
            }
        }
        log.checkpoint(&state)?;
        drop(log);
        let verify =
            Database::inspect_with_profile(destination, state.pool.verification_profile())?;
        if verify.snapshot().seq != state.seq {
            fail!("backup verification")
        }
        Ok(state.seq)
    }
    pub fn as_agent(mut self) -> Self {
        self.agent = true;
        self
    }
    pub(crate) fn needs_rollback(&self) -> bool {
        self.tx.as_ref().is_some_and(|t| t.needs_rollback)
    }

    pub fn sql(&mut self, sql: &str, params: V) -> Result<V> {
        self.run(json!({"op":"sql","sql":sql,"params":params}))
    }
    fn run_bound(
        &mut self,
        q: V,
        statement: Option<&Statement>,
        current: Arc<State>,
        prepared: Option<String>,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        let u = current.users.get(&self.actor).ok_or(Error::Denied)?;
        if let Some(id) = self.worker {
            self.check_job(&current, id)?;
        }
        let op = text(&q, "op")?;
        // Multi-frame pipelines and maintenance have their own publication
        // boundaries. Don't promise atomic cancellation for these commands.
        if let Some(s) = statement {
            s.check()?;
            if matches!(op, "checkpoint" | "reclaim" | "write_pipeline") {
                fail!("statement cancellation unavailable for maintenance and pipelines")
            }
            if matches!(op, "use" | "prepare" | "deallocate") {
                s.seal()?;
            }
        }
        if op == "rollback" {
            self.tx = None;
            return Ok(json!(true));
        }
        if self
            .tx
            .as_ref()
            .is_some_and(|t| t.base.schema_epoch() != current.schema_epoch())
        {
            self.tx = None;
            return Err(Error::Conflict);
        }
        if self.tx.as_ref().is_some_and(|t| {
            t.expires.is_some_and(|d| now() >= d)
                || t.base.revision() != current.revision()
                || t.base.users[&self.actor].rights != u.rights
                || t.base.users[&self.actor].deny != u.deny
                || t.base.users[&self.actor].inherited != u.inherited
                || t.base.users[&self.actor].blocked != u.blocked
        }) {
            self.tx = None;
            return Err(Error::Denied);
        }
        if self.needs_rollback() && op != "rollback_to" {
            fail!("roll back to a savepoint or abort the transaction")
        }
        if matches!(op, "prepare" | "deallocate" | "prepared_stats") {
            return self.statement_control(&q);
        }
        if self.db.0.readonly
            && !matches!(
                op,
                "select"
                    | "use"
                    | "get"
                    | "get_many"
                    | "read_batch"
                    | "list"
                    | "describe"
                    | "reclaim"
                    | "explain"
                    | "tree"
                    | "stats"
                    | "preview"
                    | "changes"
                    | "consumer_status"
                    | "history_stats"
                    | "operation_window"
                    | "audit"
                    | "security_policy"
                    | "hooks"
                    | "deliveries"
                    | "grants"
                    | "users"
                    | "plans"
                    | "procedures"
                    | "describe_procedure"
                    | "views"
                    | "describe_view"
                    | "databases"
                    | "statistics"
                    | "migrations"
                    | "indexes"
            )
        {
            fail!("read-only inspection")
        }
        if op == "grant" && q.get("expires").is_some() && self.tx.is_some() {
            fail!("timed grants require autocommit")
        }
        if op == "atomic" && (self.agent || (self.tx.is_some() && q["versions"] != true)) {
            return Err(Error::Denied);
        }
        if op == "write_pipeline" {
            return self.db.pipeline(self, q);
        }
        if self.tx.is_none()
            && matches!(
                op,
                "insert"
                    | "insert_many"
                    | "upsert"
                    | "bulk_insert"
                    | "import_batch"
                    | "update_set"
                    | "delete_set"
                    | "atomic"
                    | "decrement"
                    | "increment"
                    | "update"
                    | "patch"
                    | "delete"
                    | "execute"
                    | "ack_changes"
            )
        {
            return self.db.grouped(self, q, statement);
        }
        if q.get("operation_id").is_some() {
            fail!("operation IDs require a single mutation")
        }
        if self.tx.is_some()
            && matches!(
                op,
                "approve"
                    | "cascade_preview"
                    | "sql_impact"
                    | "generate_rows"
                    | "search_values"
                    | "cascade_plans"
                    | "install_rules"
                    | "bind_foreign_keys"
                    | "migrate"
                    | "preview_access"
                    | "apply_access"
                    | "issue_service_key"
                    | "rotate_service_key"
                    | "revoke_service_key"
                    | "protect_table"
                    | "set_tenant"
                    | "set_columns"
                    | "set_auditor"
                    | "set_monitor"
                    | "set_expiry"
                    | "revoke_sessions"
                    | "call"
                    | "create_procedure"
                    | "drop_procedure"
                    | "grant_execute"
                    | "revoke_execute"
                    | "execute"
                    | "submit"
                    | "ack_changes"
                    | "retain_changes"
                    | "retain_history"
                    | "retain_audit"
            )
        {
            fail!("operation requires autocommit")
        }
        let make = || Txn {
            conflict_read: false,
            savepoints: Vec::new(),
            needs_rollback: false,
            correlation: None,
            statement: statement.cloned(),
            expires: Some(self.expires.min(current.grant_deadline(&self.actor))),
            blob_writer: None,
            impact: None,
            pin: None,
            base: current.clone(),
            s: current.clone(),
            actor: self.actor.clone(),
            db: self.selected.clone(),
            dir: self.db.0.dir.clone(),
            agent: self.agent,
            changes: vec![],
            apply_ns: 0,
        };
        match op {
            // These read commands consume a fresh snapshot. In particular the
            // impact simulation must never reach publish_worker or a session tx.
            "sql_impact" if !self.agent => make().sql_impact(&q["statement"]),
            "generate_rows" if !self.agent => make().generate_rows(&q),
            "search_values" if !self.agent => make().search_values(&q),
            "savepoint" | "rollback_to" | "release_savepoint" => {
                let key = name(text(&q, "name")?)?;
                let tx = self.tx.as_mut().ok_or_else(|| invalid("no transaction"))?;
                let pin = tx.pin.as_ref().ok_or(Error::Unknown)?;
                if op == "savepoint" {
                    if tx.savepoints.len() >= 16 {
                        fail!("savepoint limit")
                    }
                    tx.savepoints.push(Savepoint {
                        name: key,
                        state: tx.s.clone(),
                        changes: tx.changes.len(),
                        staged: pin.staged(),
                    });
                } else {
                    let i = tx
                        .savepoints
                        .iter()
                        .rposition(|p| p.name == key)
                        .ok_or_else(|| invalid("unknown savepoint"))?;
                    if op == "rollback_to" {
                        // Drop newer cursor data, but conservatively retain read dependencies.
                        *pin.sorted.lock().map_err(|_| Error::Unknown)? = None;
                        *pin.order.lock().map_err(|_| Error::Unknown)? = None;
                        let point = &tx.savepoints[i];
                        tx.s = point.state.clone();
                        tx.changes.truncate(point.changes);
                        pin.restore(point.staged);
                        tx.needs_rollback = false;
                        tx.savepoints.truncate(i + 1);
                    } else {
                        tx.savepoints.truncate(i);
                    }
                }
                Ok(json!(true))
            }
            "begin" => {
                if self.tx.is_some() {
                    fail!("transaction active")
                }
                let mut tx = make();
                tx.pin = Some(self.db.0.snapshots.pin(&current, false));
                self.tx = Some(tx);
                Ok(json!(true))
            }
            "commit" => {
                let mut tx = self.tx.take().ok_or_else(|| invalid("no transaction"))?;
                tx.statement = statement.cloned();
                Ok(json!({"seq":self.db.publish(tx)?}))
            }
            "use" => {
                let d = name(text(&q, "database")?)?;
                if u.admin && !self.tx.as_ref().map_or(&current, |t| &t.s).dbs.contains(&d) {
                    return Err(Error::DatabaseNotFound);
                }
                let catalog = self.tx.as_ref().map(|t| &t.s).unwrap_or(&current);
                if !(u.admin
                    || catalog.tables.keys().any(|t| {
                        t.starts_with(&format!("{d}."))
                            && current.access(&self.actor, t, READ).is_ok()
                    }))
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
            "start_index" | "cancel_index" | "index_job" | "start_validation" | "start_alter"
            | "schema_job" | "cancel_schema" | "list_jobs" | "resume_job" => {
                if let Some(s) = statement {
                    s.seal()?;
                }
                self.background_job(&q)
            }
            "stats" if u.admin => self.db.stats(),
            "operation_window" if !self.agent => Ok(current.window()),
            "history_stats" => Ok(self.authorized_admin()?.history_stats()),
            "memory_stats" => {
                let current = self.authorized_admin()?;
                self.db.0.snapshots.inspect(&current)
            }
            "checkpoint" => Ok(json!({"seq": self.checkpoint_inner(|| Ok(()), || Ok(()))?})),
            "reclaim" => {
                let mut options = q.clone();
                options
                    .as_object_mut()
                    .ok_or_else(|| invalid("invalid reclaim request"))?
                    .remove("op");
                self.reclaim_inner(
                    serde_json::from_value(options)
                        .map_err(|_| invalid("invalid reclaim options"))?,
                )
            }
            "kill_query" | "disconnect_session" if u.admin && !self.agent && !u.ai => {
                self.session_control(&q)
            }
            "sessions" if u.admin && !self.agent && !u.ai => Ok(self.session_report(&current, &q)),
            "monitor" if !self.agent && !u.ai && (u.admin || current.monitor(&self.actor)) => {
                self.db.monitor_stats()
            }
            "write_stats" if u.admin && !self.agent => self.db.write_stats(),
            "webhook_workspace"
            | "set_delivery_policy"
            | "delivery_history"
            | "save_hook"
            | "preview_hook"
            | "test_hook"
            | "drop_hook"
            | "replay_hook" => {
                self.authorized_admin()?;
                let mut tx = make();
                let result = tx.web_admin(&q, &self.db.0.webhooks)?;
                self.db.publish(tx)?;
                Ok(result)
            }
            _ => {
                let open = self.tx.is_some();
                let mut tx = self.tx.take().unwrap_or_else(make);
                tx.statement = statement.cloned();
                let mut result = if op == "select"
                    && let Some(entry) = prepared.and_then(|id| self.prepared.get_mut(&id))
                {
                    tx.check_cancel()?;
                    tx.query_cached(&q, Some(&mut entry.plan), columns)?
                } else {
                    match tx.execute_projected(&q, columns) {
                        Ok(result) => result,
                        Err(err)
                            if open
                                && !tx.savepoints.is_empty()
                                && matches!(
                                    err,
                                    Error::GuardFailed { .. }
                                        | Error::DuplicateKey
                                        | Error::ForeignKey
                                        | Error::CheckViolation
                                        | Error::NotNull
                                        | Error::Invalid(_)
                                ) =>
                        {
                            tx.statement = None;
                            tx.needs_rollback = true;
                            self.tx = Some(tx);
                            return Err(err);
                        }
                        Err(err) => return Err(err),
                    }
                };
                if open {
                    tx.statement = None;
                    self.tx = Some(tx)
                } else {
                    let committed = self.db.publish_worker(tx, self.worker)?;
                    if op == "migrate" && result["applied"] == true {
                        result["migration"]["commit_seq"] = json!(committed);
                    }
                }
                Ok(result)
            }
        }
    }
}
impl Txn {
    pub(crate) fn pinned(&self) -> bool {
        self.pin.is_some()
    }
    pub fn user(&self) -> &User {
        &self.base.users[&self.actor]
    }
    pub fn put(&mut self, c: Change) -> Result<()> {
        self.put_checked(c, None)
    }

    // Only write_row can supply a prior record, immediately after validation
    // against this private state. Replay and rebasing must read their own view.
    fn put_checked(&mut self, mut c: Change, prior: Option<Arc<Record>>) -> Result<()> {
        // Stamp once before WAL encoding, including cascades and key moves.
        // Recovery and checkpoint rebasing apply the stored value verbatim.
        if let Change::Write(t, _, Some(patch)) = &mut c {
            let tab = self.s.get(t)?;
            if let Some(col) = &tab.schema.rules.row_version {
                let next = if self.impact.is_some() {
                    // The simulator must not advance the shared reservation clock.
                    tab.version_clock
                        .checked_add(1)
                        .ok_or_else(|| invalid("rowversion exhausted"))?
                } else {
                    tab.reserve_version()?
                };
                patch.insert(col.clone(), json!(next));
            }
        }
        if let Change::Audit(entry) = &mut c {
            self.annotate(entry);
        }
        self.check_cancel()?;
        if let Change::Delivery(id, d) = &c {
            self.s.admit(id, d)?;
        }
        if self.changes.len() >= 200000 {
            fail!("transaction limit")
        }
        if self.impact.is_some() && self.changes.len() >= 2000 {
            fail!("too many changes for a complete preview")
        }
        if let Some(pin) = &self.pin {
            pin.charge(&c)?;
        }
        let start = matches!(c, Change::Write(..)).then(Instant::now);
        if let Change::Index(table, columns) = &c {
            Arc::make_mut(&mut self.s).create_index_with(
                table,
                columns,
                None,
                self.statement.as_ref(),
            )?;
        } else if let Change::Ddl(edit) = &c {
            Arc::make_mut(&mut self.s).edit_with(edit, None, self.statement.as_ref())?;
        } else {
            let state = Arc::make_mut(&mut self.s);
            if let (Change::Write(table, key, patch), Some(row)) = (&c, prior) {
                Arc::make_mut(state.tables.get_mut(table).ok_or(Error::TableNotFound)?).apply_row(
                    key,
                    patch,
                    state.seq + 1,
                    &state.pool,
                    Some(row),
                )?;
            } else {
                state.change(&c)?;
            }
        }
        if let Some(start) = start {
            self.apply_ns += nanos(start.elapsed());
        }
        self.changes.push(c);
        Ok(())
    }
    pub fn audit(&mut self, op: &str) -> Result<()> {
        let mut entry = json!({"user":self.actor,"action":op,"seq":self.s.seq+1,"time":now()});
        if op == "index"
            && let Some(Change::Index(t, c)) = self.changes.last()
        {
            entry["build"] = self.s.index_audit(t, c)?;
        }
        self.put(Change::Audit(entry))
    }
    pub fn target(&self, q: &V) -> Result<String> {
        table(&self.db, text(q, "table")?)
    }
    pub fn execute(&mut self, q: &V) -> Result<V> {
        self.execute_projected(q, None)
    }
    fn execute_projected(&mut self, q: &V, columns: Option<&mut Vec<String>>) -> Result<V> {
        self.check_cancel()?;
        let op = text(q, "op")?;
        let admin = self.user().admin;
        if !self.s.views.is_empty()
            && !matches!(op, "select" | "explain")
            && let Some(id) = q["table"].as_str().and_then(|t| table(&self.db, t).ok())
            && self.s.views.contains_key(&id)
        {
            fail!("views are read-only; use SELECT or DESCRIBE VIEW")
        }
        if q.get("by").is_some() && matches!(op, "update" | "decrement" | "increment" | "delete") {
            return self.indexed_mutation(q, None);
        }
        if let Some(pk) = q["pk"].as_str() {
            let t = self.target(q)?;
            self.access(&t, READ)?.read(pk)?;
            if self.s.get(&t)?.schema.pk != pk {
                fail!("expected primary key predicate")
            }
        }
        if self.agent
            && !self.user().ai
            && !matches!(
                op,
                "select"
                    | "get"
                    | "get_many"
                    | "list"
                    | "describe"
                    | "tree"
                    | "preview"
                    | "explain"
            )
        {
            return Err(Error::Denied);
        }
        match op {
            "grant" if q.get("expires").is_some() => self.policy_command(q),
            "preview_access" | "apply_access" => self.table_access(q),
            "issue_service_key" | "rotate_service_key" | "revoke_service_key" | "protect_table"
            | "set_tenant" | "set_columns" | "set_auditor" | "set_monitor" | "set_expiry"
            | "security_policy" => self.policy_command(q),
            "procedures" | "describe_procedure" | "call" | "create_procedure"
            | "drop_procedure" | "grant_execute" | "revoke_execute" => self.procedure(q),
            "views" | "describe_view" | "create_view" | "drop_view" => self.view_command(q),
            "list" => {
                let tables = self
                    .s
                    .tables
                    .keys()
                    .filter(|t| self.access(t, READ).is_ok())
                    .collect::<Vec<_>>();
                if q["include_views"] == true {
                    Ok(
                        json!({"tables":tables, "views":self.visible_views()?, "can_create_view":admin && !self.agent}),
                    )
                } else {
                    Ok(json!(tables))
                }
            }
            "describe" => {
                let t = self.target(q)?;
                let access = self.access(&t, READ)?;
                let mut schema = self.s.get(&t)?.schema.clone();
                if access.full().is_err() {
                    schema.rules = Default::default();
                }
                schema.fields.retain(|c, _| access.readable(c));
                schema.defaults.retain(|c, _| access.readable(c));
                schema.sizes.retain(|c, _| access.readable(c));
                schema
                    .partial
                    .retain(|p| access.readable(&p.field) && access.readable(&p.columns));
                schema.unique.retain(|c| access.readable(c));
                schema.required.retain(|c| access.readable(c));
                schema.foreign.retain(|f| {
                    access.readable(&f.col)
                        && self
                            .access(&f.parent, READ)
                            .is_ok_and(|a| a.readable(&f.target))
                });
                Ok(json!(schema))
            }
            "get" | "get_many" => {
                let t = self.target(q)?;
                let access = self.access(&t, READ)?;
                access.projection(&q["select"])?;
                let tab = self.s.get(&t)?;
                let mut charge = crate::budget::QueryCharge::default();
                charge.resize(&self.s.pool, 1024)?;
                let mut lookup = |id: &V| {
                    let k = key(id)?;
                    let answer = match tab.rows.point(&k, access.scope.is_none())? {
                        Some(row) if access.visible(&row) => {
                            let result = access.project(self, &row, &q["select"])?;
                            charge.output(&self.s.pool, &result)?;
                            if self.s.pool.layout == crate::RowLayout::Adaptive {
                                self.s
                                    .pool
                                    .samples
                                    .observe(&t, &k, &row, |name| result.get(name).is_some());
                            }
                            result
                        }
                        _ => V::Null,
                    };
                    if self.s.pool.memory.is_some() {
                        let mut size = crate::snapshots::Count::default();
                        serde_json::to_writer(&mut size, &answer)?;
                        charge.add(&self.s.pool, size.0 as usize + size_of::<V>())?;
                    }
                    Ok::<_, Error>(answer)
                };
                if op == "get" {
                    return lookup(&q["id"]);
                }
                let ids = q["ids"]
                    .as_array()
                    .filter(|v| (1..=128).contains(&v.len()))
                    .ok_or_else(|| invalid("get_many requires 1..128 keys"))?;
                let mut rows = Vec::with_capacity(ids.len());
                // Leave room for array delimiters and the native response envelope.
                let mut budget = crate::commit::JsonBudget((4 << 20) - 1024);
                for id in ids {
                    if let Some(statement) = &self.statement {
                        statement.check()?;
                    }
                    let row = lookup(id)?;
                    if serde_json::to_writer(&mut budget, &row).is_err() {
                        fail!("get_many result too large")
                    }
                    rows.push(row);
                }
                Ok(V::Array(rows))
            }
            "read_batch" if !self.agent => self.read_batch(q),
            "select" | "explain" => self.query_cached(q, None, columns),
            "atomic" => self.atomic(q),
            "update_set" | "delete_set" if !self.agent => self.mutate_set(q),
            "decrement" | "increment" => self.adjust_integer(q),
            "insert" | "update" => self.write(q),
            "insert_many" | "upsert" | "bulk_insert" | "import_batch" if !self.agent => {
                self.load_rows(q)
            }
            "patch" => {
                let t = self.target(q)?;
                let access = self.access(&t, READ | UPDATE)?;
                let tab = self.s.get(&t)?;
                let r = tab
                    .rows
                    .get(&key(&q["id"])?)?
                    .filter(|r| access.visible(r))
                    .ok_or(Error::Denied)?;
                let (column, pointer) = text(q, "path")?
                    .split_once('/')
                    .ok_or_else(|| invalid("expected column/JSON-pointer"))?;
                let column = name(column)?;
                access.read(&column)?;
                access.write(&column)?;
                if !tab.schema.collection
                    && !tab
                        .schema
                        .fields
                        .get(&column)
                        .is_some_and(|ty| ty == "json")
                {
                    fail!("expected JSON column")
                }
                let mut value = self.field(&r, &column)?;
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
            "cascade_preview" if !self.agent => self.cascade(q),
            "cascade_plans" if !self.agent => self.cascade_plans(),
            "changes" | "consumer_status" | "ack_changes" => self.stream(q),
            "plans" if admin && !self.agent => Ok(json!(self.s.plans)),
            "audit" if !self.agent && (admin || self.base.auditor(&self.actor)) => {
                self.read_audit(q)
            }
            "hooks" if admin && !self.agent => Ok(json!(
                self.s
                    .hooks
                    .iter()
                    .filter(|(_, v)| v["removed"] != true)
                    .collect::<std::collections::BTreeMap<_, _>>()
            )),
            "deliveries" if admin && !self.agent => Ok(json!(self.s.queue)),
            "grants" if admin && !self.agent => {
                let who = name(text(q, "user")?)?;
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
                        let can = |m| self.s.access(&who, t, m).is_ok();
                        let access = json!({"read":can(READ),"insert":can(INSERT),
 "update":can(UPDATE),"delete":can(DELETE)});
                        (t.clone(), access)
                    })
                    .collect();
                Ok(
                    json!({"direct":u.rights,"denied":u.deny,"roles":u.roles,"inherited":u.inherited,"blocked":u.blocked,"effective":effective,"restrictions":self.s.restriction_info(&who)}),
                )
            }
            "users" if admin => self.list_users(),
            _ if admin && !self.agent => self.admin(q),
            _ => Err(Error::Denied),
        }
    }
    fn list_users(&self) -> Result<V> {
        let users=self.s.users.iter().map(|(k,u)|json!({
 "name":k,"role":u.role,"roles":u.roles,"inherited":u.inherited,"restrictions":self.s.restriction_info(k),
 "inherited_deny":u.blocked,"active":u.active,"ai":u.ai,"rights":u.rights,"deny":u.deny
 })).collect::<Vec<_>>();
        Ok(json!(users))
    }
    fn admin(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        let guard = match q.get("if_not_exists") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| invalid("invalid if_not_exists"))?,
        };
        match op {
            "databases" => return Ok(json!(self.s.dbs)),
            "analyze" => return self.analyze(q),
            "statistics" => return Ok(self.s.get(&self.target(q)?)?.stats_report()),
            "migrations" => return Ok(self.s.migrations()),
            "indexes" => return self.s.index_list(&self.target(q)?),
            "create_sequence" => {
                let id = self.target(q)?;
                if !self
                    .s
                    .dbs
                    .contains(id.split('.').next().unwrap_or_default())
                {
                    return Err(Error::DatabaseNotFound);
                }
                if self.s.sequence(&id).is_some() {
                    fail!("sequence exists")
                }
                let start = q["start"]
                    .as_i64()
                    .ok_or_else(|| invalid("sequence start"))?;
                self.put(Change::Ddl(crate::ddl::Edit::Sequence(id, start)))?;
            }
            "install_rules" => self.install_rules(q)?,
            "bind_foreign_keys" => self.bind_keys(q)?,
            "migrate" => return self.migrate(q),
            "drop_table" | "truncate" | "drop_index" | "rename_column" | "drop_column"
            | "add_column" | "alter_column" | "add_check" | "add_unique" | "drop_unique"
            | "drop_constraint" | "drop_foreign" | "drop_check" | "add_foreign"
            | "rename_table" => {
                return self.alter(q);
            }
            "retain_audit" => {
                let limits = crate::history::AuditLimits::parse(q, &self.s)?;
                self.put(Change::AuditLimits(limits))?;
                self.put(Change::Audit(json!({"action":op,"limits":limits})))?;
                return Ok(self.s.audit_stats());
            }
            "retain_changes" | "retain_history" => {
                let max = q["max_events"]
                    .as_u64()
                    .filter(|n| (1..=10_000_000).contains(n))
                    .ok_or_else(|| invalid("invalid event limit"))?;
                if q["expire_slow"] != true {
                    fail!("set expire_slow to acknowledge possible cursor expiration")
                }
                if op == "retain_history" {
                    let limits = crate::history::Limits::parse(q)?;
                    self.put(Change::History(limits, now()))?;
                }
                self.put(Change::Retain(max))?;
            }
            "database" => {
                let d = name(text(q, "name")?)?;
                if self.s.dbs.contains(&d) {
                    if guard {
                        return Ok(json!(false));
                    }
                    return Err(Error::DatabaseExists);
                }
                self.put(Change::Database(d))?
            }
            "create" | "collection" => {
                let t = self.target(q)?;
                if !self.s.dbs.contains(t.split('.').next().unwrap_or_default()) {
                    return Err(Error::DatabaseNotFound);
                }
                if !guard && self.s.tables.contains_key(&t) {
                    return Err(Error::TableExists);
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
                        || !schema.valid_cols(&schema.pk)
                        || !schema.pk.split(',').all(|c| {
                            schema.fields.get(c).is_some_and(|ty| {
                                matches!(
                                    ty.as_str(),
                                    "int" | "bigint" | "text" | "varchar" | "uuid"
                                )
                            })
                        })
                    {
                        fail!("integer or string primary key required")
                    }
                    schema
                        .required
                        .extend(schema.pk.split(',').map(String::from));
                    if schema.unique.iter().any(|cols| !schema.valid_cols(cols)) {
                        fail!("invalid unique columns")
                    }
                    for p in &schema.partial {
                        if !schema.valid_cols(&p.columns)
                            || !schema.fields.contains_key(&p.field)
                            || !(p.equals.is_string() || p.equals.is_boolean())
                        {
                            fail!("invalid partial unique")
                        }
                    }
                    for col in schema.fields.keys().chain(&schema.required) {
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
                }
                let mut extended = schema.pk.contains(',')
                    || schema.unique.iter().any(|k| k.contains(','))
                    || !schema.partial.is_empty();
                for f in &schema.foreign {
                    let parent = if f.parent == t {
                        &schema
                    } else {
                        &self.s.get(&f.parent)?.schema
                    };
                    schema.check_reference(f, parent)?;
                    extended |= f.target != parent.pk || f.col.contains(',');
                }
                for gen_kind in schema.rules.generate.values_mut() {
                    if let Some(id) = gen_kind.strip_prefix("sequence:") {
                        *gen_kind = format!(
                            "sequence:{}",
                            table(t.split('.').next().unwrap_or_default(), id)?
                        )
                    }
                }
                schema.validate_defaults()?;
                schema.rules.validate(&schema, &self.s)?;
                if let Some(existing) = self.s.tables.get(&t) {
                    if serde_json::to_value(&existing.schema)? != serde_json::to_value(&schema)? {
                        return Err(Error::SchemaMismatch);
                    }
                    return Ok(json!(false));
                }
                if !schema.rules.empty() || schema.foreign.iter().any(|f| f.update_cascade) {
                    self.put(Change::Ddl(crate::ddl::Edit::Rules))?;
                } else if extended {
                    self.put(Change::Ddl(crate::ddl::Edit::Extended))?;
                } else if !schema.defaults.is_empty() {
                    self.put(Change::Ddl(crate::ddl::Edit::Defaults))?;
                }
                self.put(Change::Create(t, schema))?
            }
            "index" => {
                let t = self.target(q)?;
                let c = text(q, "column")?.to_lowercase();
                return self.add_index(&t, &c, q, guard);
            }
            "role" | "member" | "unmember" | "user" | "grant" | "deny" | "revoke" | "enable"
            | "disable" | "password" | "revoke_sessions" => {
                let k = name(text(q, "user")?)?;
                if self.s.is_service(&k) && matches!(op, "password" | "enable") {
                    return Err(Error::Denied);
                }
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
                        "revoke_sessions" => {
                            if u.role {
                                fail!("expected account")
                            }
                            u.generation = u
                                .generation
                                .checked_add(1)
                                .ok_or_else(|| invalid("session generation exhausted"))?;
                        }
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
                            if op == "revoke" && q["denial"] != true {
                                self.revoke_timed(&k, &scope, bits)?;
                            }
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
                if self.s.tenant_column(&t).is_some() {
                    return Err(Error::Denied);
                }
                self.s.get(&t)?;
                let k = name(text(q, "name")?)?;
                if self.s.hooks.len() >= 1024 || self.s.hooks.contains_key(&k) {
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
                if h["removed"] == true {
                    fail!("retired webhook")
                }
                h["enabled"] = json!(op == "resume");
                self.put(Change::Hook(k, h))?
            }
            _ => fail!("unknown operation"),
        }
        if matches!(
            op,
            "user"
                | "role"
                | "member"
                | "unmember"
                | "grant"
                | "deny"
                | "revoke"
                | "enable"
                | "disable"
                | "password"
                | "revoke_sessions"
        ) {
            let mut entry = json!({"action":op,"account":name(text(q,"user")?)?});
            if matches!(op, "member" | "unmember") {
                entry["role"] = json!(name(text(q, "role")?)?);
            }
            if matches!(op, "grant" | "deny" | "revoke") {
                entry["scope"] = json!(text(q, "scope")?.to_lowercase());
                entry["mask"] = json!(mask(text(q, "level")?)?);
                entry["denial"] = json!(op == "deny" || q["denial"] == true);
            }
            self.put(Change::Audit(entry))?;
        } else {
            self.audit(op)?;
        }
        Ok(json!(true))
    }
    pub fn project(&self, row: &Record, fields: &V) -> Result<V> {
        let mut r = Row::new();
        if let Some(fields) = fields.as_array() {
            for c in fields {
                let c = c.as_str().ok_or_else(|| invalid("field"))?;
                r.insert(c.into(), self.field(row, c)?);
            }
        } else {
            for (c, v) in row.iter() {
                r.insert(
                    c.to_owned(),
                    expand_charged(&self.dir, v, Some(&self.s.pool.transient))?,
                );
            }
        }
        Ok(json!(r))
    }
    pub fn field(&self, row: &Record, c: &str) -> Result<V> {
        let mut parts = c.split('.');
        let name = parts.next().unwrap_or_default();
        let lower;
        let name = if name
            .bytes()
            .any(|b| b.is_ascii_uppercase() || !b.is_ascii())
        {
            lower = name.to_lowercase();
            &lower
        } else {
            name
        };
        let Some(value) = row.get(name) else {
            return Ok(V::Null);
        };
        let mut value = expand_charged(&self.dir, value, Some(&self.s.pool.transient))?;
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
    fn adjust_integer(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        let t = self.target(q)?;
        let access = self.access(&t, READ | UPDATE)?;
        let tab = self.s.get(&t)?;
        let col = name(text(q, "column")?)?;
        access.read(&tab.schema.pk)?;
        access.read(&col)?;
        access.write(&col)?;
        if includes(&tab.schema.pk, &col)
            || !matches!(
                tab.schema.fields.get(&col).map(String::as_str),
                Some("int" | "bigint")
            )
        {
            fail!("adjustment requires a non-key integer column")
        }
        let amount = q["amount"]
            .as_i64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("positive integer quantity required"))?;
        let available = tab
            .rows
            .get(&key(&q["id"])?)?
            .filter(|row| access.visible(row))
            .and_then(|row| row.get(&col).and_then(V::as_i64));
        let Some(value) = available.filter(|n| op == "increment" || *n >= amount) else {
            // A failed guard reveals a read. Explicit transactions audit it
            // independently, even on rollback. Autocommit records it here.
            if self.pin.is_none() && self.base.policy.is_some() {
                self.put(Change::Audit(json!({"action":op,"table":t,"affected":0})))?;
            }
            return Ok(json!({"affected":0}));
        };
        let next = if op == "increment" {
            value
                .checked_add(amount)
                .ok_or_else(|| invalid("integer overflow"))?
        } else {
            value - amount
        };
        self.write(&json!({"op":"update","table":t,"id":q["id"],"row":{(col):next}}))?;
        Ok(json!({"affected":1}))
    }
    fn returning_version(&self, t: &str, q: &V) -> Result<bool> {
        if q.get("returning").is_none() {
            return Ok(false);
        }
        let col = name(text(q, "returning")?)?;
        self.access(t, READ)?.read(&col)?;
        if self.s.get(t)?.schema.rules.row_version.as_ref() != Some(&col) {
            fail!("RETURNING requires the generated rowversion column")
        }
        Ok(true)
    }
    // Cascades may have advanced the clock again after writing the root.
    fn stored_version(&self, t: &str, id: &V) -> Result<V> {
        let tab = self.s.get(t)?;
        let col = tab
            .schema
            .rules
            .row_version
            .as_ref()
            .ok_or(Error::Conflict)?;
        tab.rows
            .get(&key(id)?)?
            .and_then(|row| row.get(col).cloned())
            .ok_or(Error::Conflict)
    }
    fn write(&mut self, q: &V) -> Result<V> {
        let id = (q["op"] != "insert").then_some(&q["id"]);
        let t = self.target(q)?;
        let returning = self.returning_version(&t, q)?;
        let mut result = self
            .write_row(t.clone(), normalize(&q["row"])?, id, None)?
            .reply(false);
        if returning {
            result["version"] = self.stored_version(&t, &result["id"])?;
        }
        Ok(result)
    }
    fn write_row(
        &mut self,
        t: String,
        mut patch: Row,
        update: Option<&V>,
        conflict: Option<&load::Conflict>,
    ) -> Result<load::Outcome> {
        let insert = update.is_none();
        let fields = if conflict.is_some() {
            patch.keys().cloned().collect::<Vec<_>>()
        } else {
            vec![]
        };
        let base = self.base.clone();
        let access = base.access(&self.actor, &t, if insert { INSERT } else { UPDATE })?;
        for col in patch.keys() {
            access.write(col)?;
        }
        if self.impact.is_some()
            && let Some(id) = update
        {
            self.impact_target(&t, &key(id)?)?;
            let read = base.access(&self.actor, &t, READ)?;
            for col in patch.keys() {
                read.read(col)?;
            }
        }
        if insert {
            self.generate(&t, &mut patch)?;
        }
        let tab = self.s.get(&t)?;
        let schema = &tab.schema;
        if let Some((col, label)) = access.scope
            && insert
        {
            if patch.get(col).is_some_and(|v| v.as_str() != Some(label)) {
                return Err(Error::Denied);
            }
            patch.insert(col.to_owned(), json!(label));
        }
        if let Some(c) = &schema.rules.row_version {
            if patch.contains_key(c) {
                fail!("rowversion is generated by the database")
            }
            if insert {
                // The required field is replaced with the final clock in put().
                patch.insert(c.clone(), json!(0));
            }
        }
        if schema.collection && insert && !patch.contains_key(&schema.pk) {
            patch.insert(schema.pk.clone(), json!(token()));
        }
        let id = if insert {
            tuple(&schema.pk, |c| patch.get(c)).ok_or_else(|| invalid("missing primary key"))?
        } else {
            update.cloned().ok_or(Error::Conflict)?
        };
        let k = key(&id)?;
        let old = if conflict.is_some() {
            None
        } else {
            tab.rows.get(&k)?
        };
        if old.is_some() == insert {
            if access.scope.is_some() {
                return Err(Error::Denied);
            }
            if insert {
                return Err(Error::DuplicateKey);
            }
            fail!("missing key")
        }
        if old.as_deref().is_some_and(|r| !access.visible(r)) {
            return Err(Error::Denied);
        }
        let tenant = if let Some(col) = self.s.tenant_column(&t) {
            if !insert && patch.contains_key(col) {
                return Err(Error::Denied);
            }
            Some(
                crate::security::tenant_value(if insert {
                    patch.get(col)
                } else {
                    old.as_ref().and_then(|r| r.get(col))
                })?
                .to_owned(),
            )
        } else {
            None
        };
        if insert {
            for (k, v) in &schema.defaults {
                patch.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        if insert && schema.required.iter().any(|c| !patch.contains_key(c)) {
            return Err(Error::NotNull);
        }
        for (c, v) in &mut patch {
            if v.is_null() {
                if schema.required.contains(c) {
                    return Err(Error::NotNull);
                }
                if !schema.collection && !schema.fields.contains_key(c) {
                    return Err(Error::ColumnNotFound);
                }
                continue;
            }
            if !schema.collection {
                schema.validate_cell(c, v)?;
            }

            if self.impact.is_none() {
                external(&self.dir, v, &self.s.pool, &mut self.blob_writer)?;
            } else if v.get("$pulse").is_some() {
                // Preview keeps proposed values inline, without staging blobs.
                fail!("reserved field")
            }
        }
        let get = |c: &str| patch.get(c).or_else(|| old.as_ref()?.get(c));
        schema.rules.check(&self.dir, get)?;
        if let Some(rule) = conflict {
            if let Some(result) = self.resolve_conflict(&t, &patch, &fields, &k, &id, rule)? {
                return Ok(result);
            }
            if rule.target != self.s.get(&t)?.schema.pk && self.s.get(&t)?.rows.contains_key(&k)? {
                return Err(if access.scope.is_some() {
                    Error::Denied
                } else {
                    Error::DuplicateKey
                });
            }
        }
        let tab = self.s.get(&t)?;
        let schema = &tab.schema;
        let touched = |cols: &str| cols.split(',').any(|c| patch.contains_key(c));
        if !insert {
            let pk = touched(&schema.pk);
            if pk
                || (!schema.unique.is_empty()
                    && self.s.extended()
                    && schema.unique.iter().any(|cols| touched(cols)))
            {
                let mut moves = false;
                let mut cascade = false;
                for child in self.s.tables.values() {
                    for f in child
                        .schema
                        .foreign
                        .iter()
                        .filter(|f| f.parent == t && touched(&f.target))
                    {
                        cascade |= f.update_cascade;
                        moves |=
                            tuple(&f.target, get) != tuple(&f.target, |c| old.as_ref()?.get(c));
                    }
                }
                if pk && !cascade {
                    fail!("primary key updates require ON UPDATE CASCADE")
                }
                if moves {
                    if !cascade {
                        return Err(Error::ForeignKey);
                    }
                    return self.rekey(t, k, patch).map(load::Outcome::Rekey);
                }
                if pk && tuple(&schema.pk, get) != Some(id.clone()) {
                    fail!("key updates unsupported")
                }
            }
        }
        for fk in schema.foreign.iter().filter(|f| touched(&f.col)) {
            let Some(v) = tuple(&fk.col, get) else {
                continue;
            };
            if fk.parent == t && tuple(&fk.target, get).as_ref() == Some(&v) {
                continue;
            }
            if access.scope.is_some()
                || self.s.tenant_column(&fk.parent).is_some() && !self.user().admin
            {
                self.access(&fk.parent, READ)?;
            }
            let parent = self.s.get(&fk.parent)?;
            let found = if fk.target == parent.schema.pk {
                match key(&v) {
                    Ok(k) if parent.rows.contains_key(&k)? => Some(k),
                    _ => None,
                }
            } else {
                parent.lookup(&fk.target, &v)?.next().transpose()?
            };
            if let Some(label) = &tenant
                && let Some(field) = self.s.tenant_column(&fk.parent)
            {
                let row = parent
                    .rows
                    .get(&found.ok_or(Error::Denied)?)?
                    .ok_or(Error::Denied)?;
                if row.get(field).and_then(V::as_str) != Some(label.as_str()) {
                    return Err(Error::Denied);
                }
            } else if found.is_none() {
                return Err(Error::ForeignKey);
            }
        }
        if tab.duplicate(&k, get, touched)? {
            return Err(if access.scope.is_some() {
                Error::Denied
            } else {
                Error::DuplicateKey
            });
        }
        if let Some(r) = &old {
            patch.retain(|c, v| r.get(c) != Some(v));
        }
        if !patch.is_empty() || schema.rules.row_version.is_some() {
            self.put_checked(Change::Write(t, k, Some(patch)), old)?;
        }
        Ok(load::Outcome::Applied(id))
    }
}

impl Schema {
    pub(crate) fn validate_cell(&self, c: &str, v: &mut V) -> Result<()> {
        let schema = self;
        let ty = schema.fields.get(c).ok_or(Error::ColumnNotFound)?;
        let ok = match ty.as_str() {
            "int" => v.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
            "bigint" => v.is_i64(),
            "boolean" | "bool" => v.is_boolean(),
            "decimal" => {
                let raw = v
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string());
                let normalized = decimal_text(&raw)?;
                *v = V::Number(serde_json::Number::from_str(&normalized)?);
                true
            }
            "double" => v.as_f64().is_some(),
            "json" => true,
            "blob" | "binary" => v
                .as_str()
                .is_some_and(|s| base64::engine::general_purpose::STANDARD.decode(s).is_ok()),
            "varchar" | "text" | "uuid" | "date" | "datetime" | "timestamp" => v.is_string(),
            _ => false,
        };
        if !ok {
            fail!("invalid type for {c}")
        }
        if let Some(&(width, scale)) = schema.sizes.get(c) {
            if ty == "decimal" {
                let raw = v.to_string();
                let (whole, frac) = raw.split_once('.').unwrap_or((&raw, ""));
                if frac.len() > scale as usize
                    || whole.trim_start_matches('-').trim_start_matches('0').len()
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
        Ok(())
    }
}

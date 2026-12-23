//! Durable, bounded job requests. Only cancellation handles are process-local.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Jobs(
    BTreeMap<u64, Statement>,
    std::collections::VecDeque<u64>,
    bool,
);

impl Database {
    /// Call once after configuring an embedded writable store. The server
    /// does this before enabling client traffic. Never run on inspection.
    pub fn recover_schema_jobs(&self) -> Result<()> {
        let _permit = self.enter()?;
        if self.0.readonly {
            fail!("read-only inspection")
        }
        let mut jobs = self.0.jobs.lock().map_err(|_| Error::Unknown)?;
        if !jobs.2 {
            jobs.2 = true;
            for (&id, job) in &self.snapshot().jobs {
                if job.auto_resume && job.command.is_some() && !jobs.0.contains_key(&id) {
                    jobs.1.push_back(id);
                }
            }
            self.fill_recovery_slots(&mut jobs);
        }
        Ok(())
    }

    fn fill_recovery_slots(&self, jobs: &mut Jobs) {
        while jobs.0.len() < 2 {
            let Some(id) = jobs.1.pop_front() else { break };
            let state = self.snapshot();
            let Some(job) = state.jobs.get(&id) else {
                continue;
            };
            if !job.auto_resume
                || jobs.0.contains_key(&id)
                || state.expired(&job.owner)
                || !state
                    .users
                    .get(&job.owner)
                    .is_some_and(|u| !u.ai && !u.role)
            {
                continue;
            }
            // Resume only the persisted operation as its original principal.
            // No client session or reusable credentials are exposed.
            let session = Session {
                live: None,
                worker: None,
                prepared: Default::default(),
                db: self.clone(),
                actor: job.owner.clone(),
                generation: job.generation,
                selected: String::new(),
                tx: None,
                expires: (now() + 3600).min(state.grant_deadline(&job.owner)),
                agent: false,
            };
            if session.check_job(&state, id).is_ok() {
                // Failed launches stay interrupted for a later explicit retry.
                let _ = session.launch(jobs, id, (**job).clone(), u64::MAX);
            }
        }
    }
}

fn status(id: u64, job: &StoredJob, active: bool) -> V {
    let state = if active {
        "running"
    } else if job.command.is_some() {
        "interrupted"
    } else if job.error.is_some() {
        "failed"
    } else {
        "completed"
    };
    json!({"job":id,"auto_resume":job.auto_resume && job.command.is_some(),"catch_up_rounds":job.catch_up_rounds,"kind":job.kind,"state":state,"error":job.error})
}

impl Session {
    fn job_command(&self, q: &V) -> Result<V> {
        let mut cmd = if q["op"] == "start_index" {
            let col = text(q, "column")?;
            if col.len() > 4096 || col.split(',').count() > 32 {
                fail!("invalid index columns")
            }
            for part in col.split(',') {
                name(part)?;
            }
            let mut cmd = json!({"op":"index","table":text(q,"table")?,"column":col});
            if q.get("index").is_some() {
                cmd["index"] = json!(name(text(q, "index")?)?);
            }
            cmd
        } else {
            let cmd = crate::sql::parse(text(q, "sql")?, &q["args"])?;
            if !matches!(
                text(&cmd, "op")?,
                "alter_column"
                    | "add_check"
                    | "add_unique"
                    | "add_foreign"
                    | "add_column"
                    | "rename_column"
                    | "drop_column"
            ) {
                fail!("expected supported ALTER TABLE")
            }
            cmd
        };
        cmd["table"] = json!(table(&self.selected, text(&cmd, "table")?)?);
        if q["online"] == true && cmd["op"] != "add_unique" && cmd["op"] != "add_foreign" {
            if q["op"] != "start_alter"
                || cmd["op"] != "add_column"
                || !cmd["schema"]["rules"]["row_version"].is_string()
            {
                fail!("online batches require ADD COLUMN GENERATED ALWAYS AS ROWVERSION")
            }
            let size = match q.get("batch_size") {
                None => 128,
                Some(n) => n
                    .as_u64()
                    .filter(|n| (1..=512).contains(n))
                    .ok_or_else(|| invalid("batch size must be 1..512"))?,
            };
            cmd["batch_size"] = json!(size);
        }
        if serde_json::to_vec(&cmd)?.len() > 65536 {
            fail!("job definition too large")
        }
        Ok(cmd)
    }

    pub(super) fn check_job(&self, state: &State, id: u64) -> Result<()> {
        let job = state.jobs.get(&id).ok_or(Error::Conflict)?;
        if state.expired(&self.actor)
            || job.owner != self.actor
            || job.generation != self.generation
            || self.agent
            || !state
                .users
                .get(&self.actor)
                .is_some_and(|u| u.active && u.admin && u.generation == self.generation)
        {
            return Err(Error::Denied);
        }
        if job.command.is_none()
            || job.epoch != state.schema_epoch()
            || job.revision != state.revision()
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn save_job(&self, id: u64, mut job: StoredJob) -> Result<()> {
        let mut tx = self.db.begin(self.actor.clone(), String::new(), false);
        if job.command.is_some() {
            self.authorized_admin()?;
            if tx.base.schema_epoch() != job.epoch || tx.base.revision() != job.revision {
                return Err(Error::Conflict);
            }
        }
        if let Some(cmd) = &job.command
            && cmd.get("batch_size").is_some()
        {
            let t = text(cmd, "table")?;
            if tx.base.jobs.values().any(|j| {
                j.command
                    .as_ref()
                    .is_some_and(|c| c["table"] == t && c.get("batch_size").is_some())
            }) {
                fail!("version backfill already exists")
            }
            tx.alter_mode(cmd, true)?;
            if !tx.s.get(t)?.schema.rules.backfilling {
                fail!("version column already complete")
            }
            job.epoch = tx.s.schema_epoch();
        }
        tx.put(Change::Job(id, job))?;
        self.db.publish(tx)?;
        Ok(())
    }

    fn backfill(&self, id: u64, control: &Statement, max_batches: u64) -> Result<V> {
        for _ in 0..max_batches {
            control.check()?;
            self.authorized_admin()?;
            let mut tx = self.db.begin(self.actor.clone(), String::new(), false);
            self.check_job(&tx.base, id)?;
            let job = tx.base.jobs.get(&id).ok_or(Error::Conflict)?;
            let cmd = job.command.as_ref().ok_or(Error::Conflict)?;
            let size = cmd["batch_size"]
                .as_u64()
                .filter(|n| (1..=512).contains(n))
                .ok_or(Error::Conflict)? as usize;
            let tab = tx.base.get(text(cmd, "table")?)?;
            let cursor = cmd["cursor"].as_str().unwrap_or("");
            let mut keys = Vec::with_capacity(size);
            for k in tab.rows.rank_keys(cursor) {
                control.check()?;
                let k = k?;
                if k == cursor {
                    continue;
                }
                keys.push((k, tab.reserve_version()?));
                if keys.len() == size {
                    break;
                }
            }
            let last = keys.len() < size;
            tx.put(Change::VersionBatch(id, job.catch_up_rounds, keys, last))?;
            control.check()?;
            tx.expires = Some(self.expires);
            self.db.publish(tx)?;
            if last {
                return Ok(json!(true));
            }
            std::thread::yield_now();
        }
        Ok(json!(false))
    }

    pub(super) fn background_job(&self, q: &V) -> Result<V> {
        let mut registry = self.db.0.jobs.lock().map_err(|_| Error::Unknown)?;
        let state = self.authorized_admin()?;
        let op = text(q, "op")?;
        if op == "list_jobs" {
            return Ok(V::Array(
                state
                    .jobs
                    .iter()
                    .map(|(&id, j)| status(id, j, registry.0.contains_key(&id)))
                    .collect(),
            ));
        }
        let max_batches = match q.get("max_batches") {
            None => u64::MAX,
            Some(n) => n
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("positive batch limit required"))?,
        };
        let (id, job) = if matches!(op, "start_index" | "start_validation" | "start_alter") {
            if registry.0.len() >= 2 {
                fail!("background job limit")
            }
            let id = state.seq.checked_add(1).ok_or(Error::Unknown)?;
            let job = StoredJob {
                auto_resume: q.get("max_batches").is_none(),
                catch_up_rounds: 0,
                kind: op.into(),
                owner: self.actor.clone(),
                generation: self.generation,
                epoch: state.schema_epoch(),
                revision: state.revision(),
                command: Some(self.job_command(q)?),
                error: None,
            };
            self.save_job(id, job.clone())?;
            (id, job)
        } else {
            let id = q["job"].as_u64().ok_or_else(|| invalid("job id"))?;
            let job = state.jobs.get(&id).ok_or_else(|| invalid("unknown job"))?;
            let active = registry.0.get(&id);
            if matches!(op, "cancel_index" | "cancel_schema") {
                if job.command.is_none() || active.is_some_and(|s| !s.cancel()) {
                    return Ok(json!({"cancelled":false}));
                }
                self.save_job(id, job.finished(Some(Error::Cancelled.code())))?;
                return Ok(json!({"cancelled":true}));
            }
            if op != "resume_job" {
                return Ok(status(id, job, active.is_some()));
            }
            if active.is_some() || registry.0.len() >= 2 {
                fail!("job already active or busy")
            }
            self.check_job(&state, id)?;
            let mut job = (**job).clone();
            let auto = q.get("max_batches").is_none();
            if auto != job.auto_resume {
                let mut tx = self.db.begin(self.actor.clone(), String::new(), false);
                self.check_job(&tx.base, id)?;
                tx.put(Change::JobMode(id, auto))?;
                self.db.publish(tx)?;
                job.auto_resume = auto;
            }
            (id, job)
        };
        registry.1.retain(|pending| *pending != id);
        self.launch(&mut registry, id, job, max_batches)
    }

    fn launch(&self, registry: &mut Jobs, id: u64, job: StoredJob, max_batches: u64) -> Result<V> {
        let command = job.command.clone().ok_or(Error::Conflict)?;
        let backfill = command.get("batch_size").is_some();
        let statement = Statement::new();
        let control = statement.clone();
        let mut session = self.fork_session();
        session.live = None;
        session.worker = Some(id);
        let permit = self.db.enter()?;
        std::thread::Builder::new()
            .name(job.kind.clone())
            .spawn(move || {
                let _permit = permit;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if backfill {
                        return session.backfill(id, &control, max_batches);
                    }
                    if job.kind == "start_validation" {
                        session.run(json!({"op":"begin"}))?;
                    }
                    session.run_cancellable(command, &control)
                }))
                .unwrap_or(Err(Error::Unknown));
                session.tx = None;
                // Mutating jobs finish in their DDL frame. For validation, no-ops
                // and errors, a missing terminal record safely leaves a resumable request.
                let db = session.db.clone();
                let mut active = db.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
                // Batches persist their own cursor and completion. A failed
                // worker leaves the last committed cursor available for resume.
                if !backfill
                    && db
                        .snapshot()
                        .jobs
                        .get(&id)
                        .is_some_and(|j| j.command.is_some())
                {
                    let _ = session.save_job(id, job.finished(outcome.err().map(|e| e.code())));
                }
                active.0.remove(&id);
                db.fill_recovery_slots(&mut active);
            })?;
        registry.0.insert(id, statement);
        Ok(json!({"job":id}))
    }
}

impl State {
    // The cursor and row changes share one WAL frame. Foreground updates,
    // deletions and reinserts always win over the worker's snapshot.
    pub(crate) fn apply_version_batch(
        &mut self,
        id: u64,
        round: u32,
        keys: &[(String, i64)],
        last: bool,
    ) -> Result<()> {
        let job = Arc::make_mut(self.jobs.get_mut(&id).ok_or(Error::Conflict)?);
        if job.catch_up_rounds != round || keys.len() > 512 {
            return Err(Error::Conflict);
        }
        let cmd = job.command.as_mut().ok_or(Error::Conflict)?;
        let tab = Arc::make_mut(
            self.tables
                .get_mut(text(cmd, "table")?)
                .ok_or(Error::Conflict)?,
        );
        let col = tab.rows.pending_version.clone().ok_or(Error::Conflict)?;
        if !tab.schema.rules.backfilling || cmd["schema"]["rules"]["row_version"] != col {
            return Err(Error::Conflict);
        }
        let mut cursor = cmd["cursor"].as_str().unwrap_or("");
        for (k, v) in keys {
            if k.as_str() <= cursor {
                return Err(Error::Conflict);
            }
            cursor = k;
            if tab
                .rows
                .get(k)?
                .is_some_and(|r| r.get(&col).and_then(V::as_i64) == Some(0))
            {
                let patch = Row::from([(col.clone(), json!(v))]);
                tab.apply(k, &Some(patch), self.seq + 1, &self.pool)?;
            }
        }
        job.catch_up_rounds = round.checked_add(1).ok_or(Error::Conflict)?;
        if last {
            tab.rows.pending_version = None;
            tab.schema.rules.backfilling = false;
            *job = job.finished(None);
        } else {
            cmd["cursor"] = json!(cursor);
        }
        Ok(())
    }
}

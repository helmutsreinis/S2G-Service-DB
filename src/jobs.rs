//! Durable, bounded job requests. Only cancellation handles are process-local.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Jobs(BTreeMap<u64, Statement>);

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
    json!({"job":id,"catch_up_rounds":job.catch_up_rounds,"kind":job.kind,"state":state,"error":job.error})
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
                "alter_column" | "add_check" | "add_column" | "rename_column" | "drop_column"
            ) {
                fail!("expected supported ALTER TABLE")
            }
            cmd
        };
        cmd["table"] = json!(table(&self.selected, text(&cmd, "table")?)?);
        if serde_json::to_vec(&cmd)?.len() > 65536 {
            fail!("job definition too large")
        }
        Ok(cmd)
    }

    pub(super) fn check_job(&self, state: &State, id: u64) -> Result<()> {
        let job = state.jobs.get(&id).ok_or(Error::Conflict)?;
        if job.owner != self.actor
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

    fn save_job(&self, id: u64, job: StoredJob) -> Result<()> {
        let mut tx = self.db.begin(self.actor.clone(), String::new(), false);
        if job.command.is_some() {
            self.authorized_admin()?;
            if tx.base.schema_epoch() != job.epoch || tx.base.revision() != job.revision {
                return Err(Error::Conflict);
            }
        }
        tx.put(Change::Job(id, job))?;
        self.db.publish(tx)?;
        Ok(())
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
        let (id, job) = if matches!(op, "start_index" | "start_validation" | "start_alter") {
            if registry.0.len() >= 2 {
                fail!("background job limit")
            }
            let id = state.seq.checked_add(1).ok_or(Error::Unknown)?;
            let job = StoredJob {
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
            (id, (**job).clone())
        };
        let command = job.command.clone().ok_or(Error::Conflict)?;
        let statement = Statement::new();
        let control = statement.clone();
        let mut session = self.fork_session();
        session.worker = Some(id);
        let permit = self.db.enter()?;
        std::thread::Builder::new()
            .name(job.kind.clone())
            .spawn(move || {
                let _permit = permit;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
                if db
                    .snapshot()
                    .jobs
                    .get(&id)
                    .is_some_and(|j| j.command.is_some())
                {
                    let _ = session.save_job(id, job.finished(outcome.err().map(|e| e.code())));
                }
                active.0.remove(&id);
            })?;
        registry.0.insert(id, statement);
        Ok(json!({"job":id}))
    }
}

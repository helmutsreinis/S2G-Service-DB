//! Bounded, process-local handles for independent index builds.
use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Jobs {
    next: u64,
    jobs: VecDeque<(u64, Statement, Arc<Mutex<V>>)>,
}

impl Session {
    pub(super) fn index_job(&self, q: &V) -> Result<V> {
        self.authorized_admin()?;
        let mut registry = self.db.0.jobs.lock().map_err(|_| Error::Unknown)?;
        if q["op"] != "start_index" {
            let id = q["job"].as_u64().ok_or_else(|| invalid("job id"))?;
            let (_, statement, status) = registry
                .jobs
                .iter()
                .find(|j| j.0 == id)
                .ok_or_else(|| invalid("unknown index job"))?;
            if q["op"] == "cancel_index" {
                return Ok(json!({"cancelled":statement.cancel()}));
            }
            return Ok(status.lock().map_err(|_| Error::Unknown)?.clone());
        }
        let table = table(&self.selected, text(q, "table")?)?;
        let column = text(q, "column")?;
        if column.len() > 4096 || column.split(',').count() > 32 {
            fail!("invalid index columns")
        }
        for part in column.split(',') {
            name(part)?;
        }
        let mut cmd = json!({"op":"index","table":table,"column":column});
        if q.get("index").is_some() {
            cmd["index"] = json!(name(text(q, "index")?)?);
        }
        let mut running = 0;
        let mut finished = None;
        for (i, (_, _, v)) in registry.jobs.iter().enumerate() {
            if v.lock().map_err(|_| Error::Unknown)?["state"] == "running" {
                running += 1;
            } else if finished.is_none() {
                finished = Some(i);
            }
        }
        if running >= 2 {
            fail!("index job limit")
        }
        if registry.jobs.len() >= 16 {
            registry.jobs.remove(finished.ok_or(Error::Unknown)?);
        }
        registry.next += 1;
        let id = registry.next;
        let statement = Statement::new();
        let control = statement.clone();
        let status = Arc::new(Mutex::new(json!({"job":id,"state":"running"})));
        let result = status.clone();
        let mut session = self.fork_session();
        std::thread::Builder::new()
            .name("index-build".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    session.run_cancellable(cmd, &control)
                }))
                .unwrap_or(Err(Error::Unknown));
                *result.lock().unwrap_or_else(|e| e.into_inner()) = match outcome {
                    Ok(_) => json!({"job":id,"state":"completed"}),
                    Err(e) => json!({"job":id,"state":"failed","error":e.code()}),
                };
            })?;
        registry.jobs.push_back((id, statement, status));
        Ok(json!({"job":id}))
    }
}

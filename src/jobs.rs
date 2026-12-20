//! Bounded, process-local handles for independent schema and index jobs.
use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Jobs {
    next: u64,
    jobs: VecDeque<(u64, Statement, Arc<Mutex<V>>)>,
}

impl Session {
    pub(super) fn background_job(&self, q: &V) -> Result<V> {
        self.authorized_admin()?;
        let mut registry = self.db.0.jobs.lock().map_err(|_| Error::Unknown)?;
        let op = text(q, "op")?;
        let dry = op == "start_validation";
        if !matches!(op, "start_index" | "start_alter" | "start_validation") {
            let id = q["job"].as_u64().ok_or_else(|| invalid("job id"))?;
            let (_, statement, status) = registry
                .jobs
                .iter()
                .find(|j| j.0 == id)
                .ok_or_else(|| invalid("unknown job"))?;
            if matches!(op, "cancel_index" | "cancel_schema") {
                return Ok(json!({"cancelled":statement.cancel()}));
            }
            return Ok(status.lock().map_err(|_| Error::Unknown)?.clone());
        }
        let cmd = if op == "start_index" {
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
            cmd
        } else {
            let cmd = crate::sql::parse(text(q, "sql")?, &q["args"])?;
            match text(&cmd, "op")? {
                "alter_column" | "add_check" => {}
                "add_column" => {
                    let add: Schema = serde_json::from_value(cmd["schema"].clone())?;
                    if !add.defaults.is_empty() || !add.required.is_empty() {
                        fail!("background ADD requires a nullable column without default")
                    }
                }
                _ => fail!("expected ALTER COLUMN, ADD CHECK or nullable ADD COLUMN"),
            }
            cmd
        };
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
            fail!("background job limit")
        }
        if registry.jobs.len() >= 16 {
            registry.jobs.remove(finished.ok_or(Error::Unknown)?);
        }
        registry.next += 1;
        let id = registry.next;
        let statement = Statement::new();
        let control = statement.clone();
        let kind = op.to_owned();
        let status = Arc::new(Mutex::new(json!({"job":id,"kind":kind,"state":"running"})));
        let result = status.clone();
        let mut session = self.fork_session();
        std::thread::Builder::new()
            .name(kind.clone())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Validation runs on a private snapshot. Dropping this session
                    // discards the proposed catalog and its unpublished audit.
                    if dry {
                        session.run(json!({"op":"begin"}))?;
                    }
                    session.run_cancellable(cmd, &control)
                }))
                .unwrap_or(Err(Error::Unknown));
                *result.lock().unwrap_or_else(|e| e.into_inner()) = match outcome {
                    Ok(_) => json!({"job":id,"kind":kind,"state":"completed"}),
                    Err(e) => json!({"job":id,"kind":kind,"state":"failed","error":e.code()}),
                };
            })?;
        registry.jobs.push_back((id, statement, status));
        Ok(json!({"job":id}))
    }
}

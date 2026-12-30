//! Never store request text, parameters, row keys, error strings or credentials.
//! Administrative mutations and protected writes log in their own frame.
//! Rejected attempts and protected reads survive a later user rollback.
use super::*;

pub(super) fn action(op: &str) -> &str {
    match op {
        "create_sequence"
        | "install_rules"
        | "bind_foreign_keys"
        | "migrate"
        | "migrations"
        | "start_index"
        | "start_validation"
        | "resume_job"
        | "list_jobs"
        | "start_alter"
        | "schema_job"
        | "cancel_schema"
        | "cancel_index"
        | "index_job"
        | "indexes"
        | "databases"
        | "statistics"
        | "analyze"
        | "rename_column"
        | "drop_column"
        | "add_column"
        | "alter_column"
        | "add_check"
        | "add_unique"
        | "drop_unique"
        | "drop_constraint"
        | "drop_foreign"
        | "drop_check"
        | "add_foreign"
        | "drop_index"
        | "rename_table"
        | "drop_table"
        | "truncate"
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
        | "monitor"
        | "sessions"
        | "kill_query"
        | "disconnect_session"
        | "atomic"
        | "set_expiry"
        | "security_policy"
        | "login"
        | "role"
        | "member"
        | "unmember"
        | "user"
        | "grant"
        | "deny"
        | "revoke"
        | "enable"
        | "disable"
        | "password"
        | "revoke_sessions"
        | "audit"
        | "hook"
        | "pause"
        | "resume"
        | "database"
        | "create"
        | "collection"
        | "index"
        | "approve"
        | "execute"
        | "submit"
        | "preview"
        | "cascade_preview"
        | "search_values"
        | "sql_impact"
        | "generate_rows"
        | "cascade_plans"
        | "tree"
        | "delete"
        | "get"
        | "get_many"
        | "read_batch"
        | "select"
        | "explain"
        | "call"
        | "describe"
        | "list"
        | "insert"
        | "decrement"
        | "increment"
        | "update"
        | "insert_many"
        | "upsert"
        | "bulk_insert"
        | "import_batch"
        | "update_set"
        | "delete_set"
        | "patch"
        | "changes"
        | "consumer_status"
        | "ack_changes"
        | "write_pipeline"
        | "save_hook"
        | "drop_hook"
        | "test_hook"
        | "replay_hook"
        | "preview_hook"
        | "set_delivery_policy"
        | "delivery_history"
        | "webhook_workspace"
        | "create_procedure"
        | "create_view"
        | "drop_view"
        | "views"
        | "describe_view"
        | "drop_procedure"
        | "grant_execute"
        | "revoke_execute"
        | "retain_history"
        | "retain_audit"
        | "retain_changes"
        | "hooks"
        | "deliveries"
        | "users"
        | "grants"
        | "commit"
        | "checkpoint"
        | "reclaim"
        | "plans"
        | "procedures"
        | "stats"
        | "write_stats"
        | "describe_procedure"
        | "prepare"
        | "deallocate"
        | "prepared_stats"
        | "sql"
        | "savepoint"
        | "rollback_to"
        | "release_savepoint"
        | "begin"
        | "rollback" => op,
        _ => "command",
    }
}

impl Database {
    pub(super) fn record_access(
        &self,
        user: &str,
        agent: bool,
        tenant: Option<&str>,
        op: &str,
        outcome: &str,
        table: Option<&str>,
    ) -> Result<()> {
        if self.0.readonly {
            return Ok(());
        }
        let entry = json!({"user":user,"agent":agent,"tenant":tenant,"action":action(op),"outcome":outcome,"table":table,
            "time":now(),"correlation_id":token()});
        let _request = self.0.maintenance.foreground();
        // Decisions are mandatory even when a full pipeline just rejected
        // a command. Wait outside the log lock and never drop a decision.
        let mut queue = self.0.pending.lock().map_err(|_| Error::Unknown)?;
        queue.waiting_decisions += 1;
        let mut queue = self
            .0
            .space
            .wait_while(queue, |q| q.occupied() >= 128)
            .map_err(|_| Error::Unknown)?;
        queue.waiting_decisions -= 1;
        let rx = queue.enqueue(Item::Decision(entry));
        let lead = self.admit(queue);
        self.finish_write(rx, lead).map(|_| ())
    }

    pub(super) fn prepare_decision(
        entry: &V,
        base: &Arc<State>,
        buf: &mut Vec<u8>,
        times: &mut Preparation,
    ) -> Result<(Arc<State>, V, bool)> {
        let seq = base.seq + 1;
        let mut entry = entry.clone();
        entry["seq"] = json!(seq);
        let change = Change::Audit(entry);
        let mut next = base.clone();
        let state = Arc::make_mut(&mut next);
        state.change(&change)?;
        state.seq = seq;
        let begin = Instant::now();
        Log::encode_into(buf, seq, &[change])?;
        times.encode_ns = nanos(begin.elapsed());
        Ok((next, V::Null, false))
    }
}

impl Session {
    pub(super) fn run_logged(
        &mut self,
        q: V,
        statement: Option<&Statement>,
        request: Option<&activity::Request>,
        columns: Option<&mut Vec<String>>,
    ) -> Result<V> {
        let owner = self.db.clone();
        let _migration = if q["op"] == "migrate" {
            let waiting = owner.0.activity.migrations.wait();
            let guard = owner.0.migration.lock().map_err(|_| Error::Unknown)?;
            drop(waiting);
            Some((owner.0.activity.migrations.hold(), guard))
        } else {
            None
        };
        let current = self.db.snapshot();
        let actor = &self.actor;
        let known = current
            .users
            .get(actor)
            .filter(|u| u.active && u.generation == self.generation);
        if known.is_none() || current.expired(actor) || now() >= self.expires {
            self.tx = None;
            if current.policy.is_some() {
                self.db
                    .record_access(actor, self.agent, None, "command", "revoked", None)?;
            }
            return Err(Error::Denied);
        }
        let mut prepared = None;
        let mut preview = None;
        let stream = q["op"] == "stream_page";
        let impact = q["op"] == "sql_impact";
        let q = if q["op"] == "execute_prepared" || q["op"] == "sql" || stream || impact {
            let parsed = if q["op"] == "execute_prepared" {
                self.bind_prepared(&q).map(|(id, cmd)| {
                    preview = self.prepared.get(&id).and_then(|p| p.preview.clone());
                    prepared = Some(id);
                    cmd
                })
            } else {
                crate::sql::observed(text(&q, "sql")?, Some(&q["params"]), &mut preview).and_then(
                    |mut cmd| {
                        if stream {
                            if cmd["op"] != "select" || self.tx.is_none() || !q["page"].is_object()
                            {
                                fail!(
                                    "stream_page requires SELECT, a page and an active transaction"
                                )
                            }
                            cmd["stream"] = json!(true);
                            cmd["stream_query"] =
                                json!(crate::storage::digest(&serde_json::to_vec(&cmd)?));
                            cmd["result_bytes"] = json!(3 << 20);
                        }
                        Ok(cmd)
                    },
                )
            };
            match parsed {
                Ok(mut bound) => {
                    let state = self.tx.as_ref().map_or(&current, |tx| &tx.s);
                    crate::sql::bind_target(&mut bound, state, &self.selected);
                    if bound["op"] == "select" {
                        for key in ["page", "result_bytes"] {
                            if let Some(value) = q.get(key) {
                                bound[key] = value.clone();
                            }
                        }
                    }
                    if impact {
                        json!({"op":"sql_impact","table":bound["table"],"statement":bound})
                    } else {
                        bound
                    }
                }
                Err(e) => {
                    if current.policy.is_some() {
                        self.db.record_access(
                            actor,
                            self.agent,
                            current.tenant(actor),
                            "sql",
                            "rejected",
                            None,
                        )?;
                    }
                    return Err(e);
                }
            }
        } else {
            q
        };
        let op = action(text(&q, "op")?).to_owned();
        if let Some(request) = request
            && (preview.is_some() || stream || prepared.is_some())
        {
            request.describe(&op, preview);
        }
        let read = (matches!(
            op.as_str(),
            "decrement" | "increment" | "update_set" | "delete_set"
        ) && self.tx.is_some())
            || matches!(
                op.as_str(),
                "get"
                    | "statistics"
                    | "get_many"
                    | "read_batch"
                    | "monitor"
                    | "sessions"
                    | "kill_query"
                    | "disconnect_session"
                    | "select"
                    | "explain"
                    | "changes"
                    | "consumer_status"
                    | "tree"
                    | "preview"
                    | "cascade_preview"
                    | "search_values"
                    | "sql_impact"
                    | "generate_rows"
                    | "cascade_plans"
                    | "describe"
                    | "describe_view"
                    | "views"
                    | "delivery_history"
                    | "webhook_workspace"
                    | "deliveries"
                    | "preview_hook"
                    | "security_policy"
                    | "list"
                    | "audit"
            );
        let sensitive =
            read && current.policy.is_some() && !matches!(op.as_str(), "list" | "views" | "audit");
        let deadline = if read {
            current.grant_deadline(actor)
        } else {
            u64::MAX
        };
        let target = if sensitive {
            q["table"]
                .as_str()
                .and_then(|t| table(&self.selected, t).ok())
                .filter(|t| current.tables.contains_key(t))
        } else {
            None
        };
        let result = self.run_bound(q, statement, current.clone(), prepared, columns);
        let outcome = match &result {
            Ok(_) if read => {
                let live = self.db.snapshot();
                if live.revision() != current.revision()
                    || !Arc::ptr_eq(&current.users, &live.users)
                    || live.expired(&self.actor)
                    || now() >= self.expires.min(deadline)
                {
                    self.tx = None;
                    self.db.record_access(
                        &self.actor,
                        self.agent,
                        current.tenant(&self.actor),
                        &op,
                        "revoked",
                        None,
                    )?;
                    return Err(Error::Denied);
                }
                if !sensitive {
                    return result;
                }
                if let Some(s) = statement {
                    s.seal()?;
                }
                "read"
            }
            Ok(values)
                if op == "write_pipeline"
                    && values
                        .as_array()
                        .is_some_and(|v| v.iter().any(|r| r["error"] == "DENIED")) =>
            {
                "contains_denial"
            }
            Err(Error::Denied) => "denied",
            Err(
                Error::Invalid(_)
                | Error::Json(_)
                | Error::Conflict
                | Error::GuardFailed { .. }
                | Error::AmbiguousKey
                | Error::DuplicateKey
                | Error::ForeignKey
                | Error::CheckViolation
                | Error::NotNull
                | Error::DatabaseExists
                | Error::DatabaseNotFound
                | Error::NoDatabaseSelected
                | Error::TableExists
                | Error::TableNotFound
                | Error::ColumnExists
                | Error::ColumnNotFound
                | Error::IndexExists
                | Error::IndexNotFound
                | Error::SchemaMismatch
                | Error::DependencyExists
                | Error::MigrationMismatch,
            ) if current.policy.is_some() => "rejected",
            _ => return result,
        };
        self.db.record_access(
            &self.actor,
            self.agent,
            current.tenant(&self.actor),
            &op,
            outcome,
            target.as_deref(),
        )?;
        // A revocation can have committed while this decision waited for
        // the writer. Withhold the result even if the audit itself succeeded.
        if outcome == "read" {
            let live = self.db.snapshot();
            if live.revision() != current.revision()
                || !Arc::ptr_eq(&current.users, &live.users)
                || live.expired(&self.actor)
                || now() >= self.expires.min(deadline)
            {
                self.tx = None;
                self.db.record_access(
                    &self.actor,
                    self.agent,
                    current.tenant(&self.actor),
                    &op,
                    "revoked",
                    None,
                )?;
                return Err(Error::Denied);
            }
        }
        result
    }
}

impl Txn {
    pub(crate) fn annotate(&mut self, entry: &mut V) {
        let id = self.correlation.get_or_insert_with(token);
        entry["correlation_id"] = json!(id);
        entry["user"] = json!(self.actor);
        entry["agent"] = json!(self.agent);
        if entry.get("tenant").is_none() {
            entry["tenant"] = json!(self.base.tenant(&self.actor));
        }
        entry["outcome"] = json!("committed");
        entry["time"] = json!(now());
        entry["seq"] = json!(self.s.seq + 1);
    }
    pub(crate) fn read_audit(&self, q: &V) -> Result<V> {
        let before = match q.get("before") {
            Some(n) => n
                .as_u64()
                .ok_or_else(|| invalid("invalid audit sequence"))?,
            None => u64::MAX,
        };
        let mut rows = Vec::new();
        for entry in self.s.audit.iter().rev() {
            self.check_cancel()?;
            if entry["seq"].as_u64().unwrap_or_default() >= before
                || ["action", "user", "outcome", "tenant", "correlation_id"]
                    .iter()
                    .any(|&k| q.get(k).is_some_and(|v| v != &entry[k]))
            {
                continue;
            }
            // Run hints belong to the recovery code. Never publish them to
            // delegated audit readers.
            let mut item = (**entry).clone();
            if !self.user().admin
                && let Some(map) = item.as_object_mut()
            {
                map.remove("build");
            }
            rows.push(item);
            if rows.len() == 100 {
                break;
            }
        }
        Ok(V::Array(rows))
    }
}

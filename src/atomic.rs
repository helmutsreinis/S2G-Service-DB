//! Bounded, ordered mutations evaluated at one position in the writer queue.
//! No callbacks, external effects, arbitrary SQL or nested session control.
use super::*;

fn fields(q: &V, allowed: &[&str]) -> Result<()> {
    if q.as_object()
        .is_none_or(|o| o.keys().any(|k| !allowed.contains(&k.as_str())))
    {
        fail!("unexpected batch field")
    }
    Ok(())
}

impl Txn {
    // A read batch is one table access on one snapshot. Do not allow
    // unreported joins, nested commands, or per-step session controls.
    pub(super) fn read_batch(&mut self, q: &V) -> Result<V> {
        let table = self.target(q)?;
        self.access(&table, READ)?;
        let commands = q["commands"]
            .as_array()
            .filter(|v| (1..=16).contains(&v.len()))
            .ok_or_else(|| invalid("read_batch requires 1..16 reads"))?;
        let mut input = crate::commit::JsonBudget(4 << 20);
        let mut output = crate::commit::JsonBudget((4 << 20) - 1024);
        let mut charge = crate::budget::QueryCharge::default();
        let mut results = Vec::with_capacity(commands.len());
        for command in commands {
            self.check_cancel()?;
            serde_json::to_writer(&mut input, command)
                .map_err(|_| invalid("read_batch too large"))?;
            let mut query = command.clone();
            if !matches!(text(&query, "op")?, "get" | "get_many" | "select")
                || query["where"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|f| f[1] == "in_select" || f[1] == "exists"))
                || [
                    "table",
                    "join",
                    "union",
                    "operation_id",
                    "operation_seq",
                    "statement_id",
                    "statement_timeout_ms",
                ]
                .iter()
                .any(|k| query.get(k).is_some())
            {
                fail!("expected a single-table read without session controls")
            }
            query["table"] = json!(table);
            let result = self.execute(&query)?;
            serde_json::to_writer(&mut output, &result)
                .map_err(|_| invalid("read_batch result too large"))?;
            charge.resize(
                &self.s.pool,
                (4 << 20) - 1024 - output.0 + (results.len() + 1) * size_of::<V>(),
            )?;
            charge.output(&self.s.pool, &result)?;
            results.push(result);
        }
        Ok(V::Array(results))
    }

    pub(super) fn atomic(&mut self, q: &V) -> Result<V> {
        if self.agent
            || (self.pin.is_some() && (q["versions"] != true || q.get("operation_id").is_some()))
        {
            return Err(Error::Denied);
        }
        fields(
            q,
            &[
                "op",
                "commands",
                "operation_id",
                "operation_seq",
                "versions",
            ],
        )?;
        let versions = match q.get("versions") {
            None => false,
            Some(V::Bool(v)) => *v,
            _ => fail!("versions must be boolean"),
        };
        let mut results = Vec::new();
        // Only caller-bound composite key fields can flow to a later command.
        let mut composite: Vec<Option<(String, String, Row)>> = Vec::new();
        let mut identities: Vec<Option<(String, String, i64)>> = Vec::new();
        let commands = q["commands"]
            .as_array()
            .filter(|v| (1..=64).contains(&v.len()))
            .ok_or_else(|| invalid("atomic requires 1..64 commands"))?;
        if serde_json::to_writer(crate::commit::JsonBudget(4 << 20), q).is_err() {
            fail!("atomic request too large")
        }
        if q.get("operation_seq").is_some() && q.get("operation_id").is_none() {
            fail!("operation_seq requires operation_id")
        }
        let mut writes = 0usize;
        for (step, cmd) in commands.iter().enumerate() {
            let failed = || Error::GuardFailed {
                step: Some(step),
                missing: None,
            };
            self.check_cancel()?;
            let op = text(cmd, "op")?;
            // Versioned saves accept only bound single-row mutations. Check
            // the declared key order before using a positional composite ID.
            if versions {
                let t = self.target(cmd)?;
                let delete = op == "delete";
                match op {
                    "insert" => fields(
                        cmd,
                        &[
                            "op",
                            "table",
                            "row",
                            "returning",
                            "identity",
                            "identity_type",
                            "references",
                        ],
                    )?,
                    "update" | "delete" => {
                        if delete {
                            fields(cmd, &["op", "table", "id", "key_columns", "equals"])?;
                        } else {
                            fields(
                                cmd,
                                &[
                                    "op",
                                    "table",
                                    "row",
                                    "id",
                                    "key_columns",
                                    "equals",
                                    "returning",
                                    "references",
                                ],
                            )?;
                        }
                        let a = self.access(&t, READ | if delete { DELETE } else { UPDATE })?;
                        let pk = &self.s.get(&t)?.schema.pk;
                        if cmd["key_columns"].as_str() != Some(pk.as_str()) {
                            fail!("expected primary key columns")
                        }
                        for col in pk.split(',') {
                            a.read(col)?;
                        }
                        if delete {
                            a.full()?;
                        } else {
                            for col in normalize(&cmd["row"])?.keys() {
                                a.write(col)?;
                                if includes(pk, col) {
                                    fail!("cannot change batch key")
                                }
                            }
                        }
                        self.guard_row(cmd, step)?;
                    }
                    _ => fail!("expected versioned save mutation"),
                }
                let identity =
                    if cmd.get("identity").is_some() || cmd.get("identity_type").is_some() {
                        let col = name(text(cmd, "identity")?)?;
                        self.access(&t, INSERT)?;
                        let s = &self.s.get(&t)?.schema;
                        if s.pk != col
                            || (cmd.get("identity_type").is_some()
                                && s.fields.get(&col).map(String::as_str)
                                    != Some(text(cmd, "identity_type")?))
                            || s.rules.generate.get(&col).map(String::as_str) != Some("identity")
                            || normalize(&cmd["row"])?.contains_key(&col)
                        {
                            fail!("expected an omitted identity primary key")
                        }
                        Some(col)
                    } else {
                        None
                    };
                // References are local to this frame, including inside BEGIN.
                let mut bound;
                let command = if let Some(refs) = cmd.get("references") {
                    let refs = normalize(refs)?;
                    if refs.is_empty() || refs.len() > 32 {
                        fail!("invalid reference count")
                    }
                    let a = self.access(&t, if op == "insert" { INSERT } else { UPDATE })?;
                    let schema = &self.s.get(&t)?.schema;
                    let mut row = normalize(&cmd["row"])?;
                    for (col, source) in &refs {
                        a.write(col)?;
                        let index = source
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|&i| i < step)
                            .ok_or_else(|| invalid("expected earlier insert"))?;
                        let (parent, pk, value) = if let Some((parent, pk, id)) = &identities[index]
                        {
                            (parent, pk, json!(id))
                        } else if let Some((parent, pk, values)) = &composite[index] {
                            let mut matches = schema.foreign.iter().filter(|fk| {
                                &fk.parent == parent
                                    && &fk.target == pk
                                    && includes(&fk.col, col)
                                    && fk.col.split(',').all(|c| refs.get(c) == Some(source))
                            });
                            let fk = matches
                                .next()
                                .ok_or_else(|| invalid("expected complete composite reference"))?;
                            if matches.next().is_some() {
                                fail!("ambiguous composite reference")
                            }
                            let value = fk
                                .col
                                .split(',')
                                .zip(pk.split(','))
                                .find_map(|(c, k)| (c == col).then(|| values.get(k)).flatten())
                                .ok_or_else(|| invalid("expected explicit composite key"))?;
                            (parent, pk, value.clone())
                        } else {
                            fail!("expected earlier generated identity or composite key")
                        };
                        if (op == "update" && includes(&schema.pk, col))
                            || identity.as_ref() == Some(col)
                            || (!pk.contains(',')
                                && !schema.foreign.iter().any(|fk| {
                                    &fk.col == col && &fk.parent == parent && &fk.target == pk
                                }))
                            || row.insert(col.clone(), value).is_some()
                        {
                            fail!("expected omitted foreign key")
                        }
                    }
                    bound = cmd.clone();
                    bound["row"] = V::Object(row.into_iter().collect());
                    &bound
                } else {
                    cmd
                };
                let result = self.execute(command)?;
                composite.push(
                    if op == "insert" && self.s.get(&t)?.schema.pk.contains(',') {
                        let pk = &self.s.get(&t)?.schema.pk;
                        let mut values = normalize(&command["row"])?;
                        values.retain(|c, _| includes(pk, c));
                        Some((t.clone(), pk.clone(), values))
                    } else {
                        None
                    },
                );
                identities.push(if let Some(col) = identity {
                    Some((
                        t,
                        col,
                        result["id"]
                            .as_i64()
                            .ok_or_else(|| invalid("invalid generated identity"))?,
                    ))
                } else {
                    None
                });
                results.push(result.get("version").cloned().unwrap_or(V::Null));
                writes += 1;
                continue;
            }
            let allowed: &[&str] = match op {
                "guard" => &["op", "table", "id", "by", "equals"],
                "insert" => &["op", "table", "row"],
                "upsert" => &["op", "table", "row", "target", "set", "nothing"],
                "insert_many" => &["op", "table", "rows"],
                "update" => &["op", "table", "id", "by", "row"],
                "decrement" | "increment" => &["op", "table", "id", "by", "column", "amount"],
                "delete" => &["op", "table", "id", "by", "budget"],
                _ => fail!("unsupported atomic step"),
            };
            fields(cmd, allowed)?;
            if op == "guard" {
                self.guard_row(cmd, step)?;
                continue;
            }
            writes += if op == "insert_many" {
                cmd["rows"].as_array().map_or(0, Vec::len)
            } else {
                1
            };
            if writes > 1024 {
                fail!("atomic batch exceeds 1024 input rows")
            }
            let result = if cmd.get("by").is_some() {
                self.indexed_mutation(cmd, Some(step))?
            } else {
                self.execute(cmd)?
            };
            if result["affected"] == 0 {
                return Err(failed());
            }
        }
        if writes == 0 {
            fail!("atomic batch needs a mutation")
        }
        if versions {
            let mut response = json!({"applied":commands.len(),"versions":results});
            if identities.iter().any(Option::is_some) {
                response["identities"] = V::Array(
                    identities
                        .into_iter()
                        .map(|entry| entry.map_or(V::Null, |(_, _, id)| json!(id)))
                        .collect(),
                );
            }
            return Ok(response);
        }
        Ok(json!({"applied":commands.len()}))
    }

    // Freeze the qualifying primary keys before touching rows. The extra key
    // turns a too-large statement into an error instead of a partial change.
    pub(super) fn mutate_set(&mut self, q: &V) -> Result<V> {
        fields(
            q,
            &[
                "op",
                "table",
                "alias",
                "where",
                "logic",
                "all",
                "row",
                "add",
                "computed",
                "batch_limit",
                "operation_id",
                "operation_seq",
                "returning",
                "statement_id",
                "statement_timeout_ms",
            ],
        )?;
        let t = self.target(q)?;
        let delete = q["op"] == "delete_set";
        let returning = self.returning_version(&t, q)?;
        if delete
            && (returning
                || q.get("row").is_some()
                || q.get("add").is_some()
                || q.get("computed").is_some())
        {
            fail!("unexpected delete assignment")
        }
        let access = self.access(&t, READ | if delete { DELETE } else { UPDATE })?;
        let tab = self.s.get(&t)?;
        let pk = tab.schema.pk.clone();
        if tab.schema.collection {
            fail!("set mutations require a table")
        }
        access.read(&pk)?;
        let alias = q
            .get("alias")
            .map(|v| name(v.as_str().ok_or_else(|| invalid("alias"))?))
            .transpose()?;
        if let Some(predicates) = q.get("where") {
            let args = predicates.as_array().ok_or_else(|| invalid("where"))?;
            if args.is_empty()
                || q.get("all").is_some()
                || args
                    .iter()
                    .any(|a| matches!(a[1].as_str(), Some("exists" | "in_select")))
            {
                fail!("expected simple predicates")
            }
        } else if q["all"] != true || q.get("logic").is_some() {
            fail!("set mutation requires WHERE or ALL")
        }
        let mut row = Row::new();
        let mut add = Row::new();
        let mut computed = Row::new();
        if delete {
            access.full()?;
        } else {
            row = normalize(&q["row"])?;
            if let Some(fields) = q.get("add") {
                add = normalize(fields)?;
            }
            if let Some(fields) = q.get("computed") {
                computed = normalize(fields)?;
                if computed
                    .keys()
                    .any(|c| row.contains_key(c) || add.contains_key(c))
                {
                    fail!("duplicate assignment")
                }
            }
            if row.is_empty() && add.is_empty() && computed.is_empty() {
                fail!("empty update")
            }
            for c in row.keys().chain(add.keys()).chain(computed.keys()) {
                access.write(c)?;
                if includes(&pk, c)
                    || tab.schema.rules.row_version.as_ref() == Some(c)
                    || !tab.schema.fields.contains_key(c)
                {
                    fail!("expected non-key column")
                }
            }
            for (c, amount) in &add {
                access.read(c)?;
                if row.contains_key(c)
                    || !amount.is_i64()
                    || !matches!(tab.schema.fields[c].as_str(), "int" | "bigint")
                {
                    fail!("expected integer addition")
                }
            }
        }
        let qualifier = alias
            .as_deref()
            .unwrap_or_else(|| t.rsplit('.').next().unwrap_or(""));
        let batch = q
            .get("batch_limit")
            .map(|n| {
                n.as_u64()
                    .filter(|n| (1..=1024).contains(n))
                    .ok_or_else(|| invalid("mutation LIMIT must be 1..1024"))
            })
            .transpose()?;
        if batch.is_some()
            && !matches!(
                tab.schema.fields.get(&pk).map(String::as_str),
                Some("int" | "bigint")
            )
        {
            fail!("mutation LIMIT requires a single integer primary key")
        }
        let keys = if computed.is_empty()
            && let Some(keys) = self.point_set_keys(tab, qualifier, q, &add, access)?
        {
            keys
        } else {
            let columns = pk
                .split(',')
                .chain(add.keys().map(String::as_str))
                .map(|c| json!({"col":c,"fn":"","as":c}))
                .chain(
                    computed
                        .iter()
                        .map(|(c, expr)| json!({"col":"$expr","fn":"expr","as":c,"expr":expr})),
                )
                .collect::<Vec<_>>();
            let mut select = json!({"op":"select","table":t,"limit":1025});
            if let Some(n) = batch {
                select["limit"] = json!(n);
                select["order"] = json!([[pk, false]]);
            }
            select["cols"] = V::Array(columns);
            if let Some(alias) = alias {
                select["alias"] = V::String(alias);
            }
            for key in ["where", "logic"] {
                if let Some(value) = q.get(key) {
                    select[key] = value.clone();
                }
            }
            self.query(&select)?
        };
        let keys = keys.as_array().ok_or_else(|| invalid("key selection"))?;
        if returning && keys.len() > 1 {
            fail!("RETURNING requires a single matching row")
        }
        if keys.len() > 1024 {
            fail!("set mutation exceeds 1024 matches")
        }
        // Bound repeated large literal patches before copying any row.
        if !delete && !keys.is_empty() {
            serde_json::to_writer(
                crate::commit::JsonBudget(crate::storage::MAX / keys.len()),
                &(&row, &add),
            )
            .map_err(|_| invalid("set assignments exceed the transaction budget"))?;
        }
        let mut result = json!({"affected":keys.len()});
        if batch.is_some() {
            result["last_key"] = keys.last().map_or(V::Null, |item| item[&pk].clone());
        }
        for (index, item) in keys.iter().enumerate() {
            self.check_cancel()?;
            let id = tuple(&pk, |c| item.get(c)).ok_or_else(|| invalid("missing set key"))?;
            if delete {
                self.cascade(&json!({"op":"delete","table":t,"id":id}))?;
            } else {
                let mut patch = if index + 1 == keys.len() {
                    std::mem::take(&mut row)
                } else {
                    row.clone()
                };
                for (col, amount) in &add {
                    let delta = amount.as_i64().ok_or_else(|| invalid("amount"))?;
                    let next = item[col]
                        .as_i64()
                        .and_then(|n| n.checked_add(delta))
                        .ok_or_else(|| invalid("null or overflowing integer"))?;
                    patch.insert(col.clone(), json!(next));
                }
                for col in computed.keys() {
                    patch.insert(
                        col.clone(),
                        item.get(col)
                            .ok_or_else(|| invalid("missing computed value"))?
                            .clone(),
                    );
                }
                let written = self.write_row(t.clone(), patch, Some(&id), None)?;
                if returning {
                    result["version"] = self.stored_version(&t, &written.reply(false)["id"])?;
                }
            }
        }
        if self.base.policy.is_some() && self.pin.is_none() {
            self.put(Change::Audit(
                json!({"action":q["op"],"table":t,"affected":keys.len()}),
            ))?;
        }
        Ok(result)
    }

    fn guard_row(&mut self, q: &V, step: usize) -> Result<()> {
        let failed = |missing| Error::GuardFailed {
            step: Some(step),
            missing: Some(missing),
        };
        let t = self.target(q)?;
        let access = self.access(&t, READ)?;
        let tab = self.s.get(&t)?;
        let mut equals = normalize(&q["equals"])?;
        if (equals.is_empty() && q["op"] == "guard") || equals.len() > 32 {
            fail!("guard requires 1..32 fields")
        }
        for (c, v) in &mut equals {
            access.read(c)?;
            if !v.is_null() {
                tab.schema.validate_cell(c, v)?;
            } else if !tab.schema.fields.contains_key(c) {
                return Err(Error::ColumnNotFound);
            }
        }
        let id = if q.get("by").is_some() {
            self.resolve_index(q, READ)?.ok_or_else(|| failed(true))?
        } else {
            if q["op"] == "guard" {
                access.read(&tab.schema.pk)?;
            }
            q["id"].clone()
        };
        let row = tab
            .rows
            .get(&key(&id)?)?
            .filter(|r| access.visible(r))
            .ok_or_else(|| failed(true))?;
        for (c, v) in equals {
            if self.field(&row, &c)? != v {
                return Err(failed(false));
            }
        }
        if self.base.policy.is_some() {
            self.put(Change::Audit(json!({"action":"guard","table":t})))?;
        }
        Ok(())
    }

    // Secondary indexes are not necessarily unique. Check all visible
    // candidates before allowing a single-row mutation. Never fall back to a scan.
    fn resolve_index(&self, q: &V, mask: u8) -> Result<Option<V>> {
        if q.get("id").is_some() || q.get("pk").is_some() {
            fail!("choose id or by")
        }
        let t = self.target(q)?;
        let a = self.access(&t, mask | READ)?;
        let tab = self.s.get(&t)?;
        a.read(&tab.schema.pk)?;
        let bindings = normalize(&q["by"])?;
        if bindings.is_empty() || bindings.len() > 32 {
            fail!("invalid index binding")
        }
        for (c, v) in &bindings {
            a.read(c)?;
            if !crate::query::exact(tab.schema.fields.get(c), v) {
                fail!("expected exact scalar index key")
            }
        }
        let cols = std::iter::once(&tab.schema.pk)
            .chain(tab.idx.keys())
            .find(|cols| {
                let mut keys = cols.split(',');
                keys.clone().count() == bindings.len() && keys.all(|c| bindings.contains_key(c))
            })
            .ok_or(Error::IndexNotFound)?;
        let value = if bindings.len() == 1 {
            bindings[cols].clone()
        } else {
            V::Array(cols.split(',').map(|c| bindings[c].clone()).collect())
        };
        let mut found = None;
        for (n, item) in tab.lookup(cols, &value)?.enumerate() {
            self.check_cancel()?;
            if n >= 1024 {
                fail!("index candidate budget exceeded")
            }
            let row = tab
                .rows
                .get(&item?)?
                .ok_or_else(|| invalid("missing index row"))?;
            if !a.visible(&row) {
                continue;
            }
            if found.is_some() {
                return Err(Error::AmbiguousKey);
            }
            found = Some(
                tuple(&tab.schema.pk, |c| row.get(c))
                    .ok_or_else(|| invalid("missing primary key"))?,
            );
        }
        Ok(found)
    }

    pub(super) fn indexed_mutation(&mut self, q: &V, step: Option<usize>) -> Result<V> {
        // An optimistic snapshot could miss a second matching row at commit.
        if self.pin.is_some() && !self.agent {
            fail!("indexed mutations require autocommit or an atomic batch")
        }
        if self.agent {
            return Err(Error::Denied);
        }
        let op = text(q, "op")?;
        let t = self.target(q)?;
        let mask = if op == "delete" { DELETE } else { UPDATE };
        let access = self.access(&t, READ | mask)?;
        match op {
            "delete" => access.full()?,
            "decrement" | "increment" => {
                let col = name(text(q, "column")?)?;
                access.read(&col)?;
                access.write(&col)?;
            }
            "update" => {
                for col in normalize(&q["row"])?.keys() {
                    access.write(col)?;
                }
            }
            _ => fail!("unsupported index mutation"),
        }
        let Some(id) = self.resolve_index(q, mask)? else {
            if step.is_some() {
                return Err(Error::GuardFailed {
                    step,
                    missing: Some(true),
                });
            }
            if self.base.policy.is_some() {
                self.put(Change::Audit(json!({"action":op,"table":t,"affected":0})))?;
            }
            return Ok(json!({"affected":0}));
        };
        let mut bound = q.clone();
        bound
            .as_object_mut()
            .ok_or_else(|| invalid("command"))?
            .remove("by");
        bound["id"] = id;
        let result = self.execute(&bound)?;
        if step.is_some() && result["affected"] == 0 {
            return Err(Error::GuardFailed {
                step,
                missing: Some(false),
            });
        }
        Ok(json!({"affected":result.get("affected").cloned().unwrap_or(json!(1))}))
    }
}

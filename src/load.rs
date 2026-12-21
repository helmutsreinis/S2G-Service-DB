//! Resolve conflicts against the same private state that receives the write.
use super::*;
use std::collections::BTreeSet;

// Bulk requests only need counts. Materialize JSON for individual replies.
pub(super) enum Outcome {
    Applied(V),
    Updated(V),
    Skipped(Option<V>),
    Rekey(V),
}
impl Outcome {
    pub(super) fn reply(self, upsert: bool) -> V {
        match self {
            Self::Applied(id) if upsert => json!({"id":id,"action":"insert"}),
            Self::Applied(id) => json!({"id":id}),
            Self::Updated(id) => json!({"id":id,"action":"update"}),
            Self::Skipped(Some(id)) => json!({"id":id,"action":"skip"}),
            Self::Skipped(None) => json!({"action":"skip"}),
            Self::Rekey(result) => result,
        }
    }
}

fn columns(v: &V) -> Result<Vec<String>> {
    let cols = v
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 1024)
        .ok_or_else(|| invalid("column list"))?;
    let mut seen = BTreeSet::new();
    cols.iter()
        .map(|x| {
            let c = name(x.as_str().ok_or_else(|| invalid("column name"))?)?;
            if !seen.insert(c.clone()) {
                fail!("duplicate column")
            }
            Ok(c)
        })
        .collect()
}

pub(super) struct Conflict {
    pub(super) target: String,
    set: Option<Vec<String>>,
    nothing: bool,
    any: bool,
}

// Preserve the existing ledger's JSON spelling for exact compare-and-swap.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Progress {
    import_id: String,
    rows: u64,
    inserted: u64,
    updated: u64,
    skipped: u64,
    prefix: String,
    pending_sequence: Option<u64>,
    pending_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_binding: Option<String>,
}
impl Txn {
    fn advance_import(&mut self, table: &str, q: &V, counts: [usize; 3]) -> Result<()> {
        let db = table.split_once('.').ok_or_else(|| invalid("database"))?.0;
        let ledger = format!("{db}.pulse_import_checkpoints");
        if table == ledger {
            fail!("reserved import destination")
        }
        self.access(&ledger, READ)?.full()?;
        let guid = text(q, "import_id")?;
        let id = guid.replace('-', "");
        let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
        let prefix = text(q, "prefix")?;
        let binding = q
            .get("binding")
            .filter(|v| !v.is_null())
            .map(|v| v.as_str().ok_or_else(|| invalid("binding")))
            .transpose()?;
        if !hex(&id, 32)
            || guid.len() != 36
            || !hex(prefix, 64)
            || binding.is_some_and(|s| !hex(s, 64))
        {
            fail!("invalid import metadata")
        }
        let mut p = if q["prior"].is_null() {
            Progress {
                import_id: guid.into(),
                rows: 0,
                inserted: 0,
                updated: 0,
                skipped: 0,
                prefix: String::new(),
                pending_sequence: None,
                pending_digest: None,
                source_binding: binding.map(String::from),
            }
        } else {
            let prior = text(q, "prior")?;
            if prior.len() > 1024 {
                fail!("import checkpoint size")
            }
            let old: Progress = serde_json::from_str(prior)?;
            if old.import_id != guid
                || old.source_binding.as_deref() != binding
                || old.pending_sequence.is_some()
                || old.pending_digest.is_some()
                || !hex(&old.prefix, 64)
                || old.rows == 0
                || old
                    .inserted
                    .checked_add(old.updated)
                    .and_then(|v| v.checked_add(old.skipped))
                    != Some(old.rows)
            {
                fail!("invalid import checkpoint")
            }
            old
        };
        p.rows = p
            .rows
            .checked_add(counts.iter().sum::<usize>() as u64)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or_else(|| invalid("import length"))?;
        p.inserted += counts[0] as u64;
        p.updated += counts[1] as u64;
        p.skipped += counts[2] as u64;
        p.prefix = prefix.into();
        let payload = serde_json::to_string(&p)?;
        let step = if q["prior"].is_null() {
            json!({"op":"insert","table":ledger,"row":{"id":id,"payload":payload}})
        } else {
            json!({"op":"update","table":ledger,"id":id,"key_columns":"id","row":{"payload":payload},"equals":{"payload":q["prior"]}})
        };
        // Use normal guarded mutations so permissions and tenant checks still apply.
        self.atomic(&json!({"op":"atomic","versions":true,"commands":[step]}))?;
        Ok(())
    }

    fn conflict(&self, q: &V, t: &str) -> Result<Conflict> {
        let flag = |k: &str| {
            q.get(k).map_or(Ok(false), |v| {
                v.as_bool().ok_or_else(|| invalid("expected boolean"))
            })
        };
        let nothing = flag("nothing")?;
        let any = flag("any")?;
        let set = q.get("set").map(columns).transpose()?;
        if (nothing && set.is_some()) || (any && (!nothing || q.get("target").is_some())) {
            fail!("invalid conflict action")
        }
        let access = self.access(t, READ | INSERT | if nothing { 0 } else { UPDATE })?;
        access.full()?;
        let s = &self.s.get(t)?.schema;
        let target = match q.get("target") {
            Some(v) => columns(v)?.join(","),
            None => s.pk.clone(),
        };
        if target != s.pk && !s.unique.contains(&target) {
            fail!("expected primary or unique key in declaration order")
        }
        if let Some(fields) = &set {
            for c in fields {
                if includes(&s.pk, c)
                    || self.s.tenant_column(t) == Some(c.as_str())
                    || (!s.collection && !s.fields.contains_key(c))
                {
                    fail!("invalid conflict update column")
                }
            }
        }
        Ok(Conflict {
            target,
            set,
            nothing,
            any,
        })
    }

    pub(super) fn load_rows(&mut self, q: &V) -> Result<V> {
        let t = self.target(q)?;
        self.access(&t, INSERT)?;
        let managed = q["op"] == "import_batch";
        let bulk = managed || q["op"] == "bulk_insert";
        let compact = if bulk {
            Some(columns(&q["columns"])?)
        } else {
            None
        };
        let upsert = q["op"] == "upsert"
            || (bulk
                && match q.get("upsert") {
                    None => false,
                    Some(v) => v.as_bool().ok_or_else(|| invalid("expected boolean"))?,
                });
        let conflict = upsert.then(|| self.conflict(q, &t)).transpose()?;
        if upsert {
            self.conflict_read = true;
        }
        let single = !bulk && upsert && q.get("row").is_some();
        let rows = if single {
            if q.get("rows").is_some() {
                fail!("supply row or rows")
            }
            std::slice::from_ref(&q["row"])
        } else {
            q["rows"]
                .as_array()
                .filter(|r| !r.is_empty() && r.len() <= if bulk { 8192 } else { 1024 })
                .ok_or_else(|| invalid("invalid batch size"))?
                .as_slice()
        };
        let mut budget = crate::commit::JsonBudget(MAX);
        let mut ids = Vec::new();
        let mut counts = [0usize; 3];
        for row in rows {
            self.check_cancel()?;
            let patch = if let Some(cols) = &compact {
                let values = row
                    .as_array()
                    .filter(|v| v.len() == cols.len())
                    .ok_or_else(|| invalid("bulk row width"))?;
                let mut patch = Row::new();
                for (col, v) in cols.iter().zip(values) {
                    patch.insert(col.clone(), v.clone());
                }
                patch
            } else {
                normalize(row)?
            };
            let before = self.changes.len();
            let result = self.write_row(t.clone(), patch, None, conflict.as_ref())?;
            // Charge the expanded writes, including generated values and any
            // cascades. The final WAL check also includes events and receipts.
            if bulk || upsert {
                serde_json::to_writer(&mut budget, &self.changes[before..])
                    .map_err(|_| invalid("expanded batch byte limit"))?;
            }
            if single {
                return Ok(result.reply(upsert));
            }
            let (index, id) = match result {
                Outcome::Applied(id) => (0, id),
                Outcome::Updated(id) => (1, id),
                Outcome::Skipped(id) => (2, id.unwrap_or(V::Null)),
                Outcome::Rekey(mut reply) => (1, reply["id"].take()),
            };
            counts[index] += 1;
            if !bulk {
                ids.push(id)
            }
        }
        if !upsert && !bulk {
            return Ok(json!({"ids":ids}));
        }
        if managed {
            self.advance_import(&t, q, counts)?;
        }
        let mut result = json!({"inserted":counts[0],"updated":counts[1],"skipped":counts[2]});
        if !bulk {
            result["ids"] = V::Array(ids)
        }
        Ok(result)
    }

    pub(super) fn resolve_conflict(
        &mut self,
        t: &str,
        patch: &Row,
        fields: &[String],
        k: &str,
        input_id: &V,
        rule: &Conflict,
    ) -> Result<Option<Outcome>> {
        let tab = self.s.get(t)?;
        let access = self.access(t, READ)?;
        let s = &tab.schema;
        if let Some(cols) = &rule.set
            && cols.iter().any(|c| !fields.contains(c))
        {
            fail!("excluded column must appear in input")
        }
        let get = |c: &str| patch.get(c);
        let hit = if rule.target == s.pk {
            tab.rows
                .contains_key(k)?
                .then_some(std::borrow::Cow::Borrowed(k))
        } else if let Some(v) = tuple(&rule.target, get) {
            tab.lookup(&rule.target, &v)?
                .next()
                .transpose()?
                .map(std::borrow::Cow::Owned)
        } else {
            None
        };
        let Some(key) = hit else {
            if rule.any && tab.duplicate(k, get, |_| true)? {
                if access.scope.is_some() {
                    return Err(Error::Denied);
                }
                return Ok(Some(Outcome::Skipped(None)));
            }
            return Ok(None);
        };
        if access.scope.is_some()
            && !access.visible(tab.rows.get(&key)?.ok_or(Error::Conflict)?.as_ref())
        {
            return Err(Error::Denied);
        }
        if rule.nothing {
            return Ok(Some(Outcome::Skipped(None)));
        }
        let mut updates = Row::new();
        for c in rule.set.as_deref().unwrap_or(fields) {
            if !includes(&s.pk, c) && self.s.tenant_column(t) != Some(c.as_str()) {
                let value = patch
                    .get(c)
                    .ok_or_else(|| invalid("missing conflict value"))?;
                updates.insert(c.clone(), expand(&self.dir, value)?);
            }
        }
        let parsed;
        let id = if key == k {
            input_id
        } else {
            parsed = serde_json::from_str::<V>(&key)?;
            &parsed
        };
        if updates.is_empty() {
            return Ok(Some(Outcome::Skipped(Some(id.clone()))));
        }
        Ok(Some(
            match self.write_row(t.to_owned(), updates, Some(id), None)? {
                Outcome::Applied(id) => Outcome::Updated(id),
                Outcome::Rekey(mut result) => {
                    result["action"] = json!("update");
                    Outcome::Rekey(result)
                }
                other => other,
            },
        ))
    }
}

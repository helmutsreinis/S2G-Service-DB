//! Restrictions intersect existing grants. The authenticated account chooses
//! the tenant. Neither a predicate nor a transport parameter can choose it.
use crate::{Error, Result, engine::Txn, fail, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    sync::Arc,
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
    pub revision: u64,
    pub tables: Map<String, String>,
    accounts: Map<String, Restrictions>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Restrictions {
    tenant: Option<String>,
    columns: Map<String, Columns>,
    auditor: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    monitor: bool,
    expires: Option<u64>,
    service: Option<Service>,
    #[serde(default)]
    timed: Map<String, Timed>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Timed {
    verbs: u8,
    expires: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    table: String,
    verbs: u8,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Columns {
    read: Set<String>,
    write: Set<String>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Access<'a> {
    pub scope: Option<(&'a str, &'a str)>,
    columns: Option<&'a Columns>,
}
impl Access<'_> {
    pub fn visible(self, row: &Record) -> bool {
        self.scope
            .is_none_or(|(field, tenant)| row.get(field).and_then(V::as_str) == Some(tenant))
    }
    pub fn readable(self, col: &str) -> bool {
        self.columns
            .is_none_or(|c| col.split(',').all(|part| c.read.contains(part)))
    }
    pub fn read(self, field: &str) -> Result<()> {
        let c = field.split('.').next().unwrap_or_default();
        if self.readable(&c.to_lowercase()) {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
    pub fn write(self, col: &str) -> Result<()> {
        if self.columns.is_some_and(|c| !c.write.contains(col)) {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn projection(self, fields: &V) -> Result<()> {
        if let Some(fields) = fields.as_array() {
            for field in fields {
                self.read(field.as_str().ok_or_else(|| invalid("field"))?)?;
            }
        }
        Ok(())
    }
    pub fn project(self, tx: &Txn, row: &Record, fields: &V) -> Result<V> {
        self.projection(fields)?;
        if self.columns.is_none() || fields.is_array() {
            return tx.project(row, fields);
        }
        let mut result = Row::new();
        for (c, v) in row.iter().filter(|(k, _)| self.readable(k)) {
            result.insert(c.to_owned(), expand(&tx.dir, v)?);
        }
        Ok(json!(result))
    }
    // A plan fingerprint contains a digest of the complete row, including
    // restricted fields. Do not expose it to a column-limited caller.
    pub fn full(self) -> Result<()> {
        if self.columns.is_some() {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

fn tenant_column(schema: &Schema, col: &str) -> Result<()> {
    if name(col)? != col
        || includes(&schema.pk, col)
        || schema.unique.iter().any(|cols| includes(cols, col))
        || schema
            .partial
            .iter()
            .any(|p| includes(&p.columns, col) || p.field == col)
        || schema.foreign.iter().any(|f| includes(&f.col, col))
        || !schema.collection
            && (!schema.required.contains(col)
                || !matches!(
                    schema.fields.get(col).map(String::as_str),
                    Some("text" | "varchar" | "uuid")
                ))
    {
        fail!("expected a required, non-key text tenant column")
    }
    Ok(())
}
pub(crate) fn tenant_value(v: Option<&V>) -> Result<&str> {
    let v = v.and_then(V::as_str).ok_or(Error::Denied)?;
    if v.is_empty()
        || v.len() > 100
        || !v
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(Error::Denied);
    }
    Ok(v)
}

impl Catalog {
    pub fn validate(&self, s: &State) -> Result<()> {
        if self.revision == 0
            || serde_json::to_writer(crate::commit::JsonBudget(1 << 20), self).is_err()
        {
            fail!("invalid policy revision or policy catalog exceeds 1 MiB")
        }
        for (table, col) in &self.tables {
            tenant_column(&s.get(table)?.schema, col)?;
        }
        for (who, a) in &self.accounts {
            let user = s
                .users
                .get(who)
                .filter(|u| !u.role && !u.admin)
                .ok_or(Error::Denied)?;
            if let Some(key) = &a.service {
                s.get(&key.table)?;
                if a.auditor
                    || a.monitor
                    || user.ai
                    || a.expires.is_none()
                    || !(1..=15).contains(&key.verbs)
                {
                    return Err(Error::Denied);
                }
            }
            if (a.auditor || a.monitor) && (a.tenant.is_some() || user.ai) {
                return Err(Error::Denied);
            }
            if let Some(t) = &a.tenant {
                tenant_value(Some(&json!(t)))?;
            }
            for (table, grant) in &a.timed {
                s.get(table)?;
                if !(1..=15).contains(&grant.verbs) {
                    fail!("invalid timed grant")
                }
            }
            for (table, c) in &a.columns {
                let schema = &s.get(table)?.schema;
                if !schema.pk.split(',').all(|part| c.read.contains(part))
                    || !c.write.is_subset(&c.read)
                    || c.read.iter().any(|k| {
                        name(k).as_ref().ok() != Some(k)
                            || !schema.collection && !schema.fields.contains_key(k)
                    })
                {
                    fail!("include the primary key in read and keep write within readable columns")
                }
            }
        }
        Ok(())
    }
}

impl State {
    fn restrictions(&self, who: &str) -> Option<&Restrictions> {
        self.policy.as_ref()?.accounts.get(who)
    }
    pub fn revision(&self) -> u64 {
        self.policy.as_ref().map_or(0, |p| p.revision)
    }
    pub fn tenant(&self, who: &str) -> Option<&str> {
        self.restrictions(who)?.tenant.as_deref()
    }
    pub fn tenant_column(&self, t: &str) -> Option<&str> {
        self.policy.as_ref()?.tables.get(t).map(String::as_str)
    }
    pub fn expired(&self, who: &str) -> bool {
        self.restrictions(who)
            .and_then(|r| r.expires)
            .is_some_and(|e| now() >= e)
    }
    pub fn grant_deadline(&self, who: &str) -> u64 {
        let Some(r) = self.restrictions(who).filter(|r| !r.timed.is_empty()) else {
            return u64::MAX;
        };
        let at = now();
        r.timed
            .values()
            .map(|g| g.expires)
            .filter(|&v| v > at)
            .min()
            .unwrap_or(u64::MAX)
    }
    pub fn restriction_info(&self, who: &str) -> V {
        json!(self.restrictions(who))
    }
    pub fn is_service(&self, who: &str) -> bool {
        self.restrictions(who).is_some_and(|r| r.service.is_some())
    }
    pub fn monitor(&self, who: &str) -> bool {
        self.restrictions(who).is_some_and(|a| a.monitor)
    }
    pub fn auditor(&self, who: &str) -> bool {
        self.restrictions(who).is_some_and(|a| a.auditor)
    }
    pub fn access(&self, who: &str, t: &str, mask: u8) -> Result<Access<'_>> {
        let user = self.users.get(who).ok_or(Error::Denied)?;
        let extra = self
            .restrictions(who)
            .and_then(|a| a.timed.get(t))
            .filter(|grant| grant.expires > now())
            .map_or(0, |grant| grant.verbs);
        if !user.can_with(t, mask, extra) {
            return Err(Error::Denied);
        }
        if user.admin || self.policy.is_none() {
            return Ok(Access::default());
        }
        let a = self.restrictions(who);
        if mask & DELETE != 0 && a.is_some_and(|r| r.columns.contains_key(t)) {
            return Err(Error::Denied);
        }
        if let Some(key) = a.and_then(|r| r.service.as_ref())
            && (key.table != t || key.verbs & mask != mask)
        {
            return Err(Error::Denied);
        }
        if a.and_then(|r| r.expires).is_some_and(|e| now() >= e) {
            return Err(Error::Denied);
        }
        let scope = match (self.tenant_column(t), a.and_then(|r| r.tenant.as_deref())) {
            (None, None) => None,
            (Some(col), Some(tenant)) => Some((col, tenant)),
            _ => return Err(Error::Denied),
        };
        Ok(Access {
            scope,
            columns: a.and_then(|a| a.columns.get(t)),
        })
    }
}

impl Txn {
    pub fn access(&self, t: &str, mask: u8) -> Result<Access<'_>> {
        self.base.access(&self.actor, t, mask)
    }

    // Existing records must all have valid labels. Check both directions so
    // related tables may be enrolled in either order. Publication requires
    // the same store sequence as this scan.
    fn validate_labels(&self, table: &str, catalog: &Catalog) -> Result<()> {
        for (name, col) in &catalog.tables {
            let tab = self.s.get(name)?;
            let edges: Vec<_> = tab
                .schema
                .foreign
                .iter()
                .filter(|f| {
                    (name == table || f.parent == table) && catalog.tables.contains_key(&f.parent)
                })
                .collect();
            if name != table && edges.is_empty() {
                continue;
            }
            for row in tab.rows.values() {
                self.check_cancel()?;
                let row = row?;
                let label = tenant_value(row.get(col))?;
                for fk in &edges {
                    if let Some(id) = tuple(&fk.col, |c| row.get(c)) {
                        let parent = self
                            .s
                            .get(&fk.parent)?
                            .rows
                            .get(
                                &self
                                    .s
                                    .get(&fk.parent)?
                                    .lookup(&fk.target, &id)?
                                    .next()
                                    .transpose()?
                                    .ok_or(Error::Denied)?,
                            )?
                            .ok_or(Error::Denied)?;
                        if tenant_value(parent.get(&catalog.tables[&fk.parent]))? != label {
                            return Err(Error::Denied);
                        }
                    }
                }
            }
        }
        Ok(())
    }
    // A key is the sole credential of a dedicated service identity. Its
    // immutable scope is an upper bound even after new grants or membership.
    fn manage_key(&mut self, q: &V, mut next: Catalog) -> Result<V> {
        let action = text(q, "op")?;
        let who = name(text(q, "user")?)?;
        let issue = action == "issue_service_key";
        let revoke = action == "revoke_service_key";
        let allowed: &[&str] = if issue {
            &["expires", "tenant", "table", "level"]
        } else if revoke {
            &[]
        } else {
            &["expires"]
        };
        if q.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(k.as_str(), "user" | "op" | "revision") && !allowed.contains(&k.as_str())
            })
        }) {
            fail!("unexpected key option")
        }
        let expires = if revoke {
            None
        } else {
            Some(
                q["expires"]
                    .as_u64()
                    .filter(|v| *v > now())
                    .ok_or_else(|| invalid("future Unix expiry required"))?,
            )
        };
        let mut reply = json!({"user":who,"revision":next.revision});
        let mut account = if issue {
            if self.s.users.contains_key(&who) {
                fail!("principal exists")
            }
            let t = self.target(q)?;
            self.s.get(&t)?;
            let verbs = mask(text(q, "level")?)?;
            if verbs == 0 || verbs > 15 {
                fail!("invalid service permission")
            }
            let tenant = if next.tables.contains_key(&t) {
                Some(tenant_value(q.get("tenant"))?.to_owned())
            } else if q.get("tenant").is_some() {
                return Err(Error::Denied);
            } else {
                None
            };
            next.accounts.insert(
                who.clone(),
                Restrictions {
                    tenant,
                    service: Some(Service {
                        table: t.clone(),
                        verbs,
                    }),
                    ..Default::default()
                },
            );
            let mut u = User::default();
            u.rights.insert(t, verbs);
            u
        } else {
            self.s
                .users
                .get(&who)
                .filter(|_| self.s.is_service(&who))
                .cloned()
                .ok_or(Error::Denied)?
        };
        let r = next.accounts.get_mut(&who).ok_or(Error::Denied)?;
        let service = r.service.as_ref().ok_or(Error::Denied)?;
        account.generation = account
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("session generation exhausted"))?;
        account.active = !revoke;
        if revoke {
            account.hash.clear();
        } else {
            let key = format!("psk_{}", token());
            account.hash = User::new(&key, false, false)?.hash;
            r.expires = expires;
            reply["api_key"] = V::String(key);
            reply["expires"] = json!(expires);
        }
        let audit = json!({"action":action,"account":who,"scope":service.table,"mask":service.verbs,
            "target_tenant":r.tenant,"expires":expires,"revision":next.revision});
        self.put(Change::Account(who, account))?;
        self.put(Change::Policy(Arc::new(next)))?;
        self.put(Change::Audit(audit))?;
        Ok(reply)
    }
    pub fn revoke_timed(&mut self, who: &str, t: &str, bits: u8) -> Result<()> {
        if self
            .s
            .restrictions(who)
            .and_then(|a| a.timed.get(t))
            .is_none_or(|g| g.verbs & bits == 0)
        {
            return Ok(());
        }
        let mut next = self.s.policy.as_deref().cloned().ok_or(Error::Denied)?;
        next.revision = next.revision.checked_add(1).ok_or(Error::Denied)?;
        let a = next.accounts.get_mut(who).ok_or(Error::Denied)?;
        let g = a.timed.get_mut(t).ok_or(Error::Denied)?;
        g.verbs &= !bits;
        if g.verbs == 0 {
            a.timed.remove(t);
        }
        self.put(Change::Policy(Arc::new(next)))
    }
    pub fn policy_command(&mut self, q: &V) -> Result<V> {
        if self.agent || !self.user().admin {
            return Err(Error::Denied);
        }
        let action = text(q, "op")?;
        let mut next = self.s.policy.as_deref().cloned().unwrap_or_default();
        if action == "security_policy" {
            return Ok(json!(next));
        }
        if let Some(expected) = q.get("revision")
            && expected.as_u64() != Some(next.revision)
        {
            return Err(Error::Conflict);
        }
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("policy revision exhausted"))?;
        if matches!(
            action,
            "issue_service_key" | "rotate_service_key" | "revoke_service_key"
        ) {
            return self.manage_key(q, next);
        }
        let mut event = json!({"action":action,"revision":next.revision});
        let allowed: &[&str] = match action {
            "grant" => &["user", "scope", "level", "expires"],
            "protect_table" => &["table", "column"],
            "set_tenant" => &["user", "tenant"],
            "set_columns" => &["user", "table", "read", "write"],
            "set_auditor" | "set_monitor" => &["user", "enabled"],
            "set_expiry" => &["user", "expires"],
            _ => return Err(Error::Denied),
        };
        if q.as_object().is_none_or(|o| {
            o.keys()
                .any(|k| !matches!(k.as_str(), "op" | "revision") && !allowed.contains(&k.as_str()))
        }) {
            fail!("unexpected policy option")
        }
        if action == "protect_table" {
            let t = self.target(q)?;
            let col = name(text(q, "column")?)?;
            tenant_column(&self.s.get(&t)?.schema, &col)?;
            if next.tables.insert(t.clone(), col.clone()).is_some() {
                fail!("tenant column already bound")
            }
            if self
                .s
                .hooks
                .values()
                .any(|h| h["table"] == t && h["removed"] != true)
            {
                fail!("retire existing webhook routes before protecting a table")
            }
            self.validate_labels(&t, &next)?;
            event["table"] = json!(t);
            event["column"] = json!(col);
        } else {
            let who = name(text(q, "user")?)?;
            if self.s.is_service(&who) && !matches!(action, "set_columns" | "grant") {
                return Err(Error::Denied);
            }
            let a = next.accounts.entry(who.clone()).or_default();
            event["account"] = json!(who);
            match action {
                "grant" => {
                    let t = table("", text(q, "scope")?)?;
                    self.s.get(&t)?;
                    let verbs = mask(text(q, "level")?)?;
                    let expires = q["expires"]
                        .as_u64()
                        .filter(|v| *v > now())
                        .ok_or_else(|| invalid("future Unix expiry required"))?;
                    if a.timed.get(&t).is_some_and(|g| g.expires > now()) {
                        fail!("revoke the existing timed grant first")
                    }
                    a.timed.insert(t.clone(), Timed { verbs, expires });
                    event["mask"] = json!(verbs);
                    event["scope"] = json!(t);
                    event["expires"] = json!(expires);
                }
                "set_tenant" => {
                    let label = tenant_value(q.get("tenant"))?;
                    a.tenant = Some(label.into());
                    event["target_tenant"] = json!(label);
                }
                "set_monitor" => {
                    a.monitor = q["enabled"]
                        .as_bool()
                        .ok_or_else(|| invalid("expected enabled boolean"))?;
                    event["enabled"] = json!(a.monitor);
                }
                "set_auditor" => {
                    a.auditor = q["enabled"]
                        .as_bool()
                        .ok_or_else(|| invalid("expected enabled boolean"))?;
                    event["enabled"] = json!(a.auditor);
                }
                "set_expiry" => {
                    a.expires = serde_json::from_value(
                        q.get("expires")
                            .ok_or_else(|| invalid("expires required"))?
                            .clone(),
                    )?;
                    event["expires"] = json!(a.expires);
                }
                "set_columns" => {
                    let t = self.target(q)?;
                    let cols = Columns {
                        read: serde_json::from_value(q["read"].clone())?,
                        write: serde_json::from_value(q["write"].clone())?,
                    };
                    event["table"] = json!(t);
                    a.columns.insert(t, cols);
                }
                _ => return Err(Error::Denied),
            }
            // Reassignment must never turn an old token into a new tenant's
            // login. Expiration changes also retire existing credentials.
            if matches!(action, "set_tenant" | "set_expiry" | "set_monitor") {
                let mut user = self.s.users.get(&who).cloned().ok_or(Error::Denied)?;
                user.generation = user
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| invalid("session generation exhausted"))?;
                self.put(Change::Account(who, user))?;
            }
        }
        let revision = next.revision;
        self.put(Change::Policy(Arc::new(next)))?;
        self.put(Change::Audit(event))?;
        Ok(json!({"revision":revision}))
    }
}

impl Txn {
    // Simulate the change on an unpublished catalog. Apply recomputes the
    // proposal, including role and database denials, under snapshot validation.
    pub fn table_access(&mut self, q: &V) -> Result<V> {
        if self.agent || !self.user().admin {
            return Err(Error::Denied);
        }
        let who = name(text(q, "user")?)?;
        let t = self.target(q)?;
        self.s.get(&t)?;
        let assigned = self
            .s
            .users
            .get(&who)
            .filter(|u| !u.admin && !u.role)
            .ok_or(Error::Denied)?;
        let mut updated = assigned.clone();
        let wanted = match text(q, "level")? {
            "R" => READ,
            "RW" => 15,
            "none" => 0,
            _ => fail!("expected R, RW or none"),
        };
        let blocked = 15 ^ wanted;
        updated.rights.insert(t.clone(), wanted);
        updated.deny.insert(t.clone(), blocked);
        let change = Change::Account(who.clone(), updated);
        let mut simulated = (*self.s).clone();
        simulated.change(&change)?;
        let levels = |s: &State| {
            [READ, INSERT, UPDATE, DELETE]
                .into_iter()
                .filter(|v| s.access(&who, &t, *v).is_ok())
                .fold(0, |m, v| m | v)
        };
        let after = levels(&simulated);
        let current = levels(&self.s);
        let db = format!("{}.*", t.split('.').next().unwrap_or_default());
        let masks = |m: &Map<String, u8>| {
            [
                m.get(&db).copied().unwrap_or(0),
                m.get(&t).copied().unwrap_or(0),
            ]
        };
        let mut plan = json!({"user":who,"table":t,"before":current,"after":after,"grant":wanted,"deny":blocked,
            "applicable":after==wanted,"roles":assigned.roles,"direct":masks(&assigned.rights),"direct_deny":masks(&assigned.deny),
            "inherited":masks(&assigned.inherited),"role_deny":masks(&assigned.blocked),"restrictions":self.s.restriction_info(&who),
            "revision":self.s.revision(),"generation":assigned.generation});
        let fingerprint = crate::storage::digest(&serde_json::to_vec(&plan)?);
        if q["op"] == "apply_access" {
            if q["fingerprint"] != fingerprint {
                return Err(Error::Conflict);
            }
            if after != wanted {
                return Err(Error::Denied);
            }
            self.put(change)?;
            self.put(Change::Audit(json!({"action":"apply_access","account":who,"scope":t,"previous":current,"mask":wanted,"denied":blocked})))?;
        }
        plan["fingerprint"] = json!(fingerprint);
        Ok(plan)
    }
}

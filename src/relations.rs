use crate::{Error, Result, engine::Txn, fail, model::*, storage::digest};
use serde_json::{Value as V, json};
use std::collections::{BTreeMap as Map, BTreeSet as Set, VecDeque};

impl Txn {
    // The operator can reopen their own review without gaining the admin plan list.
    pub(crate) fn cascade_plans(&self) -> Result<V> {
        let admin = self.user().admin;
        let mut plans = Vec::new();
        for (code, p) in &self.s.plans {
            if !admin
                && (p["requester"] != self.actor
                    || !self
                        .access(text(p, "table")?, READ | DELETE)
                        .is_ok_and(|access| access.full().is_ok()))
            {
                continue;
            }
            plans.push(
                json!({"plan":code,"table":p["table"],"id":p["id"],"requester":p["requester"],
                "approved":p["approved"],"used":p["used"],"expires":p["expires"],
                "deleted":p["deleted"],"updated":p["updated"]}),
            );
        }
        Ok(json!({"actor":self.actor,"admin":admin,"plans":plans,"now":now()}))
    }

    pub fn cascade(&mut self, q: &V) -> Result<V> {
        let op = text(q, "op")?;
        if op == "approve" {
            if !self.user().admin || self.agent {
                return Err(Error::Denied);
            }
            let id = text(q, "plan")?;
            let mut p = self.s.plans.get(id).cloned().ok_or(Error::Denied)?;
            if p["requester"] == self.actor
                || p["expires"].as_u64().unwrap_or_default() < now()
                || !p["approved"].is_null()
                || p["used"] == true
            {
                return Err(Error::Denied);
            }
            if let Some(expected) = q.get("expected_fingerprint") {
                let review = self.cascade(&json!({"op":"cascade_preview","plan":id}))?;
                if expected != &review["fingerprint"] {
                    fail!("stale approval")
                }
            }
            p["approved"] = json!(self.actor);
            self.put(Change::Plan(id.into(), p))?;
            self.audit(op)?;
            return Ok(json!(true));
        }
        let details = op == "cascade_preview";
        let mut review = None;
        let mut approved = None;
        let (t, id) = if details && q.get("plan").is_some() {
            let code = text(q, "plan")?;
            let plan = self.s.plans.get(code).ok_or(Error::Denied)?;
            if !self.user().admin && plan["requester"] != self.actor {
                return Err(Error::Denied);
            }
            if plan["used"] == true || plan["expires"].as_u64().unwrap_or_default() < now() {
                fail!("plan already used or expired")
            }
            let mut view = plan.clone();
            view["plan"] = json!(code);
            review = Some(view);
            (text(plan, "table")?.to_owned(), plan["id"].clone())
        } else if op == "execute" {
            let code = text(q, "plan")?;
            let p = self.s.plans.get(code).ok_or(Error::Denied)?;
            if p["requester"] != self.actor
                || p["used"] == true
                || p["approved"].is_null()
                || p["approved"] == self.actor
                || p["expires"].as_u64().unwrap_or_default() < now()
            {
                return Err(Error::Denied);
            }
            approved = Some((code, p.clone()));
            (text(p, "table")?.to_owned(), p["id"].clone())
        } else {
            (self.target(q)?, q["id"].clone())
        };
        let tree = op == "tree";
        if self.agent && op == "delete" {
            return Err(Error::Denied);
        }
        let need = if tree { READ } else { DELETE | READ };
        self.access(&t, need)?.full()?;
        let limit = q["budget"]
            .as_u64()
            .unwrap_or(if tree { 100 } else { 50000 })
            .min(if tree { 1000 } else { 100000 }) as usize;
        let root = (t.clone(), key(&id)?);
        if op == "delete" {
            self.impact_target(&t, &root.1)?;
        }
        let mut queue = VecDeque::from([root]);
        let mut seen = Set::new();
        let mut pending = Vec::new();
        let mut counts: Map<String, usize> = Map::new();
        let mut sample = vec![];
        let mut footprint = Vec::new();
        while let Some((table, k)) = queue.pop_front() {
            self.check_cancel()?;
            if !seen.insert((table.clone(), k.clone())) {
                continue;
            }
            if seen.len() > limit {
                fail!("cascade budget exceeded")
            }
            let access = self.access(&table, need)?;
            access.full()?;
            let tab = self.s.get(&table)?;
            let row = tab.rows.get(&k)?.filter(|r| access.visible(r)).ok_or(
                if access.scope.is_some() {
                    Error::Denied
                } else {
                    invalid("missing root")
                },
            )?;
            let pk = tuple(&tab.schema.pk, |c| row.get(c))
                .ok_or_else(|| invalid("missing primary key"))?;
            *counts.entry(table.clone()).or_default() += 1;
            if tree || sample.len() < 10 {
                sample.push(json!({"table":table,"id":pk}));
            }
            footprint.push(table.to_string());
            footprint.push(k.clone());
            footprint.push(digest(&serde_json::to_vec(&row)?));
            for (ct, ch) in &self.s.tables {
                for f in ch.schema.foreign.iter().filter(|f| f.parent == table) {
                    let Some(target) = tuple(&f.target, |c| row.get(c)) else {
                        continue;
                    };
                    for ck in ch.lookup(&f.col, &target)? {
                        self.check_cancel()?;
                        let ck = ck?;
                        if f.action == "cascade" {
                            queue.push_back((ct.clone(), ck));
                        } else if !tree {
                            pending.push(((ct.clone(), ck), f));
                        }
                        if queue.len() + pending.len() > 500000 {
                            fail!("edge budget exceeded")
                        }
                    }
                }
            }
        }
        if tree {
            return Ok(json!({"counts":counts,"rows":sample}));
        }
        let mut updates: Map<(String, String), Row> = Map::new();
        for (r, f) in pending {
            self.check_cancel()?;
            if !seen.contains(&r) {
                let access = self.access(&r.0, UPDATE | READ)?;
                access.full()?;
                if !access.visible(
                    self.s
                        .get(&r.0)?
                        .rows
                        .get(&r.1)?
                        .ok_or(Error::Denied)?
                        .as_ref(),
                ) {
                    return Err(Error::Denied);
                }
                if f.action == "restrict" {
                    fail!("restricted by surviving reference")
                }
                updates
                    .entry(r)
                    .or_default()
                    .extend(f.col.split(',').map(|c| (c.to_owned(), V::Null)));
            }
        }
        for ((tab, k), p) in &updates {
            let table = self.s.get(tab)?;
            let row = table.rows.get(k)?.ok_or(Error::Conflict)?;
            table
                .schema
                .rules
                .check(&self.dir, |c| p.get(c).or_else(|| row.get(c)))?;
            // SET NULL must not orphan descendants through an alternate key.
            if self.s.extended()
                && self.s.tables.values().any(|child| {
                    child.schema.foreign.iter().any(|fk| {
                        fk.parent == *tab && fk.target.split(',').any(|c| p.contains_key(c))
                    })
                })
            {
                fail!("referenced key updates unsupported")
            }
            footprint.push(digest(&serde_json::to_vec(&(
                tab,
                k,
                p,
                self.s
                    .get(tab)?
                    .rows
                    .get(k)?
                    .ok_or_else(|| invalid("missing child"))?,
            ))?));
        }
        let schemas: Map<_, _> = self.s.tables.iter().map(|(k, v)| (k, &v.schema)).collect();
        // A reviewer reads with their own rights but verifies the original
        // requester's fingerprint. Never put row images in a stored plan.
        let requester = match &review {
            Some(p) => text(p, "requester")?,
            None => &self.actor,
        };
        let fp = digest(&serde_json::to_vec(&(
            self.base.revision(),
            requester,
            &footprint,
            schemas,
            self.base.users.get(requester).ok_or(Error::Denied)?,
        ))?);
        if details {
            if review.as_ref().is_some_and(|p| p["fingerprint"] != fp) {
                fail!("stale approval: affected data or permissions changed")
            }
            if seen.len() + updates.len() > 500 {
                fail!("more than 500 affected rows: Studio requires a complete preview")
            }
            let mut rows = Vec::new();
            let mut bytes = crate::commit::JsonBudget(2 << 20);
            for (table, key) in seen.iter().chain(updates.keys()) {
                self.check_cancel()?;
                let row = self.s.get(table)?.rows.get(key)?.ok_or(Error::Conflict)?;
                let patch = updates.get(&(table.clone(), key.clone()));
                let item = json!({"table":table,"row":self.project(&row,&V::Null)?,"patch":patch});
                serde_json::to_writer(&mut bytes, &item)
                    .map_err(|_| invalid("complete cascade preview exceeds 2 MiB"))?;
                rows.push(item);
            }
            let pending = review.or_else(|| {
                self.s
                    .plans
                    .iter()
                    .find(|(_, p)| {
                        p["requester"] == self.actor
                            && p["fingerprint"] == fp
                            && p["used"] != true
                            && p["expires"].as_u64().unwrap_or_default() >= now()
                    })
                    .map(|(code, p)| {
                        let mut view = p.clone();
                        view["plan"] = json!(code);
                        view
                    })
            });
            return Ok(
                json!({"table":t,"id":id,"deleted":seen.len(),"updated":updates.len(),
                "rows":rows,"fingerprint":fp,"plan":pending,"actor":self.actor,
                "admin":self.user().admin,"now":now()}),
            );
        }
        let mut result = json!({"table":t,"id":id,"counts":counts,"deleted":seen.len(),"updated":updates.len(),"sample":sample,"fingerprint":fp});
        if op == "submit" {
            if q.get("expected_fingerprint")
                .is_some_and(|expected| expected != &result["fingerprint"])
            {
                fail!("preview changed: review the current data before submitting")
            }
            if self.s.at_plan_limit() {
                self.put(Change::PrunePlans(now()))?;
            }
            let code = token();
            result["expires"] = json!(now() + 300);
            result["requester"] = json!(self.actor);
            self.put(Change::Plan(code.clone(), result.clone()))?;
            result["plan"] = json!(code);
            self.audit(op)?;
        } else if op == "execute" || op == "delete" {
            if let Some((code, mut p)) = approved {
                if p["fingerprint"] != fp {
                    fail!("stale approval")
                }
                p["used"] = json!(true);
                self.put(Change::Plan(code.into(), p))?;
            }
            for ((t, k), patch) in updates {
                self.put(Change::Write(t, k, Some(patch)))?;
            }
            for (t, k) in seen {
                self.put(Change::Write(t, k, None))?;
            }
            self.audit(op)?;
        }
        Ok(result)
    }
}

//! Opt-in retention of completed work. Changes record the cutoff time so
//! replay makes exactly the same choices, even after an extended shutdown.
use crate::{
    Error, Result, fail,
    model::{State, invalid},
    snapshots::Count,
};
use imbl::{OrdMap, Vector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Limits {
    max_audit: u64,
    max_receipts: u64,
    max_delivered: u64,
    max_dead_letters: u64,
    max_plans: u64,
    max_terminal_bytes: u64,
}
impl Limits {
    pub fn parse(q: &Value) -> Result<Self> {
        if q["accept_expiry"] != true || q["expire_dead_letters"] != true {
            fail!("confirm accept_expiry and expire_dead_letters")
        }
        let limits: Self = serde_json::from_value(q.clone())?;
        limits.validate()?;
        Ok(limits)
    }
    fn validate(&self) -> Result<()> {
        for n in [
            self.max_audit,
            self.max_receipts,
            self.max_delivered,
            self.max_dead_letters,
            self.max_plans,
        ] {
            if !(1..=1_000_000).contains(&n) {
                fail!("history count must be 1..1000000")
            }
        }
        if !(1024..=128 << 20).contains(&self.max_terminal_bytes) {
            fail!("terminal bytes must be 1024..134217728")
        }
        Ok(())
    }
}

/// Compact JSON array size, including separators and brackets. The charge
/// is rebuilt once per checkpoint load, then maintained at both ends.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuditLimits {
    revision: u64,
    max_entries: u64,
    max_bytes: u64,
}
impl Default for AuditLimits {
    fn default() -> Self {
        Self {
            revision: 1,
            max_entries: 100_000,
            max_bytes: 32 << 20,
        }
    }
}
impl AuditLimits {
    fn validate(self) -> Result<()> {
        if self.revision == 0
            || !(1..=1_000_000).contains(&self.max_entries)
            || !(4096..=128 << 20).contains(&self.max_bytes)
        {
            fail!("audit limits require 1..1000000 entries and 4096..134217728 bytes")
        }
        Ok(())
    }
    pub fn parse(q: &Value, state: &State) -> Result<Self> {
        if q["accept_expiry"] != true {
            fail!("confirm accept_expiry before trimming audit records")
        }
        let revision = state.audit_limits.map_or(0, |a| a.revision);
        if q["revision"].as_u64() != Some(revision) {
            return Err(Error::Conflict);
        }
        let limits = Self {
            revision: revision.checked_add(1).ok_or(Error::Unknown)?,
            max_entries: q["max_entries"].as_u64().unwrap_or_default(),
            max_bytes: q["max_bytes"].as_u64().unwrap_or_default(),
        };
        limits.validate()?;
        Ok(limits)
    }
}
fn charge(entry: &Value) -> Result<u64> {
    let mut size = Count(1);
    serde_json::to_writer(&mut size, entry)?;
    Ok(size.0)
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Completed {
    ids: Vector<(String, u64)>,
    bytes: u64,
    removed: u64,
}
impl Completed {
    fn push(&mut self, id: &str, item: &Value) -> Result<()> {
        let mut size = Count::default();
        serde_json::to_writer(&mut size, item)?;
        self.bytes += size.0;
        self.ids.push_back((id.to_owned(), size.0));
        Ok(())
    }
    fn trim(
        &mut self,
        queue: &mut OrdMap<String, Arc<Value>>,
        usage: &mut crate::webhooks::limits::Usage,
        count: u64,
        bytes: u64,
        status: &str,
    ) -> Result<()> {
        while self.ids.len() as u64 > count || self.bytes > bytes {
            let (id, n) = self
                .ids
                .pop_front()
                .ok_or_else(|| invalid("missing delivery history"))?;
            if !queue.get(&id).is_some_and(|v| v["status"] == status) {
                fail!("invalid terminal delivery")
            }
            queue.remove(&id);
            usage.expire(&id, n, status)?;
            self.bytes = self
                .bytes
                .checked_sub(n)
                .ok_or_else(|| invalid("invalid delivery size"))?;
            self.removed += 1;
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct History {
    limits: Limits,
    receipts: Vector<(u64, String)>,
    floor: u64,
    delivered: Completed,
    dead: Completed,
    receipts_removed: u64,
    audit_removed: u64,
    plans_removed: u64,
}
impl State {
    fn audit_bytes(&self) -> u64 {
        self.audit_charge.max(1) + 1
    }
    fn audit_count_limit(&self) -> u64 {
        self.history
            .as_ref()
            .map_or(u64::MAX, |h| h.limits.max_audit)
            .min(self.audit_limits.map_or(u64::MAX, |a| a.max_entries))
    }
    pub fn rebuild_audit(&mut self) -> Result<()> {
        self.audit_charge = 0;
        for entry in &self.audit {
            self.audit_charge += charge(entry)?;
        }
        if let Some(limits) = self.audit_limits {
            limits.validate()?;
            if self.audit_bytes() > limits.max_bytes
                || self.audit.len() as u64 > self.audit_count_limit()
            {
                fail!("audit catalog exceeds configured limits")
            }
        }
        Ok(())
    }
    pub fn configure_audit(&mut self, limits: AuditLimits) -> Result<()> {
        limits.validate()?;
        if self.audit_limits.map_or(0, |a| a.revision).checked_add(1) != Some(limits.revision) {
            fail!("invalid audit revision")
        }
        self.audit_limits = Some(limits);
        self.trim_audit()
    }
    pub fn push_audit(&mut self, entry: &Value) -> Result<()> {
        let n = charge(entry)?;
        if self.audit_limits.is_some_and(|a| n + 1 > a.max_bytes) {
            fail!("audit entry exceeds configured limit")
        }
        self.audit_charge += n;
        self.audit.push_back(Arc::new(entry.clone()));
        self.trim_audit()
    }
    fn trim_audit(&mut self) -> Result<()> {
        let count = self.audit_count_limit();
        let bytes = self.audit_limits.map_or(u64::MAX, |a| a.max_bytes);
        while self.audit.len() as u64 > count || self.audit_bytes() > bytes {
            let item = self
                .audit
                .pop_front()
                .ok_or_else(|| invalid("missing audit entry"))?;
            self.audit_charge = self
                .audit_charge
                .checked_sub(charge(&item)?)
                .ok_or_else(|| invalid("invalid audit charge"))?;
            if self.audit_limits.is_some() {
                self.audit_evicted = self.audit_evicted.saturating_add(1);
            }
            if let Some(h) = &mut self.history {
                let h = Arc::make_mut(h);
                h.audit_removed = h.audit_removed.saturating_add(1);
            }
        }
        Ok(())
    }
    pub fn audit_stats(&self) -> Value {
        let count = self.audit_count_limit();
        json!({"limits":self.audit_limits,"entries":self.audit.len(),"bytes":self.audit_bytes(),
            "effective_max_entries":(count != u64::MAX).then_some(count),
            "evicted":self.audit_evicted,"oldest_seq":self.audit.front().map(|v| &v["seq"]),
            "newest_seq":self.audit.back().map(|v| &v["seq"])})
    }
    // Pre-policy entries have no recorded commit order. Adopt them at the
    // activation sequence, with deterministic key order for ties.
    pub fn configure_history(&mut self, limits: Limits, cutoff: u64) -> Result<()> {
        limits.validate()?;
        if let Some(h) = &mut self.history {
            Arc::make_mut(h).limits = limits;
        } else {
            let mut h = History {
                limits,
                floor: self.seq + 1,
                receipts: self
                    .receipts
                    .keys()
                    .map(|k| (self.seq + 1, k.clone()))
                    .collect(),
                delivered: Completed::default(),
                dead: Completed::default(),
                receipts_removed: 0,
                audit_removed: 0,
                plans_removed: 0,
            };
            for (id, d) in &self.queue {
                match d["status"].as_str() {
                    Some("delivered") => h.delivered.push(id, d)?,
                    Some("dead_letter") => h.dead.push(id, d)?,
                    _ => {}
                }
            }
            self.history = Some(Arc::new(h));
        }
        self.prune_plans(cutoff)?;
        self.trim_history()
    }
    pub fn prune_plans(&mut self, cutoff: u64) -> Result<()> {
        if let Some(h) = &mut self.history {
            let before = self.plans.len();
            for (id, plan) in &self.plans.clone() {
                if plan["used"] == true || plan["expires"].as_u64().is_some_and(|v| v < cutoff) {
                    self.plans.remove(id);
                }
            }
            let h = Arc::make_mut(h);
            h.plans_removed += (before - self.plans.len()) as u64;
            if self.plans.len() as u64 > h.limits.max_plans {
                fail!("too many active approvals")
            }
        }
        Ok(())
    }
    pub fn at_plan_limit(&self) -> bool {
        self.history
            .as_ref()
            .is_some_and(|h| self.plans.len() as u64 >= h.limits.max_plans)
    }
    pub fn record_receipt(&mut self, id: &str) -> Result<()> {
        if let Some(h) = &mut self.history {
            Arc::make_mut(h)
                .receipts
                .push_back((self.seq + 1, id.into()));
            self.trim_history()?;
        }
        Ok(())
    }
    pub fn untrack_dead_letter(&mut self, id: &str) -> Result<()> {
        if let Some(h) = &mut self.history {
            let dead = &mut Arc::make_mut(h).dead;
            let pos = dead
                .ids
                .iter()
                .position(|(k, _)| k == id)
                .ok_or_else(|| invalid("missing dead letter"))?;
            let (_, n) = dead.ids.remove(pos);
            dead.bytes = dead
                .bytes
                .checked_sub(n)
                .ok_or_else(|| invalid("invalid delivery size"))?;
        }
        Ok(())
    }
    pub fn record_delivery(&mut self, id: &str, item: &Value) -> Result<()> {
        if let Some(h) = &mut self.history {
            let h = Arc::make_mut(h);
            match item["status"].as_str() {
                Some("delivered") => h.delivered.push(id, item)?,
                Some("dead_letter") => h.dead.push(id, item)?,
                _ => return Ok(()),
            }
            self.trim_history()?;
        }
        Ok(())
    }
    pub fn trim_history(&mut self) -> Result<()> {
        self.trim_audit()?;
        let Some(h) = &mut self.history else {
            return Ok(());
        };
        let h = Arc::make_mut(h);

        while h.receipts.len() as u64 > h.limits.max_receipts {
            let (seq, id) = h
                .receipts
                .pop_front()
                .ok_or_else(|| invalid("missing receipt history"))?;
            self.receipts.remove(&id);
            h.floor = h.floor.max(seq);
            h.receipts_removed += 1;
        }
        h.delivered.trim(
            &mut self.queue,
            &mut self.outbox,
            h.limits.max_delivered,
            h.limits.max_terminal_bytes,
            "delivered",
        )?;
        h.dead.trim(
            &mut self.queue,
            &mut self.outbox,
            h.limits.max_dead_letters,
            h.limits.max_terminal_bytes,
            "dead_letter",
        )?;
        Ok(())
    }
    // Called only on a receipt miss. A valid original request was issued
    // strictly before its commit, so advancing floor to an evicted commit
    // rejects every exact retry of that request without retaining its ID.
    pub fn check_window(&self, q: &Value) -> Result<()> {
        let issued = q
            .get("operation_seq")
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n <= self.seq)
                    .ok_or_else(|| invalid("invalid operation_seq"))
            })
            .transpose()?;
        if let Some(h) = &self.history
            && issued.is_none_or(|seq| seq < h.floor)
        {
            return Err(Error::ReceiptExpired);
        }
        Ok(())
    }
    pub fn window(&self) -> Value {
        json!({"seq":self.seq,"earliest":self.history.as_ref().map(|h|h.floor)})
    }
    pub fn history_stats(&self) -> Value {
        let mut stats = json!({"window":self.window(),"max_events":self.streams.limit,
            "events":self.events.len(),"audit":self.audit.len(),"audit_storage":self.audit_stats(),"receipts":self.receipts.len(),
            "plans":self.plans.len(),"deliveries":self.queue.len(),"limits":null});
        if let Some(h) = &self.history {
            stats["limits"] = json!(h.limits);
            stats["delivered"] = json!(h.delivered.ids.len());
            stats["dead_letters"] = json!(h.dead.ids.len());
            stats["terminal_bytes"] = json!(h.delivered.bytes + h.dead.bytes);
            stats["removed"] = json!({"audit":h.audit_removed,"receipts":h.receipts_removed,
                "plans":h.plans_removed,"delivered":h.delivered.removed,"dead_letters":h.dead.removed});
        }
        stats
    }
}

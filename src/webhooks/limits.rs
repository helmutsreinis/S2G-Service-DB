//! Admission is checked only for new work. Replaying durable changes, claiming
//! existing work and publishing outcomes must still be possible at capacity.
use super::*;
use crate::{model::State, snapshots::Count};
use imbl::OrdMap;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostRule {
    pub rps: u32,
    pub burst: u32,
    pub failures: u32,
    pub cooldown_ms: u64,
}
impl Default for HostRule {
    fn default() -> Self {
        Self {
            rps: 1000,
            burst: 16,
            failures: 5,
            cooldown_ms: 30000,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryPolicy {
    pub revision: u64,
    pub max_pending: usize,
    pub max_records: usize,
    pub max_bytes: u64,
    pub hosts: BTreeMap<String, HostRule>,
}
impl Default for DeliveryPolicy {
    fn default() -> Self {
        Self {
            revision: 0,
            max_pending: 50000,
            max_records: 100000,
            max_bytes: 160 << 20,
            hosts: BTreeMap::new(),
        }
    }
}
impl DeliveryPolicy {
    pub fn validate(&self) -> Result<()> {
        if !(1..=1_000_000).contains(&self.max_records)
            || !(1..=self.max_records).contains(&self.max_pending)
            || !(4096..=192 << 20).contains(&self.max_bytes)
            || self.hosts.len() > 129
        {
            fail!(
                "Check pending and total record limits, byte limit (4096–201326592) and host count"
            )
        }
        for (host, r) in &self.hosts {
            if host.is_empty()
                || host.len() > 253
                || !host.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-')
                })
                || !(1..=100000).contains(&r.rps)
                || !(1..=10000).contains(&r.burst)
                || !(1..=100).contains(&r.failures)
                || !(100..=3600000).contains(&r.cooldown_ms)
            {
                fail!(
                    "Check host name, requests/s (1–100000), burst (1–10000), failures (1–100) and cooldown (100–3600000 ms)"
                )
            }
        }
        Ok(())
    }
}
#[derive(Clone, Default)]
pub(crate) struct Usage {
    pub(crate) dead_letters: usize,
    bytes: u64,
    ages: OrdMap<u64, usize>,
}
fn queued_at(d: &V) -> u64 {
    d["queued_ms"]
        .as_u64()
        .unwrap_or_else(|| d["queued_at"].as_u64().unwrap_or(0).saturating_mul(1000))
}
fn charge(id: &str, d: &V) -> Result<u64> {
    let mut counter = Count(id.len() as u64 + 4);
    if d["status"] == "pending" {
        // Fixed space for status, positions, counters, last response and
        // eight bounded attempts. The immutable part is counted as JSON.
        counter.0 += 3072;
        let stable = d
            .as_object()
            .ok_or(Error::Unknown)?
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "batch"
                        | "status"
                        | "attempts"
                        | "history"
                        | "response"
                        | "due"
                        | "code"
                        | "replays"
                )
            })
            .collect::<BTreeMap<_, _>>();
        serde_json::to_writer(&mut counter, &stable)?;
    } else {
        serde_json::to_writer(&mut counter, d)?;
    }
    Ok(counter.0)
}
impl Usage {
    pub fn replace(&mut self, id: &str, old: Option<&V>, d: &V) -> Result<()> {
        if let Some(old) = old {
            self.bytes = self
                .bytes
                .checked_sub(charge(id, old)?)
                .ok_or(Error::Unknown)?;
            if old["status"] == "dead_letter" {
                self.dead_letters = self.dead_letters.checked_sub(1).ok_or(Error::Unknown)?;
            }
            if old["status"] == "pending" {
                let t = queued_at(old);
                let n = self.ages.get_mut(&t).ok_or(Error::Unknown)?;
                *n -= 1;
                if *n == 0 {
                    self.ages.remove(&t);
                }
            }
        }
        self.bytes += charge(id, d)?;
        if d["status"] == "dead_letter" {
            self.dead_letters += 1;
        }
        if d["status"] == "pending" {
            *self.ages.entry(queued_at(d)).or_default() += 1;
        }
        Ok(())
    }
    pub fn expire(&mut self, id: &str, serialized: u64, status: &str) -> Result<()> {
        if status == "dead_letter" {
            self.dead_letters = self.dead_letters.checked_sub(1).ok_or(Error::Unknown)?;
        }
        self.bytes = self
            .bytes
            .checked_sub(serialized + id.len() as u64 + 4)
            .ok_or(Error::Unknown)?;
        Ok(())
    }
}
impl State {
    pub fn rebuild_outbox(&mut self) -> Result<()> {
        if let Some(policy) = &self.delivery_policy {
            policy.validate()?
        }
        self.outbox = Usage::default();
        self.pending_hooks.clear();
        for (id, d) in &self.queue {
            self.outbox.replace(id, None, d)?;
            if d["status"] == "pending" {
                self.pending_hooks.insert(PendingKey::new(id, d));
            }
        }
        Ok(())
    }
    pub fn admit(&self, id: &str, d: &V) -> Result<()> {
        if d["status"] != "pending" {
            return Ok(());
        }
        let old = self.queue.get(id);
        if old.is_some_and(|v| v["status"] == "pending") {
            return Ok(());
        }
        let defaults = DeliveryPolicy::default();
        let limits = self.delivery_policy.as_deref().unwrap_or(&defaults);
        let before = if let Some(v) = old { charge(id, v)? } else { 0 };
        if self.pending_hooks.len() >= limits.max_pending
            || self.queue.len() + usize::from(old.is_none()) > limits.max_records
            || self.outbox.bytes - before + charge(id, d)? > limits.max_bytes
        {
            return Err(Error::OutboxFull);
        }
        Ok(())
    }
    pub fn outbox_report(&self) -> V {
        let defaults = DeliveryPolicy::default();
        let limits = self.delivery_policy.as_deref().unwrap_or(&defaults);
        let oldest = self
            .outbox
            .ages
            .keys()
            .find(|t| **t != 0)
            .map(|t| clock_ms().saturating_sub(*t));
        json!({"pending":self.pending_hooks.len(),"records":self.queue.len(),"reserved_bytes":self.outbox.bytes,
          "oldest_ms":oldest,"limits":limits,"default_host":HostRule::default()})
    }
}

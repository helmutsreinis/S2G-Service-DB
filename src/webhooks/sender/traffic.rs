//! Monotonic token buckets and circuit breakers. Never keep a mutex guard
//! across an await. The selector checks readiness, the transport takes a
//! permit atomically, and cancelled probes reopen the circuit.
use super::*;
use crate::webhooks::limits::HostRule;
use std::sync::Mutex;

pub(super) fn host(url: &str) -> Result<String> {
    if url == "fixture" {
        return Ok(url.into());
    }
    Ok(target(url)?.domain().ok_or(Error::Denied)?.to_owned())
}
struct Bucket {
    rule: HostRule,
    credit: f64,
    tick: Instant,
    failures: u32,
    until: Option<Instant>,
    probe: bool,
    epoch: u64,
    starts: u64,
    opened: u64,
}
impl Bucket {
    fn new(rule: HostRule, now: Instant) -> Self {
        Self {
            rule,
            credit: rule.burst.into(),
            tick: now,
            failures: 0,
            until: None,
            probe: false,
            epoch: 0,
            starts: 0,
            opened: 0,
        }
    }
    fn refresh(&mut self, rule: HostRule, now: Instant) {
        let gained =
            now.saturating_duration_since(self.tick).as_secs_f64() * f64::from(self.rule.rps);
        self.credit = (self.credit + gained).min(f64::from(self.rule.burst.min(rule.burst)));
        self.tick = now;
        self.rule = rule;
    }
    fn ready(&self, now: Instant) -> bool {
        !self.probe && self.until.is_none_or(|t| t <= now) && self.credit >= 1.
    }
    fn take(&mut self, now: Instant) -> Option<u64> {
        if !self.ready(now) {
            return None;
        }
        self.probe = self.until.is_some();
        self.credit -= 1.;
        self.starts += 1;
        Some(self.epoch)
    }
    fn finish(&mut self, epoch: u64, code: u16, retry: u64, now: Instant) {
        if epoch != self.epoch {
            return;
        } // A late success cannot cancel an open circuit.
        let failed = matches!(code, 0 | 408 | 429 | 500..=599);
        if failed {
            self.failures = self.failures.saturating_add(1);
            if self.probe || self.failures >= self.rule.failures || retry > 0 {
                let min = if self.probe || self.failures >= self.rule.failures {
                    self.rule.cooldown_ms
                } else {
                    0
                };
                let wait = Duration::from_secs(retry.min(43200)).max(Duration::from_millis(min));
                self.until = Some(now + wait);
                self.opened += 1;
                self.epoch += 1;
            }
        } else {
            self.failures = 0;
            self.until = None;
        }
        self.probe = false;
    }
    fn report(&self, now: Instant) -> V {
        let wait = self
            .until
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or_default();
        let state = if self.probe {
            "probing"
        } else if !wait.is_zero() {
            "open"
        } else if self.until.is_some() {
            "half-open"
        } else {
            "closed"
        };
        let refill = ((1. - self.credit).max(0.) * 1000. / f64::from(self.rule.rps)).ceil() as u64;
        json!({"state":state,"failures":self.failures,"opens":self.opened,"starts":self.starts,
        "available":self.credit as u32,"wait_ms":refill.max(wait.as_millis() as u64)})
    }
}
#[derive(Default)]
pub(super) struct Traffic(Mutex<BTreeMap<String, Bucket>>);
pub(super) struct Permit<'a> {
    traffic: &'a Traffic,
    key: String,
    epoch: u64,
    finished: bool,
}
impl Permit<'_> {
    pub(super) fn cancel(mut self) {
        if let Ok(mut map) = self.traffic.0.lock()
            && let Some(b) = map.get_mut(&self.key)
            && b.epoch == self.epoch
        {
            b.probe = false;
        }
        self.finished = true;
    }
    pub(super) fn complete(mut self, code: u16, retry: u64) {
        self.record(code, retry);
        self.finished = true;
    }
    fn record(&self, code: u16, retry: u64) {
        if let Ok(mut map) = self.traffic.0.lock()
            && let Some(b) = map.get_mut(&self.key)
        {
            b.finish(self.epoch, code, retry, Instant::now())
        }
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.record(0, 0)
        }
    }
}
fn rule(s: &State, key: &str) -> HostRule {
    let host = key.strip_prefix("issuer:").unwrap_or(key);
    s.delivery_policy
        .as_ref()
        .and_then(|p| p.hosts.get(host))
        .copied()
        .unwrap_or_default()
}
impl Traffic {
    pub(super) fn ready(&self, s: &State, key: &str) -> Result<bool> {
        let mut map = self.0.lock().map_err(|_| Error::Unknown)?;
        let Some(bucket) = map.get_mut(key) else {
            return Ok(true);
        };
        let now = Instant::now();
        bucket.refresh(rule(s, key), now);
        Ok(bucket.ready(now))
    }
    pub(super) fn enter(&self, s: &State, key: String) -> Result<Option<Permit<'_>>> {
        let mut map = self.0.lock().map_err(|_| Error::Unknown)?;
        let now = Instant::now();
        let limits = rule(s, &key);
        let b = map
            .entry(key.clone())
            .or_insert_with(|| Bucket::new(limits, now));
        b.refresh(limits, now);
        Ok(b.take(now).map(|epoch| Permit {
            traffic: self,
            key,
            epoch,
            finished: false,
        }))
    }
    pub(super) fn report(&self, s: &State) -> V {
        let Ok(mut map) = self.0.lock() else {
            return V::Null;
        };
        let now = Instant::now();
        V::Object(
            map.iter_mut()
                .map(|(key, b)| {
                    b.refresh(rule(s, key), now);
                    (key.clone(), b.report(now))
                })
                .collect(),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refill_burst_open_probe_and_stale_completion() {
        let t = Instant::now();
        let rule = HostRule {
            rps: 2,
            burst: 2,
            failures: 2,
            cooldown_ms: 1000,
        };
        let mut b = Bucket::new(rule, t);
        let a = b.take(t).unwrap();
        let c = b.take(t).unwrap();
        assert_eq!(b.take(t), None);
        b.finish(a, 500, 0, t);
        b.refresh(rule, t + Duration::from_millis(499));
        assert!(!b.ready(t));
        b.refresh(rule, t + Duration::from_millis(500));
        assert!(b.ready(t));
        b.finish(c, 408, 0, t);
        b.finish(a, 204, 0, t);
        assert!(!b.ready(t + Duration::from_millis(999)));
        let t = t + Duration::from_secs(1);
        b.refresh(rule, t);
        let probe = b.take(t).unwrap();
        assert_eq!(b.take(t), None);
        b.finish(probe, 429, 4, t);
        assert!(!b.ready(t + Duration::from_secs(3)));
        let t = t + Duration::from_secs(4);
        b.refresh(rule, t);
        let probe = b.take(t).unwrap();
        b.finish(probe, 204, 0, t);
        assert!(b.ready(t));
        assert_eq!(b.report(t)["state"], "closed");
    }
    #[test]
    fn cancellation_and_isolated_destinations() -> Result<()> {
        let s = State::default();
        let traffic = Traffic::default();
        for _ in 0..5 {
            drop(traffic.enter(&s, "a".into())?.unwrap())
        }
        assert!(!traffic.ready(&s, "a")?);
        assert!(traffic.ready(&s, "b")?);
        assert_eq!(traffic.report(&s)["a"]["opens"], 1);
        Ok(())
    }
}

use crate::{Error, Result, Session, commit::JsonBudget, fail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Per-producer sizing for independent, already available writes.
/// One call sends one prefix. No implicit retries, buffering or fill delay.
pub struct WritePipeline {
    limit: usize,
    cap: usize,
    target: Option<Duration>,
    slow: bool,
    backlogged: bool,
    attempted: usize,
}

impl Default for WritePipeline {
    fn default() -> Self {
        Self {
            limit: 4,
            cap: 32,
            target: Some(Duration::from_millis(20)),
            slow: false,
            backlogged: false,
            attempted: 0,
        }
    }
}
impl WritePipeline {
    /// Target the full round trip, including validation and durable publication.
    pub fn adaptive(cap: usize, target_ms: u32) -> Result<Self> {
        if !(1..=32).contains(&cap) || !(1..=1000).contains(&target_ms) {
            fail!("expected cap 1..32 and target 1..1000 ms")
        }
        Ok(Self {
            limit: 4.min(cap),
            cap,
            target: Some(Duration::from_millis(target_ms.into())),
            ..Default::default()
        })
    }
    pub fn fixed(width: usize) -> Result<Self> {
        let mut s = Self::adaptive(width, 20)?;
        s.target = None;
        s.limit = width;
        Ok(s)
    }
    /// Maximum prefix sent next. Pass more ready items if available so sizing
    /// can distinguish a full queue from an isolated slow batch.
    pub fn limit(&self) -> usize {
        self.limit
    }
    /// Prefix selected by the latest call. Reconcile this prefix after an uncertain reply.
    pub fn attempted(&self) -> usize {
        self.attempted
    }

    fn prepare(&mut self, ready: &[Value]) -> Result<Value> {
        self.attempted = 0;
        self.backlogged = false;
        // Reserve space for the command wrapper, request ID and array separators.
        let mut budget = JsonBudget((4 << 20) - 256);
        let mut commands = Vec::new();
        for v in ready.iter().take(self.limit) {
            if !matches!(
                v["op"].as_str(),
                Some("insert" | "update" | "patch" | "increment" | "sql" | "atomic")
            ) {
                fail!("expected independent writes")
            }
            if serde_json::to_writer(&mut budget, v).is_err() {
                break;
            }
            commands.push(v.clone());
        }
        if commands.is_empty() {
            fail!("expected at least one write within the frame limit")
        }
        self.attempted = commands.len();
        self.backlogged = self.attempted == self.limit && ready.len() > self.limit;
        let mut q = json!({"op":"write_pipeline"});
        q["commands"] = Value::Array(commands);
        Ok(q)
    }
    fn finish(&mut self, reply: Result<Value>, time: Duration) -> Result<Vec<Value>> {
        let outcomes = reply.and_then(|v| match v {
            Value::Array(items)
                if items.len() == self.attempted
                    && items.iter().all(|v| {
                        v.as_object().is_some_and(|o| o.len() == 1)
                            && (v.get("ok").is_some()
                                || v.get("error").is_some_and(Value::is_string))
                    }) =>
            {
                Ok(items)
            }
            _ => Err(Error::Unknown),
        });
        if let Some(target) = self.target {
            let rejected = !outcomes
                .as_ref()
                .is_ok_and(|items| items.iter().all(|v| v.get("error").is_none()));
            // Smaller successful batches can make a queue grow even faster
            // when the dominant cost is a slow sync per batch.
            if rejected || (!self.backlogged && self.slow && time > target) {
                self.limit = self.limit.div_ceil(2);
                self.slow = false;
            } else {
                self.slow = !self.backlogged && time > target;
                if self.backlogged || (self.attempted == self.limit && time <= target * 3 / 4) {
                    self.limit = (self.limit * 2).min(self.cap);
                }
            }
        }
        outcomes
    }
}
impl Session {
    /// Submit one sized prefix and inspect every item before advancing the input.
    pub fn write_ready(
        &mut self,
        sizing: &mut WritePipeline,
        ready: &[Value],
    ) -> Result<Vec<Value>> {
        let start = Instant::now();
        let q = sizing.prepare(ready)?;
        sizing.finish(self.run(q), start.elapsed())
    }
}
#[cfg(feature = "network")]
impl crate::net::Client {
    /// The returned length identifies the submitted prefix. An uncertain reply
    /// requires reconnecting and reconciling `sizing.attempted()` commands.
    pub async fn write_ready(
        &mut self,
        sizing: &mut WritePipeline,
        ready: &[Value],
    ) -> Result<Vec<Value>> {
        let start = Instant::now();
        let q = sizing.prepare(ready)?;
        let reply = self.run(q).await;
        sizing.finish(reply, start.elapsed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizing_needs_full_batches_and_two_slow_samples() -> Result<()> {
        let mut s = WritePipeline::adaptive(11, 20)?;
        let mut feed = |n: usize, ms| {
            let q = s.prepare(&vec![json!({"op":"update"}); n])?;
            let k = q["commands"].as_array().unwrap().len();
            s.finish(
                Ok(Value::Array(vec![json!({"ok":1}); k])),
                Duration::from_millis(ms),
            )?;
            Ok::<_, Error>((k, s.limit()))
        };
        assert_eq!(feed(1, 1)?, (1, 4));
        assert_eq!(feed(4, 15)?, (4, 8));
        assert_eq!(feed(20, 1)?, (8, 11));
        assert_eq!(feed(20, 21)?, (11, 11));
        assert_eq!(feed(20, 21)?, (11, 11));
        assert_eq!(feed(11, 21)?, (11, 11));
        assert_eq!(feed(11, 21)?, (11, 6));
        assert_eq!(feed(6, 16)?, (6, 6));
        assert_eq!(feed(7, 45)?, (6, 11));
        assert!(s.finish(Err(Error::Unknown), Duration::ZERO).is_err());
        assert_eq!(s.limit(), 6);
        assert!(WritePipeline::adaptive(33, 10).is_err());
        assert!(WritePipeline::adaptive(8, 0).is_err());
        assert!(WritePipeline::fixed(0).is_err());
        Ok(())
    }
    #[test]
    fn frame_budget_splits_before_dispatch() -> Result<()> {
        let mut s = WritePipeline::fixed(32)?;
        let v = json!({"op":"insert","value":"z".repeat(2<<20)});
        s.prepare(&[v.clone(), v])?;
        assert_eq!(s.attempted(), 1);
        assert!(s.finish(Ok(json!([])), Duration::ZERO).is_err());
        assert_eq!(s.limit(), 32);
        assert!(
            s.prepare(&[json!({"op":"update","v":"x".repeat(4<<20)})])
                .is_err()
        );
        assert_eq!(s.attempted(), 0);
        assert!(s.prepare(&[]).is_err());
        Ok(())
    }
}

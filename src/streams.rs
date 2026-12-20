//! Durable, identity-scoped positions in the net row-change log.
use crate::{Error, Result, engine::Txn, fail, model::*};
use imbl::OrdMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Streams {
    pub cursors: OrdMap<String, String>,
    pub trimmed: OrdMap<String, String>,
    pub limit: Option<u64>,
}

pub(crate) fn position(s: &str) -> Result<(u64, u64)> {
    let bad = || invalid("invalid cursor");
    let (a, b) = s.split_once('-').ok_or_else(bad)?;
    let (seq, index) = (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?);
    if s != format!("{seq}-{index}") {
        return Err(bad());
    }
    Ok((seq, index))
}

impl State {
    pub fn manifest_version(&self) -> &'static str {
        if self.streams.limit.is_some()
            || !self.streams.cursors.is_empty()
            || !self.streams.trimmed.is_empty()
        {
            "PC02"
        } else {
            "PC01"
        }
    }
    pub fn trim_events(&mut self) -> Result<()> {
        if let Some(limit) = self.streams.limit {
            while self.events.len() as u64 > limit {
                let first = self
                    .events
                    .pop_front()
                    .ok_or_else(|| invalid("missing event"))?;
                if let Some(last) = self.streams.trimmed.get_mut(&first.table) {
                    last.clone_from(&first.id);
                } else {
                    self.streams
                        .trimmed
                        .insert(first.table.clone(), first.id.clone());
                }
            }
        }
        Ok(())
    }
    // A sequence alone skips the entire transaction. An event ID resumes
    // inside it. The exact last evicted ID can still resume without a gap.
    fn event_start(
        &self,
        t: &str,
        cursor: Option<&str>,
        after: u64,
        tenant: Option<&str>,
    ) -> Result<usize> {
        let target = match cursor {
            Some(c) => position(c)?,
            None => (after, u64::MAX),
        };
        if let Some(last) = self.streams.trimmed.get(t) {
            if cursor == Some(last.as_str()) {
                if tenant.is_some() {
                    return Err(Error::CursorExpired);
                }
                return Ok(0);
            }
            if target < position(last)? {
                return Err(Error::CursorExpired);
            }
        }
        let found = self
            .events
            .binary_search_by_key(&target, |event| position(&event.id).unwrap_or_default());
        match (found, cursor) {
            (Ok(i), Some(c))
                if self.events[i].table == t
                    && self.events[i].id == c
                    && tenant.is_none_or(|v| self.events[i].tenant.as_deref() == Some(v)) =>
            {
                Ok(i + 1)
            }
            (Err(i), None) => Ok(i),
            _ => fail!("unknown cursor"),
        }
    }
}

impl Txn {
    pub fn stream(&mut self, q: &V) -> Result<V> {
        let t = self.target(q)?;
        let tenant = self.access(&t, READ)?.scope.map(|(_, v)| v);
        self.s.get(&t)?;
        let op = text(q, "op")?;
        let key = if q.get("consumer").is_some() {
            let id = name(text(q, "consumer")?)?;
            Some(match tenant {
                Some(v) => format!("{}:{t}:{v}:{id}", self.actor),
                None => format!("{}:{t}:{id}", self.actor),
            })
        } else {
            None
        };
        let saved = key
            .as_ref()
            .and_then(|k| self.s.streams.cursors.get(k))
            .map(String::as_str);
        if op == "ack_changes" {
            let key = key.ok_or_else(|| invalid("consumer required"))?;
            let next = text(q, "cursor")?;
            self.s.event_start(&t, Some(next), 0, tenant)?;
            if let Some(old) = saved {
                if old == next {
                    return Ok(json!(true));
                }
                if position(old)? > position(next)? {
                    fail!("cursor cannot move backwards")
                }
                if q["reset"] != true {
                    self.s.event_start(&t, Some(old), 0, tenant)?;
                }
            } else {
                let prefix = format!("{}:", self.actor);
                if self
                    .s
                    .streams
                    .cursors
                    .keys()
                    .filter(|k| k.starts_with(&prefix))
                    .take(256)
                    .count()
                    >= 256
                {
                    fail!("consumer limit")
                }
                if self.s.streams.trimmed.contains_key(&t) && q["reset"] != true {
                    return Err(Error::CursorExpired);
                }
            }
            self.put(Change::Cursor(key, next.to_owned()))?;
            return Ok(json!(true));
        }
        let oldest = q["from_oldest"] == true;
        if [
            oldest,
            key.is_some(),
            q.get("cursor").is_some(),
            q.get("after").is_some(),
        ]
        .into_iter()
        .filter(|v| *v)
        .count()
            > 1
        {
            fail!("choose one starting position")
        }
        if op == "consumer_status" && key.is_none() {
            fail!("consumer required")
        }
        let cursor = if q.get("cursor").is_some() {
            Some(text(q, "cursor")?)
        } else {
            saved
        };
        let after = match q.get("after") {
            Some(v) => v.as_u64().ok_or_else(|| invalid("invalid sequence"))?,
            None => 0,
        };
        let start = if oldest {
            0
        } else {
            self.s.event_start(&t, cursor, after, tenant)?
        };
        let status = op == "consumer_status";
        let limit = match q.get("limit") {
            Some(v) => v
                .as_u64()
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| invalid("limit 1..1000"))?,
            None => 1000,
        };
        let mut events = Vec::new();
        let mut lag = 0usize;
        for i in start..self.s.events.len() {
            self.check_cancel()?;
            let event = &self.s.events[i];
            if event.table == t && tenant.is_none_or(|v| event.tenant.as_deref() == Some(v)) {
                if status {
                    lag += 1;
                } else {
                    events.push(json!({"eventId":event.id,"key":event.key,"operation":event.operation,"seq":event.seq,"table":event.table}));
                    if events.len() == limit as usize {
                        break;
                    }
                }
            }
        }
        if status {
            return Ok(json!({"cursor":saved,"lag":lag,"max_events":self.s.streams.limit}));
        }
        Ok(V::Array(events))
    }
}

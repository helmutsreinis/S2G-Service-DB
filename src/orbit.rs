//! A short, per-login MCP timeline. Only the MCP transport can create events.
//! Nothing here is persisted, replayed against the database, or passed to the agent.
use crate::model::{name, table};
use serde::Serialize;
use serde_json::{Value as V, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const HISTORY: usize = 64;

#[derive(Clone, Default)]
pub(crate) struct Recorder(Arc<Mutex<Log>>);

#[derive(Default)]
struct Log {
    next: u64,
    revision: u64,
    calls: VecDeque<Event>,
}

#[derive(Clone, Serialize)]
struct Event {
    id: u64,
    at: u64,
    op: &'static str,
    sql: Option<Arc<str>>,
    sources: Vec<Source>,
    partial: bool,
    state: &'static str,
    ms: Option<u64>,
    rows: Option<usize>,
    total: Option<u64>,
}

#[derive(Clone, Serialize)]
struct Source {
    table: String,
    alias: String,
    // Preserve the actual equality and direction. An ON clause need not be a declared FK.
    on: Option<(String, String)>,
    left: bool,
    matches: Option<u64>,
}

fn field(text: &str) -> Option<String> {
    let Some((a, b)) = text.split_once('.') else {
        return name(text).ok();
    };
    Some(format!("{}.{}", name(a).ok()?, name(b).ok()?))
}

fn source(q: &V, database: &str) -> Option<Source> {
    let t = table(database, q["table"].as_str()?).ok()?;
    let alias = name(q["alias"].as_str().unwrap_or(t.split_once('.')?.1)).ok()?;
    let on = match (q["a"].as_str(), q["b"].as_str()) {
        (Some(a), Some(b)) => Some((field(a)?, field(b)?)),
        _ => None,
    };
    Some(Source {
        table: t,
        alias,
        on,
        left: q["left"] == true,
        matches: None,
    })
}

pub(crate) struct Call {
    recorder: Recorder,
    id: u64,
    start: Instant,
    counts: Vec<(String, String)>,
}

impl Recorder {
    pub(crate) fn begin(&self, q: &V, sql: Option<Arc<str>>) -> Call {
        let op = match q["op"].as_str() {
            Some("select") => "select",
            Some("explain") => "explain",
            Some("get") => "get_record",
            Some("tree") => "get_record_tree",
            Some("list") => "list_tables",
            Some("describe") => "describe_table",
            Some("preview") => "preview_delete",
            Some("submit") => "submit_delete",
            Some("execute") => "execute_approved_delete",
            _ => "rejected",
        };
        let mut sources = Vec::new();
        let mut partial = q.get("union").is_some() || q.get("set_count").is_some();
        let joins = q["join"]
            .as_array()
            .map_or_else(|| std::slice::from_ref(&q["join"]), Vec::as_slice);
        for link in std::iter::once(q)
            .chain(joins)
            .filter(|v| v.get("table").is_some())
        {
            let database = sources
                .first()
                .and_then(|s: &Source| s.table.split_once('.'))
                .map_or("", |t| t.0);
            if let Some(s) = source(link, database) {
                sources.push(s);
            } else {
                partial = true;
            }
        }
        // Never sample a result row. The only output values eligible for display
        // are explicit, ungrouped COUNTs, identified by the validated projection.
        let mut counts = Vec::new();
        if op == "select" && !partial && q.get("group").is_none() {
            for c in q["cols"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["fn"] == "count")
                .take(32)
            {
                if let (Some(col), Some(label)) = (c["col"].as_str(), c["as"].as_str())
                    && col.len() <= 201
                    && label.len() <= 208
                {
                    counts.push((col.to_owned(), label.to_owned()));
                }
            }
        }
        let mut log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        log.next += 1;
        log.revision += 1;
        let id = log.next;
        if log.calls.len() == HISTORY {
            log.calls.pop_front();
        }
        log.calls.push_back(Event {
            id,
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            op,
            sql,
            sources,
            partial,
            state: "running",
            ms: None,
            rows: None,
            total: None,
        });
        Call {
            recorder: self.clone(),
            id,
            start: Instant::now(),
            counts,
        }
    }
}

impl Call {
    pub(crate) fn finish(mut self, result: Option<&V>) {
        self.end(result);
    }

    fn end(&mut self, result: Option<&V>) {
        if self.id == 0 {
            return;
        }
        let mut log = self.recorder.0.lock().unwrap_or_else(|e| e.into_inner());
        let id = std::mem::take(&mut self.id);
        let Some(event) = log.calls.iter_mut().rev().find(|e| e.id == id) else {
            return;
        };
        event.ms = Some(self.start.elapsed().as_millis() as u64);
        event.state = if result.is_some() { "done" } else { "failed" };
        if let Some(rows) = result.and_then(V::as_array) {
            event.rows = Some(rows.len());
            if let [row] = rows.as_slice() {
                for (col, label) in &self.counts {
                    let Some(n) = row[label].as_u64() else {
                        continue;
                    };
                    if col == "*" {
                        event.total = Some(n);
                    } else if let Some((alias, _)) = col.split_once('.')
                        && let Some(s) = event.sources.iter_mut().find(|s| s.alias == alias)
                        && s.on.as_ref().is_some_and(|(a, b)| col == a || col == b)
                    {
                        s.matches = Some(n);
                    }
                }
            }
        }
        log.revision += 1;
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.end(None);
    }
}

#[derive(Default, Serialize)]
pub(crate) struct Report {
    sessions: Vec<V>,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<Event>>,
    revision: Option<u64>,
    truncated: bool,
}

impl Report {
    pub(crate) fn include(
        &mut self,
        recorder: &Recorder,
        id: u64,
        user: &str,
        login: u64,
        request: &V,
    ) {
        let log = recorder.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(last) = log.calls.back() else { return };
        let selected = request["session"].as_u64() == Some(id);
        if self.sessions.len() >= 512 && !selected {
            self.truncated = true;
            return;
        }
        self.sessions
            .push(json!({"id":id,"user":user,"login":login,"calls":log.next,"last":last.at}));
        if selected {
            self.revision = Some(log.revision);
            if request["revision"].as_u64() != self.revision {
                self.events = Some(log.calls.iter().rev().cloned().collect());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_calls_are_bounded_and_do_not_capture_records() {
        let recorder = Recorder::default();
        let table = json!({"op":"get","table":"shop.customers","id":"private-key"});
        let request = json!({"session":7});
        let read = || {
            let mut report = Report::default();
            report.include(&recorder, 7, "client", 1, &request);
            json!(report)
        };
        let slow = recorder.begin(&table, None);
        let fast = recorder.begin(&table, None);
        fast.finish(Some(&json!({"note":"private-row"})));
        let snapshot = read();
        assert_eq!(snapshot["events"][0]["state"], "done");
        assert_eq!(snapshot["events"][1]["state"], "running");
        assert!(!snapshot.to_string().contains("private-"));
        drop(slow);
        assert_eq!(read()["events"][1]["state"], "failed");
        let evicted = recorder.begin(&table, None);
        for _ in 0..HISTORY {
            recorder.begin(&table, None).finish(Some(&V::Null));
        }
        drop(evicted);
        let report = read();
        let calls = report["events"].as_array().unwrap();
        assert_eq!(calls.len(), HISTORY);
        assert_eq!(calls[0]["id"], HISTORY + 3);
        assert_eq!(calls.last().unwrap()["id"], 4);
        assert!(calls.iter().all(|c| c["state"] == "done"));
    }

    #[test]
    fn grouped_counts_are_not_branch_totals() {
        let recorder = Recorder::default();
        let (q, sql) = crate::sql::observed_mcp(
            "select country, count(*) as n from shop.accounts group by country",
            &V::Null,
        )
        .unwrap();
        recorder
            .begin(&q, sql)
            .finish(Some(&json!([{"country":"private-value","n":2137}])));
        let mut report = Report::default();
        report.include(&recorder, 1, "client", 1, &json!({"session":1}));
        let data = json!(report);
        assert_eq!(data["events"][0]["total"], V::Null);
        assert_eq!(data["events"][0]["rows"], 1);
        assert!(!data.to_string().contains("private-value"));
    }
}

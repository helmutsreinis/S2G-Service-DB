//! Explicit transactions and checkpoints may retain old versions across
//! requests. Weak references here must never extend their lifetimes.
use crate::{Result, model::State};
use serde_json::{Value, json};
use std::{
    io::Write,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

pub(crate) struct Snapshot {
    pub(crate) order: Mutex<Option<crate::query::Directory>>,
    pub(crate) sorted: Mutex<Option<crate::query::Cursor>>,
    state: Arc<State>,
    started: Instant,
    checkpoint: bool,
    staged: AtomicU64,
}
pub(crate) type Pin = Arc<Snapshot>;

impl Snapshot {
    // The session has one writer. Other threads only read these counters for
    // diagnostics. Count the JSON array delimiters and commas exactly once.
    pub fn staged(&self) -> u64 {
        self.staged.load(Ordering::Relaxed)
    }
    pub fn restore(&self, bytes: u64) {
        self.staged.store(bytes, Ordering::Relaxed)
    }
    pub fn charge(&self, change: &crate::model::Change) -> Result<()> {
        let previous = self.staged();
        let mut bytes = Count(if previous == 0 { 2 } else { previous + 1 });
        serde_json::to_writer(&mut bytes, change)?;
        if bytes.0 > crate::storage::MAX as u64 {
            crate::fail!("transaction too large")
        }
        self.restore(bytes.0);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<Vec<Weak<Snapshot>>>);

#[derive(Default)]
pub(crate) struct Count(pub u64);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Registry {
    pub fn pin(&self, state: &Arc<State>, checkpoint: bool) -> Pin {
        let pin = Arc::new(Snapshot {
            sorted: Default::default(),
            order: Default::default(),
            state: state.clone(),
            started: Instant::now(),
            checkpoint,
            staged: AtomicU64::new(0),
        });
        let mut refs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        refs.retain(|p| p.strong_count() > 0);
        refs.push(Arc::downgrade(&pin));
        pin
    }
    fn live(&self) -> Vec<Pin> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }
    fn summarize(live: &[Pin]) -> Value {
        let oldest = live.iter().min_by_key(|s| (s.state.seq, s.started));
        let active = live.iter().filter(|s| s.checkpoint).count();
        json!({"transactions":live.len()-active, "checkpoints":active,
            "staged_bytes":live.iter().map(|s|s.staged()).sum::<u64>(),
            "oldest_seq":oldest.map(|s|s.state.seq),
            "oldest_ms":oldest.map(|s|s.started.elapsed().as_millis())})
    }
    pub fn summary(&self) -> Value {
        Self::summarize(&self.live())
    }
    // Explicit admin diagnostic, off the writer path. Count logical bytes of
    // old rows in the oldest view, without allocating a serialized database.
    pub fn inspect(&self, current: &State) -> Result<Value> {
        let live = self.live();
        let mut result = Self::summarize(&live);
        let mut bytes = Count::default();
        let mut rows = 0u64;
        if let Some(old) = live.iter().min_by_key(|s| s.state.seq) {
            for (name, table) in &old.state.tables {
                let latest = current.tables.get(name);
                if latest.is_some_and(|t| Arc::ptr_eq(t, table)) {
                    continue;
                }
                for entry in table.rows.iter() {
                    let (key, seq, row) = entry?;
                    if latest.map(|t| t.rows.version(&key)).transpose()?.flatten() != Some(seq) {
                        serde_json::to_writer(&mut bytes, &row)?;
                        rows += 1;
                    }
                }
            }
        }
        result["pages"] = current.page_stats()?;
        result["index_memberships"] = json!(
            current
                .tables
                .values()
                .flat_map(|t| t.idx.values())
                .map(|index| index.len())
                .sum::<usize>()
        );
        result["compared_seq"] = json!(current.seq);
        result["oldest_changed_rows"] = json!(rows);
        result["oldest_changed_row_bytes"] = json!(bytes.0);
        result["retained_events"] = json!(current.events.len());
        result["receipts"] = json!(current.receipts.len());
        result["deliveries"] = json!(current.queue.len());
        result["audit_entries"] = json!(current.audit.len());
        Ok(result)
    }
}

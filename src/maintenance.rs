//! Opt-in admission for stores sharing a local disk. Each store already
//! allows one checkpoint or cleanup. Acquire the shared lock before the
//! WAL or blob gates, so a busy neighbor cannot block foreground commits.
use crate::{Error, Result, fail};
use serde_json::{Value, json};
use std::sync::Arc;
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Maintenance {
    pressure: Option<Arc<Pressure>>,
    file: Option<PathBuf>,
    timeout: Duration,
    attempts: AtomicU64,
    waits: AtomicU64,
    timeouts: AtomicU64,
    wait_us: AtomicU64,
    waiting: AtomicBool,
    active: AtomicBool,
}

pub(crate) struct Permit<'a> {
    gate: &'a Maintenance,
    _lock: Option<File>,
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.gate.active.store(false, Relaxed);
    }
}
struct Waiting<'a>(&'a Maintenance, Instant);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.waiting.store(false, Relaxed);
        self.0
            .wait_us
            .fetch_add(self.1.elapsed().as_micros() as u64, Relaxed);
    }
}

fn open(path: &Path) -> Result<File> {
    if !path.symlink_metadata()?.is_file() {
        fail!("expected regular maintenance lock")
    }
    let file = File::options().read(true).write(true).open(path)?;
    if file.metadata()?.len() != 0 {
        fail!("expected empty maintenance lock")
    }
    Ok(file)
}

impl Maintenance {
    pub fn coordinate(&mut self, dir: &Path, wait_ms: u64) -> Result<()> {
        if wait_ms > 20000 || dir.as_os_str().is_empty() {
            fail!("invalid maintenance directory or wait limit")
        }
        let path = fs::canonicalize(dir)?.join("pulse-maintenance.lock");
        match File::create_new(&path) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                open(&path)?;
            }
            Err(e) => return Err(e.into()),
        }
        self.file = Some(path);
        self.timeout = Duration::from_millis(wait_ms);
        Ok(())
    }

    pub fn adapt(&mut self, target_ms: u64) -> Result<()> {
        if !(1..=1000).contains(&target_ms) {
            fail!("maintenance target must be 1..1000 ms")
        }
        self.pressure = Some(Arc::new(Pressure {
            target_us: target_ms * 1000,
            ..Default::default()
        }));
        Ok(())
    }

    pub fn foreground(&self) -> Option<Foreground<'_>> {
        self.pressure.as_deref().map(|p| {
            p.inflight.fetch_add(1, Relaxed);
            Foreground(p, Instant::now())
        })
    }

    pub fn pacer(&self) -> Option<Pacer> {
        self.pressure.as_ref().map(|p| {
            p.burst.store(MAX_BURST, Relaxed);
            Pacer {
                pressure: p.clone(),
                slow: p.slow.load(Relaxed),
                remaining: MAX_BURST,
            }
        })
    }
    pub fn enter(&self) -> Result<Permit<'_>> {
        self.attempts.fetch_add(1, Relaxed);
        let lock = if let Some(path) = &self.file {
            let f = open(path)?;
            let mut waiting = None;
            let start = Instant::now();
            loop {
                match f.try_lock() {
                    Ok(()) => break,
                    Err(TryLockError::Error(e)) => return Err(e.into()),
                    Err(TryLockError::WouldBlock) => (),
                }
                waiting.get_or_insert_with(|| {
                    self.waiting.store(true, Relaxed);
                    self.waits.fetch_add(1, Relaxed);
                    Waiting(self, start)
                });
                let left = self.timeout.saturating_sub(start.elapsed());
                if !left.is_zero() {
                    std::thread::sleep(left.min(Duration::from_millis(5)));
                }
                if start.elapsed() >= self.timeout {
                    self.timeouts.fetch_add(1, Relaxed);
                    return Err(Error::MaintenanceBusy);
                }
            }
            Some(f)
        } else {
            None
        };
        self.active.store(true, Relaxed);
        Ok(Permit {
            gate: self,
            _lock: lock,
        })
    }
    pub fn stats(&self) -> Value {
        json!({"shared":self.file.is_some(),"timeout_ms":self.timeout.as_millis(),
            "adaptive":self.pressure.as_deref().map(Pressure::stats),
            "attempts":self.attempts.load(Relaxed),"waits":self.waits.load(Relaxed),
            "wait_us":self.wait_us.load(Relaxed),"timeouts":self.timeouts.load(Relaxed),
            "waiting":self.waiting.load(Relaxed),"active":self.active.load(Relaxed)})
    }
}

#[derive(Default)]
struct Pressure {
    target_us: u64,
    inflight: AtomicU64,
    samples: AtomicU64,
    slow: AtomicU64,
    burst: AtomicU64,
    pauses: AtomicU64,
    paused_us: AtomicU64,
}
impl Pressure {
    fn stats(&self) -> Value {
        json!({"target_ms":self.target_us / 1000, "inflight":self.inflight.load(Relaxed),
            "samples":self.samples.load(Relaxed), "slow":self.slow.load(Relaxed),
            "burst_bytes":self.burst.load(Relaxed), "pauses":self.pauses.load(Relaxed),
            "paused_us":self.paused_us.load(Relaxed)})
    }
}
pub(crate) struct Foreground<'a>(&'a Pressure, Instant);
impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        let p = self.0;
        if self.1.elapsed() >= Duration::from_micros(p.target_us) {
            p.slow.fetch_add(1, Relaxed);
        }
        p.samples.fetch_add(1, Relaxed);
        p.inflight.fetch_sub(1, Relaxed);
    }
}

const MIN_BURST: u64 = 256 << 10;
const MAX_BURST: u64 = 2 << 20;

// Each admitted job starts at full speed. Halve the byte quantum on a
// slow completion or a backlog. Recover one step per quiet quantum.
// The controller never waits for a writer to finish.
pub(crate) struct Pacer {
    pressure: Arc<Pressure>,
    slow: u64,
    remaining: u64,
}
impl Pacer {
    fn adjust(&mut self) -> u64 {
        let p = &self.pressure;
        let slow = p.slow.load(Relaxed);
        let active = p.inflight.load(Relaxed);
        let burst = p.burst.load(Relaxed);
        let (next, pause_ms) = if slow != self.slow || active > 1 {
            ((burst / 2).max(MIN_BURST), 2)
        } else if active == 1 {
            (burst, 1)
        } else {
            ((burst + MIN_BURST).min(MAX_BURST), 0)
        };
        self.slow = slow;
        self.remaining = next;
        p.burst.store(next, Relaxed);
        pause_ms
    }

    pub fn account(&mut self, n: usize) {
        self.remaining = self.remaining.saturating_sub(n as u64);
        if self.remaining == 0 {
            let delay = self.adjust();
            if delay > 0 {
                let start = Instant::now();
                std::thread::sleep(Duration::from_millis(delay));
                self.pressure.pauses.fetch_add(1, Relaxed);
                self.pressure
                    .paused_us
                    .fetch_add(start.elapsed().as_micros() as u64, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_responds_once_per_slow_sample_and_recovers() -> Result<()> {
        let mut m = Maintenance::default();
        assert!(m.foreground().is_none() && m.pacer().is_none());
        m.adapt(10)?;
        let mut job = m.pacer().unwrap();
        let writer = m.foreground().unwrap();
        assert_eq!(job.adjust(), 1);
        let second = m.foreground().unwrap();
        for _ in 0..10 {
            assert_eq!(job.adjust(), 2);
        }
        assert_eq!(job.remaining, MIN_BURST);
        drop((writer, second));
        job.pressure.slow.fetch_add(1, Relaxed);
        assert_eq!(job.adjust(), 2);
        for _ in 0..10 {
            assert_eq!(job.adjust(), 0);
        }
        assert_eq!(job.remaining, MAX_BURST);
        assert_eq!(m.stats()["adaptive"]["samples"], 2);
        Ok(())
    }
}

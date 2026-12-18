//! Opt-in admission for stores sharing a local disk. Each store already
//! allows one checkpoint or cleanup. Acquire the shared lock before the
//! WAL or blob gates, so a busy neighbor cannot block foreground commits.
use crate::{Error, Result, fail};
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Maintenance {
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
    pub fn new(dir: &Path, wait_ms: u64) -> Result<Self> {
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
        Ok(Self {
            file: Some(path),
            timeout: Duration::from_millis(wait_ms),
            ..Default::default()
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
            "attempts":self.attempts.load(Relaxed),"waits":self.waits.load(Relaxed),
            "wait_us":self.wait_us.load(Relaxed),"timeouts":self.timeouts.load(Relaxed),
            "waiting":self.waiting.load(Relaxed),"active":self.active.load(Relaxed)})
    }
}

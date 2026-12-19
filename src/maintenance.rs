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
    max_wait_us: AtomicU64,
    queued: AtomicBool,
    ahead: AtomicU64,
    peak_ahead: AtomicU64,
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
        let us = self.1.elapsed().as_micros() as u64;
        self.0.waiting.store(false, Relaxed);
        self.0.queued.store(false, Relaxed);
        self.0.ahead.store(0, Relaxed);
        self.0.wait_us.fetch_add(us, Relaxed);
        self.0.max_wait_us.fetch_max(us, Relaxed);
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

fn ready(file: &File) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn ensure_lock(path: &Path) -> Result<()> {
    match File::create_new(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => open(path).map(drop),
        Err(e) => Err(e.into()),
    }
}

// Registration is serialized, but never hold the registry lock while
// waiting for the disk. Each ticket depends on exactly the earlier live
// tickets. Handles pin their identity even if a stale name is removed.
// The OS releases a dead process's locks without clocks or leases.
const SLOTS: usize = 128;
fn predecessors(dir: &Path) -> Result<Vec<File>> {
    let mut prior = Vec::new();
    let mut stale = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "gate" {
            continue;
        }
        if !name
            .to_str()
            .and_then(|s| s.strip_prefix("wait-"))
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            || prior.len() + stale.len() >= SLOTS
        {
            fail!("unexpected maintenance queue contents")
        }
        let file = open(&entry.path())?;
        if ready(&file)? {
            stale.push(entry.path());
        } else {
            prior.push(file);
        }
    }
    for name in stale {
        fs::remove_file(name)?;
    }
    Ok(prior)
}

impl Maintenance {
    pub fn coordinate(&mut self, dir: &Path, wait_ms: u64) -> Result<()> {
        if wait_ms > 20000 || dir.as_os_str().is_empty() {
            fail!("invalid maintenance directory or wait limit")
        }
        let dir = fs::canonicalize(dir)?;
        ensure_lock(&dir.join("pulse-maintenance.lock"))?;
        let queue = dir.join("pulse-maintenance.queue");
        match fs::create_dir(&queue) {
            Ok(()) => (),
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && queue.symlink_metadata()?.is_dir() => {}
            Err(e) => return Err(e.into()),
        }
        ensure_lock(&queue.join("gate"))?;
        self.file = Some(dir);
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
                started: Instant::now(),
                paused: Duration::ZERO,
                pressure: p.clone(),
                slow: p.slow.load(Relaxed),
                remaining: MAX_BURST,
            }
        })
    }
    fn acquire(&self, dir: &Path) -> Result<File> {
        let start = Instant::now();
        let queue = dir.join("pulse-maintenance.queue");
        if !queue.symlink_metadata()?.is_dir() {
            fail!("invalid maintenance queue")
        }
        let gate = open(&queue.join("gate"))?;
        let disk = open(&dir.join("pulse-maintenance.lock"))?;
        let mut waiting = None;
        let mut pause = || -> Result<()> {
            waiting.get_or_insert_with(|| {
                self.waiting.store(true, Relaxed);
                self.waits.fetch_add(1, Relaxed);
                Waiting(self, start)
            });
            let left = self.timeout.saturating_sub(start.elapsed());
            if !left.is_zero() {
                std::thread::sleep(left.min(Duration::from_millis(2)));
            }
            if start.elapsed() >= self.timeout {
                return Err(Error::MaintenanceBusy);
            }
            Ok(())
        };
        while !ready(&gate)? {
            pause()?;
        }
        let mut prior = predecessors(&queue)?;
        if prior.is_empty() && ready(&disk)? {
            return Ok(disk);
        }
        if prior.len() >= SLOTS || self.timeout.is_zero() {
            return Err(Error::MaintenanceBusy);
        }
        let path = queue.join(format!("wait-{:032x}", rand::random::<u128>()));
        let ticket = File::create_new(path)?;
        ticket.try_lock().map_err(|_| Error::MaintenanceBusy)?;
        self.peak_ahead.fetch_max(prior.len() as u64, Relaxed);
        self.ahead.store(prior.len() as u64, Relaxed);
        self.queued.store(true, Relaxed);
        drop(gate);
        loop {
            pause()?;
            while let Some(file) = prior.last() {
                if !ready(file)? {
                    break;
                }
                prior.pop();
                self.ahead.store(prior.len() as u64, Relaxed);
            }
            if prior.is_empty() && ready(&disk)? {
                // Release our ticket only after owning the compatible
                // disk lock. The next registration prunes unlocked files.
                return Ok(disk);
            }
        }
    }

    pub fn enter(&self) -> Result<Permit<'_>> {
        self.attempts.fetch_add(1, Relaxed);
        let lock = if let Some(path) = &self.file {
            Some(self.acquire(path).inspect_err(|e| {
                if matches!(e, Error::MaintenanceBusy) {
                    self.timeouts.fetch_add(1, Relaxed);
                }
            })?)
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
            "queued":self.queued.load(Relaxed),"ahead":self.ahead.load(Relaxed),
            "peak_ahead":self.peak_ahead.load(Relaxed),"max_wait_us":self.max_wait_us.load(Relaxed),
            "waiting":self.waiting.load(Relaxed),"active":self.active.load(Relaxed)})
    }
}

#[derive(Default)]
struct Pressure {
    target_us: u64,
    inflight: AtomicU64,
    samples: AtomicU64,
    slow: AtomicU64,
    recent: AtomicU64,
    overload_checks: AtomicU64,
    limited: AtomicU64,
    burst: AtomicU64,
    pauses: AtomicU64,
    paused_us: AtomicU64,
}
impl Pressure {
    fn stats(&self) -> Value {
        json!({"target_ms":self.target_us / 1000, "inflight":self.inflight.load(Relaxed),
            "samples":self.samples.load(Relaxed), "slow":self.slow.load(Relaxed),
            "recent_slow":self.recent.load(Relaxed).count_ones(),
            "overload_checks":self.overload_checks.load(Relaxed),
            "limited_pauses":self.limited.load(Relaxed),
            "burst_bytes":self.burst.load(Relaxed), "pauses":self.pauses.load(Relaxed),
            "paused_us":self.paused_us.load(Relaxed)})
    }
}
pub(crate) struct Foreground<'a>(&'a Pressure, Instant);
impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        let p = self.0;
        let slow = self.1.elapsed() >= Duration::from_micros(p.target_us);
        if slow {
            p.slow.fetch_add(1, Relaxed);
        }
        // Only the last eight completions influence sustained pressure.
        // No per-request history or shared queue locks.
        let _ = p.recent.try_update(Relaxed, Relaxed, |previous| {
            Some(((previous << 1) | u64::from(slow)) & 0xff)
        });
        p.samples.fetch_add(1, Relaxed);
        p.inflight.fetch_sub(1, Relaxed);
    }
}

const MIN_BURST: u64 = 256 << 10;
const MAX_BURST: u64 = 2 << 20;

// Charge actual sleep including overshoot. A busy writer must never cause
// an unbounded series of sleeps that monopolizes the shared permit.
pub(crate) struct Pacer {
    started: Instant,
    paused: Duration,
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
        let (next, pause_ms) = if active > 0 && p.recent.load(Relaxed).count_ones() >= 4 {
            p.overload_checks.fetch_add(1, Relaxed);
            (1 << 20, 1)
        } else if slow != self.slow || active > 1 {
            ((burst / 2).max(MIN_BURST), 2)
        } else {
            ((burst + MIN_BURST).min(MAX_BURST), 0)
        };
        self.slow = slow;
        self.remaining = next;
        p.burst.store(next, Relaxed);
        pause_ms
    }

    fn allowance(&self, elapsed: Duration, requested: u64) -> u64 {
        // One ms of sleep per four ms of work, in whole ms. A late wakeup
        // must be repaid from later work before another pause is allowed.
        let credit = elapsed.saturating_sub(self.paused) / 4;
        requested.min(credit.saturating_sub(self.paused).as_millis() as u64)
    }

    pub fn account(&mut self, n: usize) {
        self.remaining = self.remaining.saturating_sub(n as u64);
        if self.remaining == 0 {
            let requested = self.adjust();
            if requested == 0 {
                return;
            }
            let delay = self.allowance(self.started.elapsed(), requested);
            if delay < requested {
                self.pressure.limited.fetch_add(1, Relaxed);
            }
            if delay > 0 {
                let start = Instant::now();
                std::thread::sleep(Duration::from_millis(delay));
                let elapsed = start.elapsed();
                self.paused += elapsed;
                self.pressure.pauses.fetch_add(1, Relaxed);
                self.pressure
                    .paused_us
                    .fetch_add(elapsed.as_micros() as u64, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(dir: &Path, wait: u64) -> Result<Maintenance> {
        let mut m = Maintenance::default();
        m.coordinate(dir, wait)?;
        Ok(m)
    }

    fn wait_registered(m: &Maintenance) {
        let until = Instant::now() + Duration::from_secs(5);
        while !m.queued.load(Relaxed) {
            assert!(Instant::now() < until, "ticket never registered");
            std::thread::yield_now();
        }
    }

    #[test]
    fn registered_stores_enter_in_order_even_if_the_holder_requeues() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = shared(root.path(), 10000)?;
        let next = shared(root.path(), 10000)?;
        let last = shared(root.path(), 10000)?;
        let impatient = shared(root.path(), 10)?;
        let order = std::sync::Mutex::new(Vec::new());
        let run = |m: &Maintenance, n| -> Result<()> {
            let _lock = m.enter()?;
            order.lock().unwrap().push(n);
            Ok(())
        };
        std::thread::scope(|scope| -> Result<()> {
            let held = first.enter()?;
            let second = scope.spawn(|| run(&next, 2));
            wait_registered(&next);
            assert!(matches!(impatient.enter(), Err(Error::MaintenanceBusy)));
            assert!(!impatient.queued.load(Relaxed));
            let third = scope.spawn(|| run(&last, 3));
            wait_registered(&last);
            assert_eq!(last.stats()["peak_ahead"], 1);
            drop(held);
            run(&first, 1)?;
            second.join().unwrap()?;
            third.join().unwrap()?;
            Ok(())
        })?;
        assert_eq!(*order.lock().unwrap(), [2, 3, 1]);
        assert_eq!(last.stats()["ahead"], 0);
        Ok(())
    }

    #[test]
    fn a_crashed_queued_process_cannot_block_its_successor() -> Result<()> {
        const CHILD: &str = "PULSE_TEST_EXIT_REGISTERED";
        if let Some(path) = std::env::var_os(CHILD) {
            let m = Arc::new(shared(Path::new(&path), 10000)?);
            let worker = m.clone();
            std::thread::spawn(move || {
                let _permit = worker.enter().unwrap();
            });
            wait_registered(&m);
            std::process::exit(79);
        }
        let root = tempfile::tempdir()?;
        let owner = shared(root.path(), 0)?;
        let held = owner.enter()?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "maintenance::tests::a_crashed_queued_process_cannot_block_its_successor",
            ])
            .env(CHILD, root.path())
            .output()?;
        assert_eq!(result.status.code(), Some(79));
        drop(held);
        let _again = owner.enter()?;
        assert_eq!(
            fs::read_dir(root.path().join("pulse-maintenance.queue"))?.count(),
            1
        );
        Ok(())
    }

    #[test]
    fn unexpected_files_in_the_queue_are_never_removed() -> Result<()> {
        let root = tempfile::tempdir()?;
        let m = shared(root.path(), 0)?;
        let path = root
            .path()
            .join("pulse-maintenance.queue/wait-012345678901234567890123456789ab");
        fs::write(&path, b"unrelated")?;
        assert!(m.enter().is_err());
        assert_eq!(fs::read(path)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn controller_responds_once_per_slow_sample_and_recovers() -> Result<()> {
        let mut m = Maintenance::default();
        assert!(m.foreground().is_none() && m.pacer().is_none());
        m.adapt(10)?;
        let mut job = m.pacer().unwrap();
        let writer = m.foreground().unwrap();
        assert_eq!(job.adjust(), 0);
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

    #[test]
    fn sustained_pressure_limits_sleep_and_charges_overshoot() -> Result<()> {
        let mut m = Maintenance::default();
        m.adapt(1)?;
        let mut job = m.pacer().unwrap();
        let writer = m.foreground().unwrap();
        job.pressure.recent.store(0b10101010, Relaxed);
        for _ in 0..64 {
            assert_eq!(job.adjust(), 1);
            assert_eq!(job.remaining, 1 << 20);
        }
        assert_eq!(job.allowance(Duration::from_millis(3), 1), 0);
        assert_eq!(job.allowance(Duration::from_millis(8), 2), 2);
        job.paused = Duration::from_millis(5);
        assert_eq!(job.allowance(Duration::from_millis(28), 2), 0);
        assert_eq!(job.allowance(Duration::from_millis(29), 2), 1);
        drop(writer);
        job.slow = job.pressure.slow.load(Relaxed);
        assert_eq!(job.adjust(), 0);
        assert_eq!(m.stats()["adaptive"]["overload_checks"], 64);
        Ok(())
    }
}

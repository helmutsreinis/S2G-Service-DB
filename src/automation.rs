//! Host-owned automatic maintenance. Each turn executes at most one checked
//! operation. The scheduling lock never spans file I/O or writer admission.
use super::*;
use serde::Serialize;

#[derive(Clone, Copy, Default, Serialize)]
pub struct AutomaticMaintenance {
    pub wal_bytes: Option<u64>,
    pub dirty_seconds: Option<u64>,
    pub reclaim: bool,
    pub blobs: bool,
    pub io_mib_per_sec: Option<u32>,
}
impl AutomaticMaintenance {
    pub fn enabled(self) -> bool {
        self.wal_bytes.is_some() || self.dirty_seconds.is_some() || self.reclaim
    }
    fn validate(self) -> Result<()> {
        if self.wal_bytes.is_some_and(|n| n < 4096)
            || self
                .dirty_seconds
                .is_some_and(|n| !(1..=31_536_000).contains(&n))
            || self
                .io_mib_per_sec
                .is_some_and(|n| !(1..=4096).contains(&n))
            || !self.reclaim && (self.blobs || self.io_mib_per_sec.is_some())
        {
            fail!("invalid automatic maintenance thresholds or cleanup options")
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    config: AutomaticMaintenance,
    running: Mutex<()>,
    progress: Mutex<Progress>,
}
#[derive(Default)]
struct Progress {
    cut: u64,
    dirty: Option<Instant>,
    cleanup: bool,
    after: Option<String>,
    revisit: bool,
    last_rotation: bool,
    rotations: u64,
    deferred: u64,
    stall_since: Option<Instant>,
    pressure_cuts: u64,
    passes: u64,
    retired: u64,
    removed: u64,
    blob_files: u64,
    reason: Option<&'static str>,
    rotation: Retry,
    retirement: Retry,
}
#[derive(Default, Serialize)]
struct Retry {
    errors: u64,
    last_error: Option<&'static str>,
    delay_secs: u64,
    #[serde(skip)]
    since: Option<Instant>,
}
impl Retry {
    fn ready(&self, now: Instant) -> bool {
        self.since
            .is_none_or(|t| now.saturating_duration_since(t).as_secs() >= self.delay_secs)
    }
    fn finish(&mut self, error: Option<&Error>) {
        self.last_error = error.map(Error::code);
        if error.is_some() {
            self.errors += 1;
            self.delay_secs = (self.delay_secs * 2).clamp(1, 60);
            self.since = Some(Instant::now());
        } else {
            self.delay_secs = 0;
            self.since = None;
        }
    }
}

enum Job {
    Rotate,
    Reclaim(Option<String>),
}
impl Progress {
    fn next(
        &mut self,
        config: AutomaticMaintenance,
        cut: u64,
        bytes: u64,
        now: Instant,
        pressure: bool,
        stalled: bool,
    ) -> Option<Job> {
        if self.cut != cut {
            self.cut = cut;
            self.stall_since = None;
            self.dirty = None;
            self.cleanup = config.reclaim && cut > 0;
            // Keep advancing through large directories even when every
            // other turn rotates. A fresh sweep will revisit earlier names.
            self.revisit |= self.after.is_some();
        }
        if bytes == 0 {
            self.dirty = None;
        }
        let early = pressure
            && config
                .wal_bytes
                .is_some_and(|limit| bytes >= limit.div_ceil(2));
        let due = bytes > 0
            && {
                let since = *self.dirty.get_or_insert(now);
                early
                    || config.wal_bytes.is_some_and(|limit| bytes >= limit)
                    || config.dirty_seconds.is_some_and(|limit| {
                        now.saturating_duration_since(since).as_secs() >= limit
                    })
            }
            && self.rotation.ready(now);
        // Give overloaded foreground writes a short respite. Never delay
        // a memory-pressure cut, a doubled WAL threshold or a full second.
        if due
            && stalled
            && !pressure
            && !config
                .wal_bytes
                .is_some_and(|limit| bytes >= limit.saturating_mul(2))
            && now.saturating_duration_since(*self.stall_since.get_or_insert(now))
                < Duration::from_secs(1)
        {
            self.deferred += 1;
            return None;
        }
        let clean = self.cleanup && self.retirement.ready(now);
        if due && (!clean || !self.last_rotation) {
            self.last_rotation = true;
            self.stall_since = None;
            if early {
                self.pressure_cuts += 1;
            }
            Some(Job::Rotate)
        } else if clean {
            self.last_rotation = false;
            Some(Job::Reclaim(self.after.clone()))
        } else {
            None
        }
    }

    fn cleaned(&mut self, report: &V) {
        self.passes += 1;
        self.retired += report["retiring"].as_u64().unwrap_or_default();
        self.removed += report["removed_bytes"].as_u64().unwrap_or_default();
        self.blob_files += report["blobs"]["eligible_files"]
            .as_u64()
            .unwrap_or_default();
        self.after = report["blobs"]["next_after"].as_str().map(str::to_owned);
        self.revisit |= report["blobs"]["protected_writes"]
            .as_u64()
            .unwrap_or_default()
            > 0;
        let blocked = matches!(
            report["blobs"]["deferred"].as_str(),
            Some("older snapshot" | "staged blob write" | "concurrent blob write")
        ) || report["pinned_bytes"].as_u64().unwrap_or_default() > 0;
        let more = report["more"] == true || self.after.is_some();
        self.cleanup = more || self.revisit || blocked;
        self.reason = if more {
            Some("more work")
        } else if blocked {
            Some("pinned")
        } else if self.revisit {
            Some("rescan")
        } else {
            None
        };
        if !more {
            self.revisit = false;
            if self.cleanup {
                self.retirement.since = Some(Instant::now());
                self.retirement.delay_secs = 2;
            }
        }
    }
}
impl Scheduler {
    pub(super) fn report(&self, log: &Log) -> V {
        let p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        json!({"config":self.config,"cut":log.cut,"wal_bytes":log.bytes.saturating_sub(8),
            "pressure_attempts":p.pressure_cuts,"stall_deferrals":p.deferred,"rotations":p.rotations,"passes":p.passes,"retired":p.retired,"removed_bytes":p.removed,
            "removed_blobs":p.blob_files,"cleanup_pending":p.cleanup,"reason":p.reason,
            "rotation":p.rotation,"reclamation":p.retirement})
    }
}
impl Database {
    /// Configure an exclusively owned writable handle. Only host code can
    /// authorize automatic retirement. Sessions keep their own checks.
    pub fn with_automatic_maintenance(mut self, config: AutomaticMaintenance) -> Result<Self> {
        config.validate()?;
        let inner = Arc::get_mut(&mut self.0).ok_or_else(|| invalid("database already shared"))?;
        if inner.readonly {
            fail!("read-only inspection")
        }
        inner.automatic = Scheduler {
            config,
            ..Default::default()
        };
        Ok(self)
    }
    /// Run one due task on a blocking thread. Embedded hosts choose the
    /// polling interval. The server polls at 250 ms intervals.
    pub fn maintenance_step(&self) -> Result<()> {
        self.maintenance_at(Instant::now())
    }
    fn maintenance_at(&self, now: Instant) -> Result<()> {
        let _admitted = self.enter()?;
        let scheduler = &self.0.automatic;
        let config = scheduler.config;
        if !config.enabled() {
            return Ok(());
        }
        let _running = scheduler
            .running
            .try_lock()
            .map_err(|_| Error::MaintenanceBusy)?;
        let progress = || scheduler.progress.lock().map_err(|_| Error::Unknown);
        let job = {
            let log = self.0.log_or_halt();
            if log.poisoned {
                return Err(Error::Unknown);
            }
            let pressure = self
                .snapshot()
                .pool
                .memory
                .as_ref()
                .is_some_and(|group| group.dirty.pressured());
            // A historic slow flush alone is no reason to delay an idle store.
            let queued = self
                .0
                .pending
                .lock()
                .map_err(|_| Error::Unknown)?
                .jobs
                .len();
            let stalled = queued >= 8 || (queued > 0 && log.last_sync_us >= 20_000);
            progress()?.next(
                config,
                log.cut,
                log.bytes.saturating_sub(8),
                now,
                pressure,
                stalled,
            )
        };
        let current = || Ok(self.snapshot());
        match job {
            None => Ok(()),
            Some(Job::Rotate) => {
                let result = self.rotate_with_authority(
                    current,
                    || Ok(()),
                    || Ok(()),
                    config.blobs,
                    || Ok(()),
                );
                let mut p = progress()?;
                p.rotation.finish(result.as_ref().err());
                if result.is_ok() {
                    p.rotations += 1;
                }
                result.map(|_| ())
            }
            Some(Job::Reclaim(after_blob)) => {
                let result = self.reclaim_with_authority(
                    ReclaimOptions {
                        apply: true,
                        blobs: config.blobs,
                        after_blob,
                        max_generations: 8,
                        max_blobs: 128,
                        blob_target_ms: config.blobs.then_some(25),
                        io_mib_per_sec: config.io_mib_per_sec,
                    },
                    current,
                );
                let mut p = progress()?;
                p.retirement.finish(result.as_ref().err());
                p.cleaned(&result?);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PW: &str = "isolated fixture only";

    #[test]
    fn bounded_pressure_and_stall_scheduling() {
        let config = AutomaticMaintenance {
            wal_bytes: Some(8192),
            ..Default::default()
        };
        let mut p = Progress::default();
        let now = Instant::now();
        assert!(p.next(config, 0, 4096, now, false, false).is_none());
        assert!(matches!(
            p.next(config, 0, 4096, now, true, true),
            Some(Job::Rotate)
        ));
        assert!(p.next(config, 1, 8192, now, false, true).is_none());
        assert!(matches!(
            p.next(config, 1, 8192, now + Duration::from_secs(1), false, true),
            Some(Job::Rotate)
        ));
        assert!(matches!(
            p.next(config, 2, 16384, now, false, true),
            Some(Job::Rotate)
        ));
        assert_eq!((p.pressure_cuts, p.deferred), (1, 1));
    }

    #[test]
    fn idle_wal_does_not_rotate_and_busy_rotation_retries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Database::create(tmp.path().join("store"), PW)?.with_automatic_maintenance(
            AutomaticMaintenance {
                dirty_seconds: Some(2),
                ..Default::default()
            },
        )?;
        let start = Instant::now();
        let at = |s| db.maintenance_at(start + Duration::from_secs(s));
        at(0)?;
        at(1)?;
        let busy = db.0.checkpoint.lock().unwrap();
        assert!(matches!(at(2), Err(Error::MaintenanceBusy)));
        drop(busy);
        let stats = || Ok::<_, Error>(db.write_stats()?["automatic"].clone());
        assert_eq!(stats()?["rotation"]["delay_secs"], 1);
        assert_eq!(stats()?["rotations"], 0);
        at(5)?;
        at(6)?;
        at(600)?;
        let saved = stats()?;
        assert_eq!(saved["rotation"]["errors"], 1);
        assert!(saved["rotation"]["last_error"].is_null());
        assert_eq!(saved["rotations"], 1);
        assert_eq!(saved["wal_bytes"], 0);
        Ok(())
    }

    #[test]
    fn cleanup_retries_after_a_reader_releases_an_external_value() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Database::create(tmp.path().join("store"), PW)?.with_automatic_maintenance(
            AutomaticMaintenance {
                reclaim: true,
                blobs: true,
                ..Default::default()
            },
        )?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database d", V::Null)?;
        s.sql("create table d.t (id int primary key, body text)", V::Null)?;
        let body = "x".repeat(65000);
        s.run(json!({"op":"insert","table":"d.t","row":{"id":1,"body":body}}))?;
        let mut old = db.login("admin", PW)?;
        old.sql("begin", V::Null)?;
        s.checkpoint()?;
        for i in 1..=4 {
            s.sql(
                "update d.t set body=@v where id=1",
                json!({"v":i.to_string()}),
            )?;
            s.checkpoint()?;
        }
        db.maintenance_step()?;
        assert_eq!(
            old.run(json!({"op":"get","table":"d.t","id":1}))?["body"],
            body
        );
        assert_eq!(db.write_stats()?["automatic"]["reason"], "pinned");
        drop(old);
        db.maintenance_at(Instant::now() + Duration::from_secs(3))?;
        let stats = db.write_stats()?;
        assert_eq!(stats["automatic"]["removed_blobs"], 1);
        assert_eq!(stats["automatic"]["retired"], 3);
        assert_eq!(s.integrity()?["rows"], 1);
        Ok(())
    }
}

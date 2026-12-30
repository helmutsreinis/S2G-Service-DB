//! Online retirement of checkpoint generations and optional external values.
//! Rotation is excluded for the pass. Ordinary commits can extend the head
//! log after we capture its immutable prefix.
use super::*;
use crate::model::invalid;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::BufReader,
};

#[path = "blob_directory.rs"]
mod blob_directory;
#[path = "wal_verify.rs"]
mod wal_verify;
pub(super) use wal_verify::Watch;
#[path = "blob_refs.rs"]
mod blob_refs;
#[path = "blob_sweep.rs"]
mod blob_sweep;
use blob_sweep::Sweep;
pub(crate) use blob_sweep::{BlobWriter, Blobs};
use std::{sync::Arc, time::Duration};

const BATCH: usize = 64;

/// A pass always verifies retained files before unlinking anything.
/// By default it previews checkpoint cleanup only.
#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct ReclaimOptions {
    pub apply: bool,
    pub blobs: bool,
    /// Last examined blob name from the preceding pass.
    pub after_blob: Option<String>,
    /// Maximum number of additional active manifests to retire per pass.
    pub max_generations: usize,
    /// Maximum number of hash names considered in one pass.
    pub max_blobs: usize,
    /// Opt in to sizing consecutive blob pages by observed apply time.
    /// max_blobs remains a hard ceiling, including the first pass.
    pub blob_target_ms: Option<u32>,
    /// Average verification throughput target in MiB/s. None is unpaced.
    pub io_mib_per_sec: Option<u32>,
}
impl Default for ReclaimOptions {
    fn default() -> Self {
        Self {
            apply: false,
            blobs: false,
            after_blob: None,
            max_generations: BATCH,
            max_blobs: 128,
            blob_target_ms: None,
            io_mib_per_sec: None,
        }
    }
}
impl ReclaimOptions {
    fn validate(&self) -> Result<()> {
        if !(1..=BATCH).contains(&self.max_generations)
            || !(1..=1024).contains(&self.max_blobs)
            || self
                .blob_target_ms
                .is_some_and(|ms| !self.blobs || !(1..=1000).contains(&ms))
            || self
                .after_blob
                .as_ref()
                .is_some_and(|s| !self.blobs || !blob_sweep::valid_id(s))
            || self
                .io_mib_per_sec
                .is_some_and(|r| !(1..=4096).contains(&r))
        {
            fail!("invalid reclamation limits")
        }
        Ok(())
    }
}

#[derive(Default, Serialize)]
struct IoStats {
    verified_bytes: u64,
    segment_checks: u64,
    shared_checks_skipped: u64,
    summary_builds: u64,
    summary_hits: u64,
    summary_bytes: usize,
    summary_skipped_bytes: u64,
    summary_fallbacks: u64,
    wal_hits: u64,
    wal_verified_bytes: u64,
    wal_skipped_bytes: u64,
    wal_summary_bytes: usize,
    wal_frames: u64,
    wal_fallbacks: u64,
    directory_scans: u64,
    directory_hits: u64,
    directory_merged: u64,
    directory_overflows: u64,
    directory_entries: u64,
    directory_bytes: usize,
    directory_barriers: u64,
    directory_sync_us: u64,
    directory_max_sync_us: u64,
    throttle_us: u64,
}
struct Verify {
    pacer: Option<crate::maintenance::Pacer>,
    stats: IoStats,
    started: Instant,
    rate: Option<u32>,
    buf: Vec<u8>,
}
impl Verify {
    fn new(rate: Option<u32>) -> Self {
        Self {
            pacer: None,
            stats: IoStats::default(),
            started: Instant::now(),
            rate,
            buf: vec![0; checkpoint::CHUNK],
        }
    }
    fn account(&mut self, n: usize) {
        self.stats.verified_bytes += n as u64;
        if let Some(pacer) = &mut self.pacer {
            pacer.account(n);
        }
        if let Some(rate) = self.rate {
            let target = Duration::from_secs_f64(
                self.stats.verified_bytes as f64 / (u64::from(rate) << 20) as f64,
            );
            let delay = target.saturating_sub(self.started.elapsed());
            if delay >= Duration::from_millis(1) {
                let t = Instant::now();
                std::thread::sleep(delay);
                self.stats.throttle_us += t.elapsed().as_micros() as u64;
            }
        }
    }
    fn sync(&mut self, dir: &Path) -> Result<()> {
        let start = Instant::now();
        sync_dir(dir)?;
        let elapsed = start.elapsed().as_micros() as u64;
        self.stats.directory_sync_us += elapsed;
        self.stats.directory_max_sync_us = self.stats.directory_max_sync_us.max(elapsed);
        self.stats.directory_barriers += 1;
        Ok(())
    }
    fn checked_file(
        &mut self,
        path: &Path,
        digest: &str,
        mut sweep: Option<&mut Sweep>,
    ) -> Result<File> {
        let mut f = File::open(path)?;
        if let Some(b) = sweep.as_mut() {
            b.boundary();
        }
        let mut hash = Sha256::new();
        loop {
            let n = f.read(&mut self.buf)?;
            if n == 0 {
                break;
            }
            hash.update(&self.buf[..n]);
            if let Some(b) = sweep.as_mut() {
                b.mark(&self.buf[..n]);
            }
            self.account(n);
        }
        if hex::encode(hash.finalize()) != digest {
            fail!("file checksum mismatch during cleanup")
        }
        Ok(f)
    }
    fn retained(
        &mut self,
        path: &Path,
        name: &str,
        digest: &str,
        keep: &mut BTreeMap<String, String>,
        sweep: &mut Sweep,
    ) -> Result<File> {
        if let Some(known) = keep.get(name) {
            if known != digest {
                fail!("conflicting retained digests")
            }
            self.stats.shared_checks_skipped += 1;
            return Ok(File::open(path)?);
        }
        let stamp = if sweep.builder.is_some() {
            blob_refs::Stamp::read(&File::open(path)?)
        } else {
            None
        };
        let file = self.checked_file(path, digest, Some(sweep))?;
        if let Some(builder) = &mut sweep.builder
            && !stamp.is_some_and(|s| {
                blob_refs::Stamp::read(&file).as_ref() == Some(&s)
                    && builder.finish_segment(name, digest, s)
            })
        {
            sweep.builder = None;
        }
        self.stats.segment_checks += 1;
        keep.insert(name.to_owned(), digest.to_owned());
        Ok(file)
    }
}
struct Marker {
    seq: u64,
    stem: String,
    digest: String,
    format: String,
    bytes: u64,
}
fn marker_path(dir: &Path, seq: u64, retired: bool) -> PathBuf {
    dir.join(format!(
        "gen-{seq:020}.{}",
        if retired { "retired" } else { "active" }
    ))
}
fn regular(path: &Path) -> Result<Option<u64>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some(m.len())),
        Ok(_) => fail!("expected regular generation file"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn marker(dir: &Path, seq: u64, retired: bool, expected: Option<&str>) -> Result<Marker> {
    let path = marker_path(dir, seq, retired);
    let bytes = regular(&path)?
        .filter(|n| *n <= 256)
        .ok_or_else(|| invalid("missing or oversized manifest"))?;
    let text = fs::read_to_string(path)?;
    if expected.is_some_and(|e| e != text) {
        fail!("active generation changed")
    }
    let parts = text.split_whitespace().collect::<Vec<_>>();
    let [version, stem, hash] = parts.as_slice() else {
        fail!("invalid retirement manifest")
    };
    if !FORMATS.contains(version)
        || generation(stem)? != seq
        || hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        fail!("invalid generation identity")
    }
    Ok(Marker {
        seq,
        stem: stem.to_string(),
        digest: hash.to_string(),
        format: version.to_string(),
        bytes,
    })
}

#[derive(Deserialize)]
struct Identity {
    seq: u64,
}
#[derive(Deserialize)]
struct Dependencies {
    depth: u8,
    parents: BTreeMap<String, Parent>,
}
#[derive(Deserialize)]
struct Parent {
    digest: String,
    end: u64,
}

// Parse only the generation identity and direct dependency map. Avoid
// constructing duplicate row directories, change histories or indexes.
fn protect(
    dir: &Path,
    m: &Marker,
    keep: &mut BTreeMap<String, String>,
    io: &mut Verify,
    sweep: &mut Sweep,
) -> Result<()> {
    let path = dir.join(format!("{}.seg", m.stem));
    let bytes = regular(&path)?.ok_or_else(|| invalid("missing retained segment"))?;
    let mut f = io.retained(&path, &m.stem, &m.digest, keep, sweep)?;
    if !matches!(
        m.format.as_str(),
        "PC04"
            | "PC05"
            | "PC06"
            | "PC07"
            | "PC08"
            | "PC09"
            | "PC10"
            | "PC11"
            | "PC12"
            | "PC13"
            | "PC14"
            | "PC15"
            | "PC16"
            | "PC17"
            | "PC18"
    ) {
        fail!("reclamation requires two PC04 or newer checkpoints")
    }
    f.seek(SeekFrom::End(-12))?;
    let mut tail = [0; 12];
    f.read_exact(&mut tail)?;
    let len = u64::from_le_bytes(
        tail[..8]
            .try_into()
            .map_err(|_| invalid("catalog length"))?,
    );
    if &tail[8..] != m.format.as_bytes() || len > 256 << 20 || len > bytes.saturating_sub(12) {
        fail!("invalid retained segment")
    }
    f.seek(SeekFrom::Start(bytes - 12 - len))?;
    let (state, layout): (Identity, Dependencies) =
        serde_json::from_reader(BufReader::new(f.take(len)))?;
    if state.seq != m.seq
        || layout.depth > crate::pages::MAX_DEPTH
        || layout.parents.len() > layout.depth as usize
    {
        fail!("invalid retained layout")
    }
    for (stem, parent) in layout.parents {
        if generation(&stem)? >= m.seq {
            fail!("invalid retained dependency")
        }
        let path = dir.join(format!("{stem}.seg"));
        if regular(&path)?.is_none_or(|n| n < parent.end) {
            fail!("missing retained dependency")
        }
        io.retained(&path, &stem, &parent.digest, keep, sweep)?;
    }
    Ok(())
}

#[derive(Default)]
struct Continuation {
    segments: Option<Arc<blob_refs::Summaries>>,
    logs: [Option<wal_verify::Proof>; 2],
    directory: Option<blob_directory::Window>,
    hint: Option<BatchHint>,
}

// Only successful applies train the next page. A preview at the same
// cursor must not make its matching apply grow. Never trust a hint for
// liveness, authorization or detection of the end of the directory.
struct BatchHint {
    after: String,
    target: u32,
    rate: Option<u32>,
    limit: usize,
}

fn next_limit(current: usize, cap: usize, target_us: u64, elapsed: u64, sync: u64) -> usize {
    // Directory barriers have a fixed cost per batch. Estimate another
    // page of variable work separately. Don't shrink to one name just
    // because a slow device spent the whole budget in a single flush.
    let work = elapsed.saturating_sub(sync);
    if elapsed > target_us && work > target_us / 4 {
        current.div_ceil(2)
    } else if elapsed.saturating_add(work) <= target_us * 9 / 10 {
        (current * 2).min(cap)
    } else {
        current
    }
}
#[test]
fn adaptive_pages_charge_variable_work_separately_from_sync() {
    assert_eq!(next_limit(8, 24, 20000, 11500, 9500), 16);
    assert_eq!(next_limit(16, 24, 20000, 5000, 0), 24);
    assert_eq!(next_limit(16, 24, 20000, 20500, 20000), 16);
    assert_eq!(next_limit(15, 24, 20000, 25000, 8000), 8);
    assert_eq!(next_limit(1, 24, 20000, 25000, 0), 1);
}

pub(crate) struct Reclaim {
    pub pacer: Option<crate::maintenance::Pacer>,
    ticket: Option<wal_verify::Ticket>,
    head: Option<String>,
    bytes: u64,
    seq: u64,
    options: ReclaimOptions,
    sweep: Sweep,
}
impl Reclaim {
    pub fn capture(log: &mut Log, blobs: &Arc<Blobs>, options: ReclaimOptions) -> Result<Self> {
        if log.poisoned {
            return Err(Error::Unknown);
        }
        options.validate()?;
        Ok(Self {
            pacer: None,
            ticket: if options.blobs && blobs.limit > 0 {
                log.watch.capture(&log.wal, log.bytes)
            } else {
                None
            },
            head: log.head.clone(),
            bytes: log.bytes,
            seq: log.seq,
            sweep: Sweep::begin(blobs, options.blobs)?,
            options,
        })
    }
    pub fn run(
        mut self,
        dir: &Path,
        pinned: &BTreeSet<String>,
        authorize: impl Fn() -> Result<()>,
        after_mark: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        let sweep = &mut self.sweep;
        let mut io = Verify::new(self.options.io_mib_per_sec);
        io.pacer = self.pacer.take();
        let limit = self.options.max_generations;
        let apply = self.options.apply;
        let tracker = sweep.tracker.clone();
        let mut cache = tracker
            .continuation
            .lock()
            .map_err(|_| Error::Unknown)?
            .take()
            .unwrap_or_default();
        let cap = self.options.max_blobs;
        if let Some(target) = self.options.blob_target_ms {
            self.options.max_blobs = cache
                .hint
                .as_ref()
                .filter(|h| {
                    self.options.after_blob.as_ref() == Some(&h.after)
                        && h.target == target
                        && h.rate == self.options.io_mib_per_sec
                })
                .map_or(8, |h| h.limit)
                .min(cap);
        }
        if self.options.blobs {
            sweep.report.batch_limit = Some(self.options.max_blobs);
        }
        let blob_directory::Listing {
            mut roots,
            mut more,
            retired,
            window,
        } = blob_directory::Listing::read(
            dir,
            &self.options,
            sweep,
            cache.directory.take(),
            &mut io.stats,
        )?;
        let Some(latest) = roots.pop_last() else {
            if self.head.is_some() {
                fail!("active manifest missing")
            }
            sweep.defer("two checkpoints required");
            return Ok(empty(apply, sweep, io.stats));
        };
        let expected = self
            .head
            .as_deref()
            .ok_or_else(|| invalid("unexpected active manifest"))?;
        let current = marker(dir, latest, false, Some(expected))?;
        let Some(previous) = roots.pop_last() else {
            sweep.defer("two checkpoints required");
            return Ok(empty(apply, sweep, io.stats));
        };
        if more {
            sweep.defer("older recovery points");
        }
        if roots.is_empty() && retired.as_ref().is_some_and(Vec::is_empty) && !sweep.pending() {
            return Ok(empty(apply, sweep, io.stats));
        }
        let prior = marker(dir, previous, false, None)?;
        let mut keep = BTreeMap::new();
        // A cursor can reuse an earlier verified graph in this open store.
        // A cursor alone is never evidence that a file is unreferenced.
        let mut summaries = cache.segments.take();
        let continuation = sweep.pending() && roots.is_empty() && self.options.after_blob.is_some();
        let mut reused = false;
        if continuation && let Some(cache) = &summaries {
            reused = cache.restore(dir, [&current, &prior], &mut keep, sweep, &mut io.stats)?;
        }
        if !reused {
            summaries = None;
            let build = sweep.pending() && sweep.report.next_after.is_some();
            if build && tracker.limit > 0 {
                sweep.builder = Some(blob_refs::Builder::new(tracker.limit, &current, &prior));
            }
            protect(dir, &current, &mut keep, &mut io, sweep)?;
            protect(dir, &prior, &mut keep, &mut io, sweep)?;
            if let Some(builder) = sweep.builder.take() {
                summaries = Some(builder.finish(&mut io.stats));
            } else if build {
                io.stats.summary_fallbacks += 1;
            }
        }
        // Older active roots cannot depend on newer segments. Defer lower
        // retired files and all blob deletion while those roots remain.
        let floor = if more {
            *roots.first().ok_or(Error::Unknown)?
        } else {
            0
        };
        let mut plan = Removal::default();
        for &seq in &roots {
            let m = marker(dir, seq, false, None)?;
            if regular(&marker_path(dir, seq, true))?.is_some() {
                fail!("ambiguous retired generation")
            }
            plan.consider(dir, &m, true, &keep, pinned, &mut io)?;
        }
        let mut consider = |seq| -> Result<()> {
            if seq < floor || seq >= previous {
                return Ok(());
            }
            if regular(&marker_path(dir, seq, false))?.is_some() {
                fail!("generation remains active")
            }
            let m = marker(dir, seq, true, None)?;
            if plan.markers.len() >= limit
                && !keep.contains_key(&m.stem)
                && !pinned.contains(&m.stem)
            {
                more = true;
                return Ok(());
            }
            plan.consider(dir, &m, false, &keep, pinned, &mut io)
        };
        let retirement_pending =
            !roots.is_empty() || retired.as_ref().is_none_or(|ids| !ids.is_empty());
        if let Some(retired) = retired {
            for seq in retired {
                consider(seq)?;
            }
        } else {
            // Keep the exceptional backlog bounded even after interrupted jobs.
            let mut entries = 0;
            for entry in fs::read_dir(dir)? {
                entries += 1;
                if let Some(name) = entry?.file_name().to_str()
                    && let Some(seq) = blob_directory::retired_seq(name)?
                {
                    consider(seq)?;
                }
            }
            io.stats.directory_scans += 1;
            io.stats.directory_entries += entries;
        }
        // Even a resumed pass must verify all retained bytes before
        // completing a previously interrupted generation retirement.
        if reused && !plan.markers.is_empty() {
            for (name, digest) in &keep {
                io.checked_file(&dir.join(format!("{name}.seg")), digest, None)?;
                io.stats.segment_checks += 1;
            }
            io.stats.summary_skipped_bytes = 0;
        }
        let retain = sweep.report.next_after.is_some() || (!apply && continuation);
        let build = summaries.is_some() && retain;
        for (index, m) in [&current, &prior].into_iter().enumerate() {
            let check = wal_verify::LogCheck {
                head: (index == 0).then_some((self.bytes, self.seq)),
                ticket: if index == 0 {
                    self.ticket.as_ref()
                } else {
                    None
                },
                cut: latest,
                prior: cache.logs[index]
                    .take()
                    .filter(|_| reused && plan.markers.is_empty()),
                budget: if build {
                    tracker
                        .limit
                        .saturating_sub(io.stats.summary_bytes + io.stats.wal_summary_bytes)
                } else {
                    0
                },
            };
            cache.logs[index] = check.verify(dir, m, &mut io, sweep)?;
        }
        // Preflight the entire batch before changing visibility.
        // On interruption all removed pairs still have a retirement record
        // until their unlinks have crossed a directory barrier.
        let payloads = sweep.preflight(dir, &mut io)?;
        if apply && (!roots.is_empty() || !plan.markers.is_empty() || !payloads.is_empty()) {
            authorize()?;
            for &seq in &roots {
                let active = marker_path(dir, seq, false);
                let retired = marker_path(dir, seq, true);
                #[cfg(windows)]
                pulsedb_winfs::rename_new(&active, &retired)?;
                #[cfg(not(windows))]
                fs::rename(active, retired)?;
            }
            // Interrupted renames still need a barrier before any data
            // removal. Pure payload batches have no manifest transition.
            if retirement_pending {
                io.sync(dir)?;
            }
            after_mark()?;
            for path in &plan.data {
                authorize()?;
                fs::remove_file(path)?;
            }
            if !plan.markers.is_empty() {
                io.sync(dir)?;
                for path in &plan.markers {
                    authorize()?;
                    fs::remove_file(path)?;
                }
            }
        }
        sweep.finish(payloads, apply, &authorize)?;
        if apply && (!plan.markers.is_empty() || sweep.report.removed_bytes > 0) {
            #[cfg(test)]
            if tracker
                .exit_at_cleanup
                .load(std::sync::atomic::Ordering::Relaxed)
                == 1
            {
                std::process::exit(77);
            }
            io.sync(dir)?;
            #[cfg(test)]
            if tracker
                .exit_at_cleanup
                .load(std::sync::atomic::Ordering::Relaxed)
                == 2
            {
                std::process::exit(78);
            }
        }
        if sweep.report.deferred.is_none() && retain {
            if apply {
                cache.hint = None;
                if let (Some(target), Some(after)) =
                    (self.options.blob_target_ms, &sweep.report.next_after)
                {
                    let limit = next_limit(
                        self.options.max_blobs,
                        cap,
                        target as u64 * 1000,
                        io.started.elapsed().as_micros() as u64,
                        io.stats.directory_sync_us,
                    );
                    sweep.report.next_batch_limit = Some(limit);
                    cache.hint = Some(BatchHint {
                        after: after.clone(),
                        target,
                        rate: self.options.io_mib_per_sec,
                        limit,
                    });
                }
            }
            cache.segments = summaries;
            if plan.markers.is_empty() && !more {
                cache.directory = window.and_then(|w| w.refresh(dir, sweep));
            }
            *tracker.continuation.lock().map_err(|_| Error::Unknown)? = Some(cache);
        }
        let eligible = plan.bytes + sweep.report.eligible_bytes;
        Ok(
            json!({"applied":apply,"latest":latest,"previous":previous,"more":more,
            "retiring":roots.len(),"eligible_bytes":eligible,
            "eligible_files":plan.data.len()+plan.markers.len()+sweep.report.eligible_files as usize,
            "removed_bytes":if apply{eligible}else{0},
            "pinned_bytes":plan.pinned,"dependency_bytes":plan.dependencies,
            "blobs":sweep.report,"io":io.stats,"elapsed_us":io.started.elapsed().as_micros()}),
        )
    }
}
fn empty(apply: bool, sweep: &Sweep, stats: IoStats) -> Value {
    json!({"applied":apply,"more":false,"retiring":0,"eligible_bytes":0,"eligible_files":0,"removed_bytes":0,"pinned_bytes":0,"dependency_bytes":0,"blobs":sweep.report,"io":stats})
}

#[derive(Default)]
struct Removal {
    bytes: u64,
    pinned: u64,
    dependencies: u64,
    data: Vec<PathBuf>,
    markers: Vec<PathBuf>,
}
impl Removal {
    fn consider(
        &mut self,
        dir: &Path,
        m: &Marker,
        active: bool,
        keep: &BTreeMap<String, String>,
        pinned: &BTreeSet<String>,
        io: &mut Verify,
    ) -> Result<()> {
        let seg = dir.join(format!("{}.seg", m.stem));
        let wal = dir.join(format!("{}.wal", m.stem));
        let s = regular(&seg)?;
        let w = regular(&wal)?;
        if active && (s.is_none() || w.is_none()) {
            fail!("incomplete generation")
        }
        let total = m.bytes + s.unwrap_or(0) + w.unwrap_or(0);
        if let Some(digest) = keep.get(&m.stem) {
            if *digest != m.digest {
                fail!("inconsistent dependency digest")
            }
            self.dependencies += total;
            return Ok(());
        }
        if pinned.contains(&m.stem) {
            self.pinned += total;
            return Ok(());
        }
        if s.is_some() {
            io.checked_file(&seg, &m.digest, None)?;
            io.stats.segment_checks += 1;
            self.data.push(seg);
        }
        if w.is_some() {
            let mut magic = [0; 8];
            File::open(&wal)?.read_exact(&mut magic)?;
            if &magic != MAGIC {
                fail!("invalid retired WAL")
            }
            io.account(8);
            self.data.push(wal);
        }
        self.bytes += total;
        self.markers.push(marker_path(dir, m.seq, true));
        Ok(())
    }
}

// Called under the exclusive store lock only after successful writable replay.
// A retained segment can only depend on strictly older generations. Never
// infer ownership from a .seg or .wal filename alone. Remove the ticket last.
impl Log {
    pub(crate) fn clean_pending(&self) -> Result<()> {
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|x| x != "pending") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|x| x.to_str()) else {
                continue;
            };
            let Ok(seq) = generation(name) else { continue };
            // A no-clobber publication may link the new name before unlinking
            // the private one. Writable recovery has sealed the active name.
            // Only discard the matching ticket, never the active pair.
            if seq == self.cut
                && self.head.is_some()
                && matches!(regular(&path), Ok(Some(1..=256)))
                && let Ok(text) = fs::read_to_string(&path)
                && self.head.as_ref() == Some(&text)
                && text.split_whitespace().nth(1) == Some(name)
            {
                fs::remove_file(path)?;
                sync_dir(&self.dir)?;
                continue;
            }
            if seq <= self.cut
                || seq > self.seq
                || !matches!(regular(&path), Ok(Some(1..=256)))
                || [true, false]
                    .iter()
                    .any(|r| !matches!(regular(&marker_path(&self.dir, seq, *r)), Ok(None)))
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let mut fields = text.split(' ');
            let (Some(version), Some(stem), Some(hash), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if !FORMATS.contains(&version)
                || stem != name
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            let seg = path.with_extension("seg");
            let wal = path.with_extension("wal");
            let (Ok(segment), Ok(log)) = (regular(&seg), regular(&wal)) else {
                continue;
            };
            if segment.is_some() && checkpoint::checked_file(&seg, hash).is_err() {
                continue;
            }
            if log.is_some() {
                let mut magic = [0; 8];
                if File::open(&wal)
                    .and_then(|mut f| f.read_exact(&mut magic))
                    .is_err()
                    || &magic != MAGIC
                {
                    continue;
                }
                fs::remove_file(wal)?;
            }
            if segment.is_some() {
                fs::remove_file(seg)?;
            }
            sync_dir(&self.dir)?;
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

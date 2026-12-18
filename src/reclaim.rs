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
            io_mib_per_sec: None,
        }
    }
}
impl ReclaimOptions {
    fn validate(&self) -> Result<()> {
        if !(1..=BATCH).contains(&self.max_generations)
            || !(1..=1024).contains(&self.max_blobs)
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
    directory_barriers: u64,
    throttle_us: u64,
}
struct Verify {
    stats: IoStats,
    started: Instant,
    rate: Option<u32>,
    buf: Vec<u8>,
}
impl Verify {
    fn new(rate: Option<u32>) -> Self {
        Self {
            stats: IoStats::default(),
            started: Instant::now(),
            rate,
            buf: vec![0; checkpoint::CHUNK],
        }
    }
    fn account(&mut self, n: usize) {
        self.stats.verified_bytes += n as u64;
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
        sync_dir(dir)?;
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
    if !matches!(*version, "PC01" | "PC02" | "PC03" | "PC04")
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
    if m.format != "PC04" {
        fail!("reclamation requires two PC04 checkpoints")
    }
    f.seek(SeekFrom::End(-12))?;
    let mut tail = [0; 12];
    f.read_exact(&mut tail)?;
    let len = u64::from_le_bytes(
        tail[..8]
            .try_into()
            .map_err(|_| invalid("catalog length"))?,
    );
    if &tail[8..] != b"PC04" || len > 256 << 20 || len > bytes.saturating_sub(12) {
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

// The active WAL can grow during verification. Read exactly the captured
// prefix. Verify the prior generation up to its own recorded file length.
fn verify_log(
    dir: &Path,
    m: &Marker,
    head: Option<(u64, u64)>,
    cut: u64,
    io: &mut Verify,
    sweep: &mut Sweep,
) -> Result<()> {
    let path = dir.join(format!("{}.wal", m.stem));
    let len = regular(&path)?.ok_or_else(|| invalid("missing retained WAL"))?;
    let limit = head.map_or(len, |h| h.0);
    if limit < 8 || limit > len {
        fail!("truncated retained WAL")
    }
    let mut reader = BufReader::new(File::open(path)?.take(limit));
    let mut magic = [0; 8];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        fail!("invalid retained WAL")
    }
    let mut remaining = limit - 8;
    let mut seq = m.seq;
    io.account(8);
    while remaining > 0 {
        let mut h = [0; 20];
        reader.read_exact(&mut h)?;
        let size = number(&h[4..8])? as usize;
        seq = seq
            .checked_add(1)
            .ok_or_else(|| invalid("sequence overflow"))?;
        if &h[..4] != b"TX01"
            || number(&h[16..])? != crc32fast::hash(&h[..16])
            || h[8..16] != seq.to_le_bytes()
            || size > MAX
            || remaining < size as u64 + 28
        {
            fail!("invalid retained WAL frame")
        }
        sweep.boundary();
        io.account(28);
        let mut left = size;
        let mut crc = crc32fast::Hasher::new();
        while left > 0 {
            let n = left.min(io.buf.len());
            reader.read_exact(&mut io.buf[..n])?;
            crc.update(&io.buf[..n]);
            sweep.mark(&io.buf[..n]);
            io.account(n);
            left -= n;
        }
        let mut tail = [0; 8];
        reader.read_exact(&mut tail)?;
        if &tail[4..] != b"DONE" || number(&tail[..4])? != crc.finalize() {
            fail!("retained WAL checksum mismatch")
        }
        remaining -= size as u64 + 28;
    }
    if head.is_some_and(|h| h.1 != seq) || seq < cut {
        fail!("retained WAL sequence mismatch")
    }
    Ok(())
}

pub(crate) struct Reclaim {
    head: Option<String>,
    bytes: u64,
    seq: u64,
    options: ReclaimOptions,
    sweep: Sweep,
}
impl Reclaim {
    pub fn capture(log: &Log, blobs: &Arc<Blobs>, options: ReclaimOptions) -> Result<Self> {
        if log.poisoned {
            return Err(Error::Unknown);
        }
        options.validate()?;
        Ok(Self {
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
        let limit = self.options.max_generations;
        let apply = self.options.apply;
        let mut roots = BTreeSet::new();
        let mut more = false;
        let mut retired = false;
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            sweep.candidate(name, &self.options);
            if name.starts_with("gen-") && name.ends_with(".retired") {
                retired = true;
            }
            let Some(id) = name
                .strip_prefix("gen-")
                .and_then(|v| v.strip_suffix(".active"))
            else {
                continue;
            };
            if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
                fail!("invalid manifest name")
            }
            roots.insert(
                id.parse::<u64>()
                    .map_err(|_| invalid("manifest sequence"))?,
            );
            if roots.len() > limit + 2 {
                roots.pop_first();
                more = true;
            }
        }
        let Some(latest) = roots.pop_last() else {
            if self.head.is_some() {
                fail!("active manifest missing")
            }
            sweep.defer("two checkpoints required");
            return Ok(empty(apply, sweep));
        };
        let expected = self
            .head
            .as_deref()
            .ok_or_else(|| invalid("unexpected active manifest"))?;
        let current = marker(dir, latest, false, Some(expected))?;
        let Some(previous) = roots.pop_last() else {
            sweep.defer("two checkpoints required");
            return Ok(empty(apply, sweep));
        };
        if more {
            sweep.defer("older recovery points");
        }
        if roots.is_empty() && !retired && !sweep.pending() {
            return Ok(empty(apply, sweep));
        }
        let prior = marker(dir, previous, false, None)?;
        let mut keep = BTreeMap::new();
        // A cursor can reuse an earlier verified graph in this open store.
        // A cursor alone is never evidence that a file is unreferenced.
        let tracker = sweep.tracker.clone();
        let mut summaries = tracker.summaries.lock().map_err(|_| Error::Unknown)?.take();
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
        verify_log(
            dir,
            &current,
            Some((self.bytes, self.seq)),
            latest,
            &mut io,
            sweep,
        )?;
        verify_log(dir, &prior, None, latest, &mut io, sweep)?;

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
        if retired {
            for entry in fs::read_dir(dir)? {
                let name = entry?.file_name();
                let Some(id) = name
                    .to_str()
                    .and_then(|s| s.strip_prefix("gen-"))
                    .and_then(|s| s.strip_suffix(".retired"))
                else {
                    continue;
                };
                if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let seq = id
                    .parse::<u64>()
                    .map_err(|_| invalid("retirement sequence"))?;
                if seq < floor || seq >= previous {
                    continue;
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
                    continue;
                }
                plan.consider(dir, &m, false, &keep, pinned, &mut io)?;
            }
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
        // Preflight the entire batch before changing visibility.
        // On interruption all removed pairs still have a retirement record
        // until their unlinks have crossed a directory barrier.
        let payloads = sweep.preflight(dir, &mut io)?;
        if apply && (!roots.is_empty() || !plan.markers.is_empty() || !payloads.is_empty()) {
            authorize()?;
            for &seq in &roots {
                fs::rename(marker_path(dir, seq, false), marker_path(dir, seq, true))?;
            }
            io.sync(dir)?;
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
            io.sync(dir)?;
        }
        if sweep.report.deferred.is_none() && (!apply || sweep.report.next_after.is_some()) {
            *tracker.summaries.lock().map_err(|_| Error::Unknown)? = summaries;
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
fn empty(apply: bool, sweep: &Sweep) -> Value {
    json!({"applied":apply,"more":false,"retiring":0,"eligible_bytes":0,"eligible_files":0,"removed_bytes":0,"pinned_bytes":0,"dependency_bytes":0,"blobs":sweep.report,"io":IoStats::default()})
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

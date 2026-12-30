//! A generation is visible only after the durable manifest is published.
//! The caller serializes checkpoint jobs, not foreground commits.
use super::*;
use crate::maintenance::Pacer;
use crate::{
    model::State,
    pages::{self, Directory, Layout, PageStats},
    pool::Pool,
};
use std::io::{BufReader, BufWriter};
use std::sync::Arc;
#[cfg(any(test, not(windows)))]
use tempfile::NamedTempFile;
use tempfile::TempPath;

pub(crate) const CHUNK: usize = 128 << 10;
const LIMIT: u64 = 256 << 20;

// Start draining dirty pages while the next blocks are encoded. A busy
// flusher skips requests. The final mandatory sync still covers all bytes.
#[cfg(windows)]
struct Preflush {
    tx: Option<std::sync::mpsc::SyncSender<()>>,
    worker: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}
#[cfg(windows)]
impl Preflush {
    fn start(path: &Path) -> std::io::Result<Self> {
        // A cloned Windows handle would share the writer's synchronous
        // file object, serializing writes behind every opportunistic flush.
        let handle = OpenOptions::new().write(true).open(path)?;
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let worker = std::thread::Builder::new().spawn(move || {
            for () in rx {
                handle.sync_all()?;
            }
            Ok(())
        })?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
        })
    }
    fn finish(&mut self) -> std::io::Result<()> {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| std::io::Error::other("segment preflush failed"))??;
        }
        Ok(())
    }
}
#[cfg(windows)]
impl Drop for Preflush {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

// Stream the first element of the existing [state, layout] JSON tuple in
// parallel with page encoding. The consumer hashes and writes every byte
// in order. Never queue more than 100 MiB, even for an oversized catalog.
struct Blocks(std::sync::mpsc::SyncSender<Vec<u8>>);
impl Write for Blocks {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let n = data.len().min(1 << 20);
        self.0
            .send(data[..n].to_vec())
            .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn encode_pages_and_state<W: Write>(
    view: &mut State,
    out: &mut W,
    incremental: bool,
    compact: bool,
) -> Result<pages::Plan> {
    fn upgrade(view: &mut State) -> Result<u64> {
        let ranks = Instant::now();
        // Upgrade existing stores off the writer path at their next checkpoint.
        for table in view.tables.values_mut() {
            if table.composites.values().any(|i| !i.compact) {
                for index in Arc::make_mut(table).composites.values_mut() {
                    index.compact_fences()?;
                }
            }
            if table.rows.len() >= crate::rank::START
                && table.secondary_ranks.len() < table.idx.len()
            {
                Arc::make_mut(table).build_secondary_ranks(&view.pool.metadata)?;
            }
            if table.rank.is_none() && table.rows.len() >= crate::rank::START {
                Arc::make_mut(table).build_rank(&view.pool.metadata)?;
            }
        }
        let rank_us = ranks.elapsed().as_micros() as u64;

        Ok(rank_us)
    }
    let start = Instant::now();
    if view.events.len() < 100_000
        || view.pool.memory.is_some()
        || view.pool.metadata.ceiling() != u64::MAX
    {
        let mut plan = pages::write_pages(view, out, incremental, compact)?;
        plan.stats.encode_pages_us = start.elapsed().as_micros() as u64;
        plan.stats.rank_us = upgrade(view)?;
        out.write_all(b"[")?;
        serde_json::to_writer(out, view)?;
        return Ok(plan);
    }
    // Page generation must see the old composite encoding. Upgrading
    // the catalog changes the fence format, not the source page keys.
    let source = view.clone();
    let rank_us = upgrade(view)?;
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::sync_channel(96);
        let catalog = std::thread::Builder::new().spawn_scoped(scope, move || -> Result<()> {
            let mut chunks = BufWriter::with_capacity(1 << 20, Blocks(tx));
            serde_json::to_writer(&mut chunks, view)?;
            chunks.flush()?;
            Ok(())
        })?;
        let (pages_tx, pages_rx) = std::sync::mpsc::sync_channel(4);
        let pages = std::thread::Builder::new().spawn_scoped(scope, move || -> Result<_> {
            let mut chunks = BufWriter::with_capacity(1 << 20, Blocks(pages_tx));
            let plan = pages::write_pages(&source, &mut chunks, incremental, compact)?;
            chunks.flush()?;
            Ok(plan)
        })?;
        // Closing either receiver releases a blocked producer on error.
        for chunk in pages_rx {
            out.write_all(&chunk)?;
        }
        let mut plan = pages.join().map_err(|_| Error::Unknown)??;
        plan.stats.rank_us = rank_us;
        plan.stats.encode_pages_us = (start.elapsed().as_micros() as u64).saturating_sub(rank_us);
        out.write_all(b"[")?;
        for chunk in rx {
            out.write_all(&chunk)?;
        }
        catalog.join().map_err(|_| Error::Unknown)??;
        Ok(plan)
    })
}

// Buffer outside the checksum adapter so the digest sees large chunks.
struct Segment<T> {
    #[cfg(windows)]
    preflush: Option<Preflush>,
    pacer: Option<Pacer>,
    file: T,
    hash: Sha256,
    bytes: u64,
}
impl<T> Segment<T> {
    fn new(file: T, pacer: Option<Pacer>) -> Self {
        Self {
            pacer,
            file,
            #[cfg(windows)]
            preflush: None,
            hash: Sha256::new(),
            bytes: 0,
        }
    }
    fn account(&mut self, data: &[u8]) {
        #[cfg(windows)]
        if let Some(tx) = self.preflush.as_ref().and_then(|f| f.tx.as_ref())
            && (self.bytes >> 24) != ((self.bytes + data.len() as u64) >> 24)
        {
            let _ = tx.try_send(());
        }
        self.bytes += data.len() as u64;
        self.hash.update(data);
        if let Some(pacer) = &mut self.pacer {
            pacer.account(data.len());
        }
    }
}
impl<W: Write> Write for Segment<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(data)?;
        self.account(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
// Keep a fast slice decoder for small catalogs. Large catalogs and legacy
// snapshots use the bounded reader. Neither path buffers the row region.
fn decode<T: serde::de::DeserializeOwned>(file: &mut File, len: u64) -> Result<T> {
    if len > LIMIT {
        fail!("checkpoint catalog exceeds 256 MiB")
    }
    if len <= 32 << 20 {
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    } else {
        Ok(serde_json::from_reader(BufReader::with_capacity(
            CHUNK,
            file.take(len),
        ))?)
    }
}

pub(super) fn checked_file(path: &Path, expected: &str) -> Result<File> {
    let mut file = File::open(path)?;
    // Preserve fail-closed open on corruption anywhere in a committed file.
    let mut hash = Sha256::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
    }
    if hex::encode(hash.finalize()) != expected {
        fail!("checkpoint checksum mismatch")
    }
    Ok(file)
}

pub(super) fn read_segment(
    path: &Path,
    expected: &str,
    version: &str,
    pool: Arc<Pool>,
) -> Result<State> {
    let mut file = checked_file(path, expected)?;
    let len = file.metadata()?.len();
    if !matches!(
        version,
        "PC03"
            | "PC04"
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
        file.rewind()?;
        let mut state: State = decode(&mut file, len)?;
        state.pool = pool;
        for table in state.tables.values_mut() {
            let table = Arc::make_mut(table);
            table.import_indexes(state.seq, &state.pool)?;
            let old = table
                .legacy_rows
                .take()
                .ok_or_else(|| crate::model::invalid("missing legacy rows"))?;
            for (k, r) in old {
                table.rows.put(&k, false, Some(r), state.seq, &state.pool)?;
            }
        }
        return Ok(state);
    }
    if len < 12 {
        fail!("missing checkpoint trailer")
    }
    file.seek(SeekFrom::End(-12))?;
    let mut trailer = [0; 12];
    file.read_exact(&mut trailer)?;
    let size = u64::from_le_bytes(trailer[..8].try_into().unwrap());
    if &trailer[8..] != version.as_bytes() || size > len - 12 {
        fail!("bad checkpoint trailer")
    }
    let start = len - 12 - size;
    file.seek(SeekFrom::Start(start))?;
    let legacy = version == "PC03";
    let (mut state, layout): (State, Layout) = if legacy {
        let (state, rows): (State, Directory) =
            pages::decode_directory(&pool, || decode(&mut file, size))?;
        (
            state,
            Layout {
                rows,
                ..Default::default()
            },
        )
    } else {
        pages::decode_directory(&pool, || decode(&mut file, size))?
    };
    if (version == "PC18") == state.views.is_empty() {
        fail!("view catalog version mismatch")
    }
    let version = match (version, layout.catalog.as_deref()) {
        (
            "PC16" | "PC17" | "PC18",
            Some(
                v @ ("PC04" | "PC05" | "PC06" | "PC07" | "PC08" | "PC09" | "PC10" | "PC11" | "PC12"
                | "PC13" | "PC14" | "PC15"),
            ),
        ) => v,
        ("PC16" | "PC17" | "PC18", _) | (_, Some(_)) => fail!("split catalog mismatch"),
        (v, None) => v,
    };
    if (version == "PC15") == state.jobs.is_empty()
        || state.jobs.len() > 16
        || version != "PC15" && (version == "PC14") != state.rules_enabled()
        || version != "PC15" && matches!(version, "PC13" | "PC14" | "PC15") != state.extended()
        || version != "PC15"
            && matches!(version, "PC12" | "PC13" | "PC14" | "PC15") != state.ddl.is_some()
        || !matches!(version, "PC12" | "PC13" | "PC14" | "PC15")
            && (version == "PC11") != state.export.is_some()
        || !matches!(version, "PC11" | "PC12" | "PC13" | "PC14" | "PC15")
            && (version == "PC10") != (state.audit_limits.is_some() || state.scoped_hooks)
        || state.scoped_hooks && state.policy.is_none()
        || !matches!(version, "PC10" | "PC11" | "PC12" | "PC13" | "PC14" | "PC15")
            && (version == "PC09") != state.policy.is_some()
    {
        fail!("policy catalog version mismatch")
    }
    if !matches!(
        version,
        "PC09" | "PC10" | "PC11" | "PC12" | "PC13" | "PC14" | "PC15"
    ) && ((version == "PC08") != state.delivery_policy.is_some()
        || version != "PC08"
            && ((version == "PC07") != state.worker_hooks
                || matches!(version, "PC06" | "PC07")
                    != state.hooks.values().any(|h| h.get("revision").is_some())))
    {
        fail!("webhook catalog version mismatch")
    }
    if !matches!(
        version,
        "PC06" | "PC07" | "PC08" | "PC09" | "PC10" | "PC11" | "PC12" | "PC13" | "PC14" | "PC15"
    ) && (version == "PC05") == state.procedures.is_empty()
    {
        fail!("procedure catalog version mismatch")
    }
    if layout.depth > pages::MAX_DEPTH || layout.parents.len() > layout.depth as usize {
        fail!("invalid segment dependencies")
    }
    let current = path
        .file_stem()
        .and_then(|v| v.to_str())
        .ok_or_else(|| crate::model::invalid("invalid generation"))?;
    let mut files = std::collections::BTreeMap::new();
    for (name, parent) in &layout.parents {
        let seq = super::generation(name)?;
        if seq >= state.seq {
            fail!("invalid parent sequence")
        }
        let previous = checked_file(&path.with_file_name(format!("{name}.seg")), &parent.digest)?;
        files.insert(
            name.clone(),
            pages::Segment::open(
                previous,
                pool.clone(),
                seq,
                parent.digest.clone(),
                parent.end,
            )?,
        );
    }
    files.insert(
        current.into(),
        pages::Segment::open(file, pool.clone(), state.seq, expected.into(), start)?,
    );
    state.pool = pool;
    pages::attach(&mut state, current, files, layout, legacy)?;
    Ok(state)
}

#[derive(Default, Serialize, Clone)]
pub(crate) struct CheckpointStats {
    pub pages: PageStats,
    pub seq: u64,
    pub published_seq: u64,
    pub elapsed_ns: u64,
    pub lock_ns: u64,
    pub segment_bytes: u64,
    pub copied_bytes: u64,
    pub final_copy_bytes: u64,
    pub mirrored_commits: u64,
    pub handoff_wait_us: u64,
    pub cut_wait_us: u64,
    pub copy_wait_us: u64,
    pub catchup_wait_us: u64,
}

pub(crate) struct Published {
    wal: File,
    head: String,
    cut: u64,
    pages: PageStats,
}
impl Published {
    pub fn activate(self, log: &mut Log, latest: u64) -> Result<PageStats> {
        log.activate(self.wal, latest).map_err(|_| Error::Unknown)?;
        log.cut = self.cut;
        log.head = Some(self.head);
        log.poisoned = false;
        Ok(self.pages)
    }
}

pub(crate) struct Checkpoint {
    head: String,
    pub pages: PageStats,
    pub view: State,
    seq: u64,
    wal: File,
    staged: [TempPath; 2],
    #[cfg(not(windows))]
    manifest: NamedTempFile,
    #[cfg(windows)]
    manifest: (File, TempPath),
    pub segment_bytes: u64,
    #[cfg(test)]
    pub disk_full: bool,
    #[cfg(test)]
    fault: Option<Fault>,
}
impl Checkpoint {
    pub fn stage(dir: &Path, s: &State, pacer: Option<Pacer>, compact: bool) -> Result<Self> {
        Self::prepare(dir, s, true, pacer, compact)
    }
    fn prepare(
        dir: &Path,
        s: &State,
        incremental: bool,
        pacer: Option<Pacer>,
        compact: bool,
    ) -> Result<Self> {
        let prefix = format!("gen-{:020}-{:016x}", s.seq, rand::random::<u64>());
        // A segment is unreachable until the manifest is published. Like
        // the continuation WAL it can use its unique final name immediately.
        let segment_path = dir.join(format!("{prefix}.seg"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&segment_path)?;
        let segment_guard = TempPath::try_from_path(segment_path)?;
        let mut segment = Segment::new(&mut file, pacer);
        #[cfg(windows)]
        if s.events.len() >= 100_000 && segment.pacer.is_none() {
            segment.preflush = Some(Preflush::start(&segment_guard)?);
        }
        // Coalesce small index pages and the catalog before hashing and I/O.
        let _buffer = s.pool.transient.transient(CHUNK)?;
        let mut buffered = BufWriter::with_capacity(CHUNK, &mut segment);
        let mut view = s.clone();
        for table in view.tables.values_mut() {
            if table.rows.len() >= crate::rank::START
                && (table.schema.pk.contains(',') || table.idx.keys().any(|c| c.contains(',')))
            {
                Arc::make_mut(table).build_composites(s.seq, &s.pool, None)?;
            }
        }

        let encode = Instant::now();
        let mut plan = encode_pages_and_state(&mut view, &mut buffered, incremental, compact)?;
        // An open handle may outlive its directory entry. Never knowingly
        // publish references to absent or truncated files. Reopen checks
        // full digests, including same-length damage.
        for (name, source) in &plan.files {
            if fs::metadata(dir.join(format!("{name}.seg")))?.len() != source.file_bytes {
                fail!("changed segment length")
            }
        }
        let offset = plan.offset;
        // Old readers must not reinterpret a managed hook as a legacy insert.
        let version = if !s.jobs.is_empty() {
            "PC15"
        } else if s.rules_enabled() {
            "PC14"
        } else if s.extended() {
            "PC13"
        } else if s.ddl.is_some() {
            "PC12"
        } else if s.export.is_some() {
            "PC11"
        } else if s.audit_limits.is_some() || s.scoped_hooks {
            "PC10"
        } else if s.policy.is_some() {
            "PC09"
        } else if s.delivery_policy.is_some() {
            "PC08"
        } else if s.worker_hooks {
            "PC07"
        } else if s.hooks.values().any(|h| h.get("revision").is_some()) {
            "PC06"
        } else if s.procedures.is_empty() {
            "PC04"
        } else {
            "PC05"
        };
        let version = if plan.split || !s.views.is_empty() {
            plan.layout.catalog = Some(version.to_owned());
            if s.views.is_empty() { "PC17" } else { "PC18" }
        } else {
            version
        };
        if !FORMATS.contains(&version) {
            fail!("unsupported checkpoint writer")
        }
        buffered.write_all(b",")?;
        serde_json::to_writer(&mut buffered, &plan.layout)?;
        buffered.write_all(b"]")?;
        buffered.flush()?;
        drop(buffered);
        plan.stats.encode_catalog_us = (encode.elapsed().as_micros() as u64)
            .saturating_sub(plan.stats.encode_pages_us + plan.stats.rank_us);
        let size = segment.bytes - offset;
        if size > LIMIT {
            fail!("checkpoint catalog exceeds 256 MiB")
        }
        segment.write_all(&size.to_le_bytes())?;
        segment.write_all(version.as_bytes())?;
        let segment_bytes = segment.bytes;
        #[cfg(windows)]
        if let Some(mut pending) = segment.preflush.take() {
            pending.finish()?;
        }
        let digest = hex::encode(segment.hash.finalize());
        // Both files remain private until their syncs succeed. The manifest
        // name is published only after the continuation and directory barrier.
        // Give the already-synced private manifest a recoverable identity.
        let mut manifest = tempfile::Builder::new()
            .prefix(&prefix)
            .rand_bytes(0)
            .suffix(".pending")
            .tempfile_in(dir)?;
        let head = format!("{version} {prefix} {digest}");
        manifest.write_all(head.as_bytes())?;
        // Clear the Windows temporary attribute before the private sync,
        // outside the writer gate. Keep cleanup armed until the move.
        #[cfg(windows)]
        let manifest = {
            let (handle, name) = manifest.keep().map_err(|e| e.error)?;
            (handle, TempPath::try_from_path(name)?)
        };
        let started = Instant::now();
        std::thread::scope(|scope| -> Result<()> {
            #[cfg(not(windows))]
            let file = manifest.as_file();
            #[cfg(windows)]
            let file = &manifest.0;
            let worker =
                std::thread::Builder::new().spawn_scoped(scope, move || file.sync_all())?;
            let result = segment.file.sync_all();
            worker.join().map_err(|_| Error::Unknown)??;
            result?;
            Ok(())
        })?;
        plan.stats.file_sync_us = started.elapsed().as_micros() as u64;
        drop(file);
        plan.files.insert(
            prefix.clone(),
            pages::Segment::open(
                File::open(&segment_guard)?,
                s.pool.clone(),
                s.seq,
                digest.clone(),
                offset,
            )?,
        );
        pages::attach(&mut view, &prefix, plan.files, plan.layout, false)?;
        let path = dir.join(format!("{prefix}.wal"));
        let mut wal = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let wal_guard = TempPath::try_from_path(path)?;
        wal.write_all(MAGIC)?;
        Ok(Self {
            head,
            pages: plan.stats,
            seq: s.seq,
            view,
            wal,
            staged: [segment_guard, wal_guard],
            manifest,
            segment_bytes,
            #[cfg(test)]
            disk_full: false,
            #[cfg(test)]
            fault: None,
        })
    }
    pub fn append(&mut self, data: &[u8]) -> Result<()> {
        #[cfg(test)]
        if self.disk_full && !data.is_empty() {
            self.wal.write_all(&data[..data.len() / 2])?;
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        }
        self.wal.write_all(data)?;
        Ok(())
    }
    pub fn sync_files(&mut self, dir: &Path) -> Result<()> {
        let sync_names = || {
            if self.pages.staged_payloads > 0 {
                self.view.pool.blobs.sync(dir)
            } else {
                sync_dir(dir)
            }
        };
        let wal = &self.wal;
        // WAL first lets the filesystem commit its creation metadata
        // before we request the containing directory barrier.
        #[cfg(not(windows))]
        let (file_us, dir_us) = {
            let t = Instant::now();
            wal.sync_all()?;
            let file_us = t.elapsed().as_micros() as u64;
            let t = Instant::now();
            sync_names()?;
            (file_us, t.elapsed().as_micros() as u64)
        };
        #[cfg(windows)]
        let (file_us, dir_us) = std::thread::scope(|scope| -> Result<_> {
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                let t = Instant::now();
                wal.sync_all().map(|_| t.elapsed().as_micros() as u64)
            })?;
            let t = Instant::now();
            let result = sync_names();
            let dir_us = t.elapsed().as_micros() as u64;
            let file_us = worker.join().map_err(|_| Error::Unknown)??;
            result?;
            Ok((file_us, dir_us))
        })?;
        self.pages.initial_wal_us = file_us;
        self.pages.initial_dir_us = dir_us;
        Ok(())
    }
    pub fn sync_wal(&self) -> Result<()> {
        // Persist data and length on subsequent appends. The initial
        // file creation still receives a full sync and directory barrier.
        self.wal.sync_data()?;
        Ok(())
    }
    pub fn install(mut self, log: &mut Log, latest: u64) -> Result<PageStats> {
        if log.readonly || log.poisoned {
            return Err(Error::Unknown);
        }
        self.protect(log);
        log.poisoned = true;
        self.publish(&log.dir)?.activate(log, latest)
    }
    fn protect(&mut self, _log: &Log) {
        #[cfg(test)]
        {
            self.fault = _log.fault.clone();
        }
        #[cfg(windows)]
        self.manifest.1.disable_cleanup(true);
        #[cfg(not(windows))]
        self.manifest.disable_cleanup(true);
        for file in &mut self.staged {
            file.disable_cleanup(true);
        }
    }
    pub fn mirror(&mut self, log: &mut Log) -> Result<()> {
        if log.readonly || log.poisoned || log.mirror.is_some() {
            return Err(Error::Unknown);
        }
        // The clone shares the continuation cursor. From here on only
        // Log::append writes it, serialized by the normal writer mutex.
        log.mirror = Some(self.wal.try_clone()?);
        self.protect(log);
        Ok(())
    }
    pub fn publish(mut self, dir: &Path) -> Result<Published> {
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::BeforeManifest)) {
            return Err(Error::Unknown);
        }
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::ExitBeforeManifest)) {
            std::process::exit(86);
        }
        let marker = dir.join(format!("gen-{:020}.active", self.seq));
        let started = Instant::now();
        #[cfg(not(windows))]
        publish_file(self.manifest, &marker).map_err(|_| Error::Unknown)?;
        #[cfg(windows)]
        {
            pulsedb_winfs::rename_new(&self.manifest.1, &marker).map_err(|_| Error::Unknown)?;
            self.manifest.1.disable_cleanup(true);
        }
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::ExitAfterRename)) {
            std::process::exit(88);
        }
        self.pages.manifest_move_us = started.elapsed().as_micros() as u64;
        let directory = dir;
        // Force a real barrier error after publication. The marker is a file.
        #[cfg(test)]
        let failed = marker.join("invalid");
        #[cfg(test)]
        let directory = if matches!(self.fault, Some(Fault::ManifestDirectory)) {
            &failed
        } else {
            directory
        };
        // The manifest contents are durable before the write-through move.
        // Wait for both post-move flushes before activating the new WAL.
        #[cfg(windows)]
        {
            let handle = &self.manifest.0;
            let (file_us, dir_us) = std::thread::scope(|scope| -> Result<_> {
                let worker = std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let t = Instant::now();
                        handle.sync_all().map(|_| t.elapsed().as_micros() as u64)
                    })
                    .map_err(|_| Error::Unknown)?;
                let t = Instant::now();
                let result = sync_dir(directory);
                let dir_us = t.elapsed().as_micros() as u64;
                let file_us = worker
                    .join()
                    .map_err(|_| Error::Unknown)?
                    .map_err(|_| Error::Unknown)?;
                result.map_err(|_| Error::Unknown)?;
                Ok((file_us, dir_us))
            })?;
            self.pages.manifest_flush_us = file_us;
            self.pages.manifest_dir_us = dir_us;
        }
        #[cfg(not(windows))]
        {
            let t = Instant::now();
            sync_dir(directory).map_err(|_| Error::Unknown)?;
            self.pages.manifest_dir_us = t.elapsed().as_micros() as u64;
        }
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::AfterManifest)) {
            return Err(Error::Unknown);
        }
        #[cfg(test)]
        if matches!(self.fault, Some(Fault::ExitAfterManifest)) {
            std::process::exit(87);
        }
        Ok(Published {
            wal: self.wal,
            cut: self.seq,
            head: self.head,
            pages: self.pages,
        })
    }
}

impl Log {
    // The Windows lock on the original WAL excludes a second read handle.
    // Use the writer's file cursor under the log mutex and restore its append
    // position on every exit. A failed restore requires reopening the log.
    pub fn read_committed(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if self.poisoned || offset > self.bytes {
            return Err(Error::Unknown);
        }
        let len = (self.bytes - offset).min(buf.len() as u64) as usize;
        if len > 0 {
            let result = self
                .wal
                .seek(SeekFrom::Start(offset))
                .and_then(|_| self.wal.read_exact(&mut buf[..len]));
            if self.wal.seek(SeekFrom::Start(self.bytes)).is_err() {
                self.poisoned = true;
                return Err(Error::Unknown);
            }
            result?;
        }
        Ok(len)
    }
    // Backups have an empty destination log and no concurrent writers.
    pub fn checkpoint(&mut self, state: &State) -> Result<()> {
        if self.readonly || self.poisoned || self.seq != 0 {
            return Err(Error::Unknown);
        }
        let mut stage = Checkpoint::prepare(&self.dir, state, false, None, false)?;
        stage.sync_files(&self.dir)?;
        stage.install(self, state.seq).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PageOptions,
        model::{Schema, Table},
    };
    use serde_json::json;
    #[test]
    fn parallel_catalog_matches_tuple_bytes_and_reports_output_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pw = "local test checkpoint phrase";
        let db = crate::Database::create(dir.path().join("store"), pw)?;
        let mut session = db.login("admin", pw)?;
        session.sql("create database d", serde_json::Value::Null)?;
        session.sql(
            "create table d.t(id bigint primary key,site int not null,score bigint not null)",
            serde_json::Value::Null,
        )?;
        session.sql(
            "create index ix on d.t(site,score)",
            serde_json::Value::Null,
        )?;
        for batch in 0..5 {
            let rows = (0..1000)
                .map(|i| {
                    let id = batch * 1000 + i;
                    json!([id, id % 3, id - 2500])
                })
                .collect::<Vec<_>>();
            session.sql(
                "bulk insert into d.t(id,site,score) values @rows",
                json!({"rows":rows}),
            )?;
        }
        let mut state = (*db.snapshot()).clone();
        let table = Arc::make_mut(state.tables.get_mut("d.t").unwrap());
        for (c, index) in &mut table.composites {
            index.make_legacy(&table.idx[c], state.seq, &state.pool)?;
        }
        let event = Arc::new(crate::model::RowEvent {
            tenant: Some("Rīga".into()),
            id: "8-1".into(),
            key: json!("a\"b"),
            operation: "insert".into(),
            seq: 8,
            table: "d.t".into(),
        });
        state.events = std::iter::repeat_n(event, 100_000).collect();
        let mut expected = Vec::new();
        let serial = pages::write_pages(&state, &mut expected, false, false)?;
        assert_eq!(serial.stats.compacted_ranks, 1);
        let mut parallel = state.clone();
        let mut bytes = Vec::new();
        let plan = encode_pages_and_state(&mut parallel, &mut bytes, false, false)?;
        assert_eq!(plan.stats.compacted_ranks, 1);
        assert!(
            parallel.tables["d.t"]
                .composites
                .values()
                .all(|index| index.compact)
        );
        serde_json::to_writer(&mut expected, &(&parallel, &serial.layout))?;
        bytes.push(b',');
        serde_json::to_writer(&mut bytes, &plan.layout)?;
        bytes.push(b']');
        assert!(
            bytes == expected,
            "parallel output differs from serial checkpoint"
        );
        let mut short = [0; 2];
        assert!(encode_pages_and_state(&mut state, &mut &mut short[..], false, false).is_err());
        Ok(())
    }

    #[test]
    fn legacy_manifest_migrates_with_continuation_and_retention() -> Result<()> {
        for version in ["PC01", "PC02"] {
            let dir = tempfile::tempdir()?;
            let mut s = State {
                seq: 9,
                ..Default::default()
            };
            if version == "PC02" {
                s.streams.limit = Some(5)
            }
            s.tables.insert(
                "d.t".into(),
                Arc::new(Table::new(Schema {
                    pk: "id".into(),
                    ..Default::default()
                })),
            );
            let mut old = serde_json::to_value(&s)?;
            old["tables"]["d.t"]["idx"] = json!({});
            old["tables"]["d.t"]["rows"] = json!({"7":{"id":7,"data":"row"}});
            let bytes = serde_json::to_vec(&old)?;
            let path = dir.path().join("store");
            let mut log = Log::open(&path, true)?;
            let prefix = format!("gen-{:020}-0000111122223333", s.seq);
            fs::write(path.join(format!("{prefix}.seg")), &bytes)?;
            fs::write(path.join(format!("{prefix}.wal")), MAGIC)?;
            fs::write(
                path.join(format!("gen-{:020}.active", s.seq)),
                format!("{version} {prefix} {}", digest(&bytes)),
            )?;
            let pool = Pool::new(PageOptions {
                dirty_bytes: 0,
                cache_bytes: 0,
            });
            let mut recovered = log.load_checkpoint(pool.clone())?;
            assert_eq!(recovered.streams.limit, s.streams.limit);
            assert_eq!(
                recovered.get("d.t")?.rows.get("7")?.unwrap().get("data"),
                Some(&json!("row"))
            );
            recovered.seq = log.commit(&json!([]))?;
            let mut stage = Checkpoint::stage(&path, &recovered, None, false)?;
            stage.sync_files(&path)?;
            stage.install(&mut log, recovered.seq)?;
            drop(log);
            let mut log = Log::open(&path, false)?;
            let latest = log.load_checkpoint(pool)?;
            assert_eq!(latest.seq, 10);
            assert_eq!(latest.streams.limit, s.streams.limit);
            assert_eq!(latest.get("d.t")?.rows.pages(), 1);
            assert_eq!(
                latest.get("d.t")?.rows.get("7")?.unwrap().get("data"),
                Some(&json!("row"))
            );
        }
        Ok(())
    }

    #[test]
    fn pc03_imports_nonempty_index_and_migrates_to_disk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut s = State {
            seq: 1,
            ..Default::default()
        };
        let mut t = Table::new(Schema {
            pk: "id".into(),
            ..Default::default()
        });
        let row = Arc::new(serde_json::from_value(json!({"id":7,"x":1}))?);
        t.rows.put("7", false, Some(row), 1, &s.pool)?;
        s.tables.insert("d.t".into(), Arc::new(t));
        let mut bytes = vec![];
        let plan = pages::write_pages(&s, &mut bytes, false, false)?;
        let mut meta = serde_json::to_value(&s)?;
        meta["tables"]["d.t"]["idx"] = json!({"x":{"1":["7"]}});
        let footer = serde_json::to_vec(&(meta, plan.layout.rows))?;
        bytes.extend_from_slice(&footer);
        bytes.extend((footer.len() as u64).to_le_bytes());
        bytes.extend(b"PC03");
        let path = dir.path().join("legacy.seg");
        fs::write(&path, &bytes)?;
        let old = read_segment(&path, &digest(&bytes), "PC03", Arc::default())?;
        let check = |s: &State| -> Result<()> {
            let t = s.get("d.t")?;
            t.verify_indexes()?;
            assert_eq!(
                t.lookup("x", &json!(1))?.collect::<Result<Vec<_>>>()?,
                ["7"]
            );
            Ok(())
        };
        check(&old)?;
        let stage = Checkpoint::stage(dir.path(), &old, None, false)?;
        assert_eq!(stage.pages.reused_pages, 0);
        assert_eq!(stage.view.page_stats()?["index_pages"], 1);
        assert_eq!(stage.view.page_stats()?["index_overlay_keys"], 0);
        check(&stage.view)
    }

    #[test]
    fn invalid_trailer_length_and_directory_rejected_even_with_matching_digest() -> Result<()> {
        let mut f = NamedTempFile::new()?;
        for size in [0, u64::MAX, LIMIT + 1] {
            let bytes = [size.to_le_bytes().as_slice(), b"PC03"].concat();
            f.as_file_mut().rewind()?;
            f.write_all(&bytes)?;
            assert!(read_segment(f.path(), &digest(&bytes), "PC03", Arc::default()).is_err());
        }
        Ok(())
    }
}
#[cfg(any(test, feature = "decoder-checks"))]
fn pc17_seed() -> Result<(tempfile::TempDir, PathBuf, Vec<u8>)> {
    let dir = tempfile::tempdir()?;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let samples: serde_json::Value =
        serde_json::from_str(include_str!("../tests/compatibility-samples.json"))?;
    let version = "PC17";
    let mut file = PathBuf::new();
    for (name, data) in samples[version].as_object().unwrap() {
        assert_eq!(
            Path::new(name).file_name().and_then(|s| s.to_str()),
            Some(name.as_str())
        );
        let path = dir.path().join(name);
        let packed = STANDARD.decode(data.as_str().unwrap()).unwrap();
        assert!(u32::from_le_bytes(packed[..4].try_into().unwrap()) < 1 << 20);
        let bytes = lz4_flex::decompress_size_prepended(&packed).unwrap();
        fs::write(&path, &bytes)?;
        if name.ends_with(".seg") && bytes.ends_with(version.as_bytes()) {
            file = path;
        }
    }
    let seed = fs::read(&file)?;
    Ok((dir, file, seed))
}
#[test]
fn fuzz_segment_decoder() -> Result<()> {
    let (_dir, file, seed) = pc17_seed()?;
    let version = "PC17";
    for (i, b) in crate::decoder_cases::cases(&seed).enumerate() {
        fs::write(&file, &b)?;
        // Refresh the outer digest to exercise trailer and catalog decoding.
        let result = read_segment(
            &file,
            &hex::encode(Sha256::digest(&b)),
            version,
            Arc::default(),
        );
        if i == 0 {
            result?;
        } else if !b.ends_with(version.as_bytes()) {
            assert!(result.is_err(), "case {i}");
        }
    }
    Ok(())
}

// Mutations are offsets and XOR masks on the frozen synthetic PC17 image.
// Preserve a valid outer digest so catalog and directory checks are reached.
#[cfg(feature = "decoder-checks")]
pub fn check_segment(input: &[u8]) {
    thread_local! {
        static IMAGE:(tempfile::TempDir,PathBuf,Vec<u8>)=pc17_seed().unwrap();
    }
    IMAGE.with(|(_, path, seed)| {
        let mut bytes = seed.clone();
        let size = bytes.len();
        for patch in input.as_chunks::<3>().0.iter().take(32) {
            let i = u16::from_le_bytes([patch[0], patch[1]]) as usize % size;
            bytes[i] ^= patch[2];
        }
        fs::write(path, &bytes).unwrap();
        let result = read_segment(
            path,
            &hex::encode(Sha256::digest(&bytes)),
            "PC17",
            Arc::default(),
        );
        if bytes == *seed {
            result.unwrap();
        } else if !bytes.ends_with(b"PC17") {
            assert!(result.is_err());
        }
    });
}

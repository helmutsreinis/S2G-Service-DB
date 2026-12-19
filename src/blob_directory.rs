//! A bounded lookahead for ascending pages. Only a stable, two-root
//! directory may skip enumeration. Manifests and reader pins are checked
//! on every pass, including hits. Never use a filename to prove liveness.
use super::*;
use blob_refs::Stamp;
use std::{collections::BinaryHeap, sync::Mutex};

type Name = blob_refs::Id;
fn decode(name: &str) -> Option<Name> {
    let mut id = [0; 32];
    hex::decode_to_slice(name, &mut id).ok()?;
    Some(id)
}

// Keep the directory stamp current only across observed payload installs.
// Losing this optional watch costs a rescan. Neither a writer nor cleanup
// waits on the other for metadata or sync I/O under the blob gate.
pub(super) struct Observed(Mutex<Stamp>);
pub(in crate::storage) struct Change(Arc<Observed>, Stamp);
impl Observed {
    fn matches(&self, dir: &Path) -> bool {
        stamp(dir).is_some_and(|s| self.0.lock().is_ok_and(|known| *known == s))
    }
    pub(super) fn changing(self: &Arc<Self>, dir: &Path) -> Option<Change> {
        let start = stamp(dir)?;
        if *self.0.lock().ok()? != start {
            return None;
        }
        Some(Change(self.clone(), start))
    }
}
impl Change {
    pub(in crate::storage) fn installed(self, dir: &Path) {
        let Self(observer, before) = self;
        if let Some(after) = stamp(dir)
            && let Ok(mut known) = observer.0.lock()
            && *known == before
        {
            *known = after;
        }
    }
}

pub(super) struct Window {
    observed: Arc<Observed>,
    version: u64,
    after: String,
    preview: Option<String>,
    roots: [u64; 2],
    retired: Vec<u64>,
    names: Vec<Name>,
    truncated: bool,
}

pub(super) struct Listing {
    pub roots: BTreeSet<u64>,
    pub more: bool,
    pub retired: Option<Vec<u64>>,
    pub window: Option<Window>,
}

fn stamp(dir: &Path) -> Option<Stamp> {
    Stamp::from_metadata(fs::metadata(dir).ok()?)
}

pub(super) fn retired_seq(name: &str) -> Result<Option<u64>> {
    let Some(id) = name
        .strip_prefix("gen-")
        .and_then(|n| n.strip_suffix(".retired"))
    else {
        return Ok(None);
    };
    if id.len() != 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    id.parse()
        .map(Some)
        .map_err(|_| invalid("retirement sequence"))
}

impl Window {
    // Include additions even when the inserting transaction rolled back.
    // Once truncated, the old high key bounds the known contiguous range.
    fn reconcile(&mut self, dir: &Path, sweep: &Sweep, stats: &mut IoStats) -> Result<bool> {
        if self.version == sweep.quiet {
            return Ok(true);
        }
        let Some(mut updates) = sweep.tracker.changes(self.version) else {
            stats.directory_overflows += 1;
            return Ok(false);
        };
        let cap = sweep.tracker.limit / size_of::<Name>();
        updates.sort_unstable();
        updates.dedup();
        for id in updates {
            if self.truncated && self.names.last().is_none_or(|last| id > *last) {
                continue;
            }
            if let Err(pos) = self.names.binary_search(&id)
                && regular(&dir.join(hex::encode(id)))?.is_some()
            {
                if self.names.len() == cap {
                    self.truncated = true;
                    if pos == cap {
                        continue;
                    }
                    self.names.pop();
                }
                self.names.insert(pos, id);
                stats.directory_merged += 1;
            }
        }
        self.version = sweep.quiet;
        Ok(true)
    }
    fn page(&mut self, sweep: &mut Sweep, opts: &ReclaimOptions, stats: &mut IoStats) -> bool {
        let start = opts
            .after_blob
            .as_deref()
            .and_then(decode)
            .map_or(0, |after| self.names.partition_point(|id| *id <= after));
        let remaining = &self.names[start..];
        if self.truncated && remaining.len() <= opts.max_blobs {
            return false;
        }
        for id in remaining.iter().take(opts.max_blobs + 1) {
            sweep.candidate(&hex::encode(id), opts);
        }
        stats.directory_bytes = size_of_val(&*self.names) + self.retired.len() * 8;
        // A preview can be repeated or applied with the same input cursor.
        // An apply may remove names, so only its successor can use the window.
        self.preview = opts.after_blob.clone().filter(|_| !opts.apply);
        if let Some(next) = &sweep.report.next_after {
            self.after.clone_from(next);
        } else {
            self.after.clear();
        }
        true
    }

    pub fn refresh(mut self, dir: &Path, sweep: &Sweep) -> Option<Self> {
        if sweep.report.removed_bytes > 0 {
            self.observed = Arc::new(Observed(Mutex::new(stamp(dir)?)));
        }
        sweep.tracker.observe(&self.observed)?;
        Some(self)
    }
}

impl Listing {
    pub fn read(
        dir: &Path,
        opts: &ReclaimOptions,
        sweep: &mut Sweep,
        prior: Option<Window>,
        stats: &mut IoStats,
    ) -> Result<Self> {
        let requested = opts.blobs && sweep.report.deferred.is_none();
        if requested
            && let Some(mut window) = prior
            && let Some(cursor) = &opts.after_blob
            && (cursor == &window.after || Some(cursor) == window.preview.as_ref())
            && window.observed.matches(dir)
            && window.reconcile(dir, sweep, stats)?
            && window.page(sweep, opts, stats)
        {
            stats.directory_hits += 1;
            return Ok(Self {
                roots: window.roots.into(),
                more: false,
                retired: Some(window.retired.clone()),
                window: Some(window),
            });
        }
        let mut roots = BTreeSet::new();
        let mut more = false;
        let mut retired = Some(Vec::new());
        let mut names = BinaryHeap::<Name>::new();
        let mut truncated = false;
        let capacity = sweep.tracker.limit / size_of::<Name>();
        let before = if requested && capacity > opts.max_blobs {
            stamp(dir)
        } else {
            None
        };
        stats.directory_scans += 1;
        for entry in fs::read_dir(dir)? {
            stats.directory_entries += 1;
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            if before.is_none() {
                sweep.candidate(name, opts);
            } else if blob_sweep::valid_id(name)
                && opts.after_blob.as_deref().is_none_or(|a| name > a)
            {
                let id = decode(name).ok_or(Error::Unknown)?;
                if names.len() < capacity {
                    if names.len() == names.capacity() {
                        names.reserve_exact(names.len().max(16).min(capacity - names.len()));
                    }
                    names.push(id);
                } else {
                    truncated = true;
                    if let Some(mut top) = names.peek_mut()
                        && id < *top
                    {
                        *top = id;
                    }
                }
                continue;
            }
            if let Some(seq) = retired_seq(name)?
                && let Some(list) = &mut retired
            {
                if list.len() < BATCH {
                    list.push(seq);
                } else {
                    retired = None;
                }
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
            if roots.len() > opts.max_generations + 2 {
                roots.pop_first();
                more = true;
            }
        }
        let mut window = None;
        if let Some(initial) = before {
            let mut found = Window {
                observed: Arc::new(Observed(Mutex::new(initial))),
                version: sweep.quiet,
                roots: [0; 2],
                retired: Vec::new(),
                after: String::new(),
                preview: None,
                names: names.into_sorted_vec(),
                truncated,
            };
            // A cold walk always has at least one lookahead slot.
            if !found.page(sweep, opts, stats) {
                return Err(Error::Unknown);
            }
            if roots.len() == 2
                && let (Some(&first), Some(&last)) = (roots.first(), roots.last())
                && let Some(ids) = &retired
                && found.observed.matches(dir)
            {
                found.roots = [first, last];
                found.retired.clone_from(ids);
                window = Some(found);
            }
        }
        Ok(Self {
            roots,
            more,
            retired,
            window,
        })
    }
}

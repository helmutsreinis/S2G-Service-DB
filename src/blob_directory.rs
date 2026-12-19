//! A bounded lookahead for ascending pages. Only a stable, two-root
//! directory may skip enumeration. Manifests and reader pins are checked
//! on every pass, including hits. Never use a filename to prove liveness.
use super::*;
use blob_refs::Stamp;
use std::collections::BinaryHeap;

type Name = [u8; 64];

pub(super) struct Window {
    stamp: Stamp,
    version: u64,
    after: String,
    preview: Option<String>,
    roots: [u64; 2],
    retired: Vec<u64>,
    names: Box<[Name]>,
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
    fn page(&mut self, sweep: &mut Sweep, opts: &ReclaimOptions, stats: &mut IoStats) -> bool {
        let after = opts.after_blob.as_deref().unwrap_or_default();
        let start = self
            .names
            .partition_point(|id| id.as_slice() <= after.as_bytes());
        let remaining = &self.names[start..];
        if self.truncated && remaining.len() <= opts.max_blobs {
            return false;
        }
        for id in remaining.iter().take(opts.max_blobs + 1) {
            // Only lowercase ASCII hex names entered the heap.
            sweep.candidate(std::str::from_utf8(id).expect("ASCII digest"), opts);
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

    pub fn refresh(mut self, dir: &Path) -> Option<Self> {
        self.stamp = stamp(dir)?;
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
            && window.version == sweep.version
            && stamp(dir).as_ref() == Some(&window.stamp)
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
                let id: Name = name.as_bytes().try_into().map_err(|_| Error::Unknown)?;
                if names.len() < capacity {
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
                stamp: initial,
                version: sweep.version,
                roots: [0; 2],
                retired: Vec::new(),
                after: String::new(),
                preview: None,
                names: names.into_sorted_vec().into_boxed_slice(),
                truncated,
            };
            // A cold walk always has at least one lookahead slot.
            if !found.page(sweep, opts, stats) {
                return Err(Error::Unknown);
            }
            if roots.len() == 2
                && let Some(ids) = &retired
                && stamp(dir).as_ref() == Some(&found.stamp)
            {
                found.roots = [*roots.first().unwrap(), *roots.last().unwrap()];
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

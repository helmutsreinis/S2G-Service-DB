//! A short-lived continuation for a paginated blob sweep. No summary read
//! from disk can authorize an unlink. Only a successful pass through both
//! retained roots can populate this cache. A new sweep starts from scratch.
use super::*;
use std::time::SystemTime;

pub(super) type Id = [u8; 32];

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Stamp {
    pub len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
impl Stamp {
    pub fn read(f: &File) -> Option<Self> {
        Self::from_metadata(f.metadata().ok()?)
    }
    pub fn from_metadata(m: fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: m.len(),
            modified: m.modified().ok()?,
            created: m.created().ok(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
        })
    }
}

struct Generation {
    digest: String,
    stamp: Stamp,
    ids: Box<[Id]>,
}

#[derive(Default)]
pub(super) struct Summaries {
    segments: BTreeMap<String, Generation>,
    roots: [String; 2],
    bytes: usize,
}

impl Summaries {
    // Check every file in the exact graph visited by the cold pass. Never
    // rediscover parents from a catalog whose checksum we skipped.
    pub fn restore(
        &self,
        dir: &Path,
        roots: [&Marker; 2],
        keep: &mut BTreeMap<String, String>,
        sweep: &mut Sweep,
        stats: &mut IoStats,
    ) -> Result<bool> {
        for (m, name) in roots.iter().zip(&self.roots) {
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
            ) || m.stem != *name
                || self.segments.get(name).is_none_or(|g| g.digest != m.digest)
            {
                return Ok(false);
            }
        }
        for (stem, g) in &self.segments {
            let path = dir.join(format!("{stem}.seg"));
            if regular(&path)? != Some(g.stamp.len)
                || Stamp::read(&File::open(path)?).as_ref() != Some(&g.stamp)
            {
                return Ok(false);
            }
        }
        for (stem, g) in &self.segments {
            keep.insert(stem.clone(), g.digest.clone());
            sweep.mark_summary(&g.ids);
            stats.summary_hits += 1;
            stats.summary_skipped_bytes += g.stamp.len;
        }
        stats.summary_bytes = self.bytes;
        Ok(true)
    }
}

pub(super) struct Builder {
    remaining: usize,
    summaries: Summaries,
    ids: Vec<Id>,
}
impl Builder {
    pub fn new(limit: usize, latest: &Marker, previous: &Marker) -> Self {
        Self {
            remaining: limit,
            summaries: Summaries {
                roots: [latest.stem.clone(), previous.stem.clone()],
                ..Default::default()
            },
            ids: Vec::new(),
        }
    }
    pub fn for_log(remaining: usize, ids: Vec<Id>) -> Self {
        Self {
            remaining,
            summaries: Summaries::default(),
            ids,
        }
    }
    pub fn finish_log(mut self) -> Box<[Id]> {
        self.ids.sort_unstable();
        self.ids.dedup();
        self.ids.into_boxed_slice()
    }
    // Never use a partial summary. The ordinary candidate scanner runs in
    // parallel and keeps working after the optional builder runs out of space.
    pub fn record(&mut self, text: &str) -> bool {
        let mut id = [0; 32];
        if hex::decode_to_slice(text, &mut id).is_err() {
            return true;
        }
        if self.ids.len() >= self.remaining.saturating_sub(512) / size_of::<Id>() {
            return false;
        }
        self.ids.push(id);
        true
    }
    pub fn finish_segment(&mut self, name: &str, digest: &str, stamp: Stamp) -> bool {
        self.ids.sort_unstable();
        self.ids.dedup();
        // Include a conservative per-file allowance for names and map entries.
        let charge = self.ids.len() * size_of::<Id>() + 512;
        if charge > self.remaining {
            return false;
        }
        self.remaining -= charge;
        self.summaries.bytes += charge;
        self.summaries.segments.insert(
            name.to_owned(),
            Generation {
                digest: digest.to_owned(),
                stamp,
                ids: std::mem::take(&mut self.ids).into_boxed_slice(),
            },
        );
        true
    }
    pub fn finish(self, stats: &mut IoStats) -> Arc<Summaries> {
        stats.summary_builds = self.summaries.segments.len() as u64;
        stats.summary_bytes = self.summaries.bytes;
        Arc::new(self.summaries)
    }
}

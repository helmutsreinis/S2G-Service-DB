//! Lossless in-memory page boundaries. Keep a leading byte prefix to reject
//! most binary-search probes without decoding a compressed key. Serialize
//! the original string so old readers and incremental checkpoints agree.
use super::Page;
use crate::budget::{Budget, Lease};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{borrow::Cow, sync::Arc};

const PREFIX: usize = 16;

// A single allocation holds the common prefix followed by exact suffixes.
// The lease follows the last page referencing this directory.
pub(super) struct Shared {
    data: Box<str>,
    prefix: usize,
    _charge: Lease,
}

#[derive(Clone)]
pub(super) enum HighKey {
    Plain(Box<str>),
    Packed {
        bytes: Box<[u8]>,
        len: u32,
    },
    Split {
        keys: Arc<Shared>,
        start: u32,
        end: u32,
    },
}
impl HighKey {
    // Called after order validation. For sorted keys the first and last
    // determine the common prefix. Keep small and unrelated keys as-is.
    pub fn share(pages: &mut [Page], budget: &Arc<Budget>) {
        if pages.len() < 4 || pages[0].last.len() < 64 {
            return;
        }
        let first = pages[0].last.text();
        let last = pages[pages.len() - 1].last.text();
        let matched = first
            .bytes()
            .zip(last.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let prefix = first.floor_char_boundary(matched);
        if !(64..=131072).contains(&prefix) {
            return;
        }
        let mut size = prefix;
        let mut old = 0usize;
        for p in pages.iter() {
            size = size.saturating_add(p.last.len().saturating_sub(prefix));
            old = old.saturating_add(p.last.stored());
        }
        let charge = size.saturating_add(size_of::<Shared>() + 2 * size_of::<usize>());
        if charge >= old || size > 16 << 20 {
            return;
        }
        let Ok(lease) = budget.lease(charge) else {
            return;
        };
        let mut data = String::with_capacity(size);
        data.push_str(&first[..prefix]);
        for p in pages.iter() {
            let key = p.last.text();
            let Some(tail) = key.strip_prefix(&first[..prefix]) else {
                return;
            };
            data.push_str(tail);
        }
        let keys = Arc::new(Shared {
            data: data.into_boxed_str(),
            prefix,
            _charge: lease,
        });
        let mut pos = prefix as u32;
        for p in pages {
            let start = pos;
            pos += (p.last.len() - prefix) as u32;
            p.last = Self::Split {
                keys: keys.clone(),
                start,
                end: pos,
            };
            if let Some(lease) = &mut p.charge {
                lease.shrink_to(size_of::<Page>());
            }
        }
    }
    pub fn for_checkpoint(&self, text: &str) -> Self {
        // A new generation may have a different prefix. Don't retain a
        // whole old suffix array through one incrementally reused page.
        if matches!(self, Self::Split { .. }) {
            Self::new(text.to_owned())
        } else {
            self.clone()
        }
    }
    pub fn new(key: String) -> Self {
        let n = key.len();
        if (128..=128 << 10).contains(&n) {
            let input = key.as_bytes();
            let mut out = vec![0; PREFIX + lz4_flex::block::get_maximum_output_size(n - PREFIX)];
            if let Ok(written) =
                lz4_flex::block::compress_into(&input[PREFIX..], &mut out[PREFIX..])
                && written + PREFIX <= n * 3 / 4
            {
                out[..PREFIX].copy_from_slice(&input[..PREFIX]);
                out.truncate(written + PREFIX);
                return Self::Packed {
                    bytes: out.into_boxed_slice(),
                    len: n as u32,
                };
            }
        }
        Self::Plain(key.into_boxed_str())
    }
    pub fn stored(&self) -> usize {
        match self {
            Self::Plain(s) => s.len(),
            Self::Packed { bytes, .. } => bytes.len(),
            Self::Split { .. } => 0,
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Plain(s) => s.len(),
            Self::Packed { len, .. } => *len as usize,
            Self::Split { keys, start, end } => keys.prefix + (end - start) as usize,
        }
    }
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Plain(s) => Cow::Borrowed(s),
            Self::Split { keys, start, end } => {
                let mut s = String::with_capacity(self.len());
                s.push_str(&keys.data[..keys.prefix]);
                s.push_str(&keys.data[*start as usize..*end as usize]);
                Cow::Owned(s)
            }
            Self::Packed { bytes, len } => {
                let mut out = vec![0; *len as usize];
                out[..PREFIX].copy_from_slice(&bytes[..PREFIX]);
                // Packed bytes are private and are only constructed from valid UTF-8 above.
                lz4_flex::block::decompress_into(&bytes[PREFIX..], &mut out[PREFIX..])
                    .expect("in-memory high key");
                Cow::Owned(String::from_utf8(out).expect("high key encoding"))
            }
        }
    }
    pub fn before(&self, key: &str) -> bool {
        if let Self::Split { keys, start, end } = self {
            let prefix = &keys.data[..keys.prefix];
            return match key.strip_prefix(prefix) {
                Some(tail) => &keys.data[*start as usize..*end as usize] < tail,
                None => prefix < key,
            };
        }
        if let Self::Packed { bytes, .. } = self {
            let prefix = &key.as_bytes()[..PREFIX.min(key.len())];
            if &bytes[..PREFIX] != prefix {
                return &bytes[..PREFIX] < prefix;
            }
        }
        self.text().as_ref() < key
    }

    // Compare the shared bytes once for both bounds, then binary search
    // the suffixes. The last matching page may extend past the upper bound.
    pub fn range(pages: &[Page], low: &str, high: &str) -> std::ops::Range<usize> {
        let suffixes = pages.first().and_then(|p| {
            let Self::Split { keys, .. } = &p.last else {
                return None;
            };
            let prefix = &keys.data[..keys.prefix];
            Some((low.strip_prefix(prefix)?, high.strip_prefix(prefix)?))
        });
        let before = |p: &Page, upper: bool| {
            if let (Some((l, h)), Self::Split { keys, start, end }) = (suffixes, &p.last) {
                return &keys.data[*start as usize..*end as usize] < if upper { h } else { l };
            }
            p.last.before(if upper { high } else { low })
        };
        let start = pages.partition_point(|p| before(p, false));
        if start == pages.len() {
            return start..start;
        }
        let stop = if before(&pages[start], true) {
            start + 1 + pages[start + 1..].partition_point(|p| before(p, true))
        } else {
            start
        };
        start..(stop + 1).min(pages.len())
    }
}
impl Serialize for HighKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text())
    }
}
impl<'de> Deserialize<'de> for HighKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_suffix_search_matches_full_keys_and_releases_budget() {
        let pool = crate::pool::Pool::new(Default::default());
        let head = "屋".repeat(75);
        // The next two characters share a partial UTF-8 byte prefix.
        let values = [format!("{head}雪"), format!("{head}雲")];
        let keys: Vec<_> = (0..256)
            .map(|i| format!("{}\0{i:04}", values[i / 128]))
            .collect();
        let mut pages: Vec<_> = keys
            .iter()
            .map(|k| {
                let last = HighKey::new(k.clone());
                Page {
                    charge: Page::reserve(&pool, &last).unwrap(),
                    last,
                    file: None,
                    packed: false,
                    crc: 0,
                    offset: 0,
                    length: 0,
                    count: 1,
                }
            })
            .collect();
        let old = pool.metadata.stats()["used_bytes"].as_u64().unwrap();
        HighKey::share(&mut pages, &pool.metadata);
        assert!(pool.metadata.stats()["used_bytes"].as_u64().unwrap() < old);
        for (page, key) in pages.iter().zip(&keys) {
            assert!(matches!(page.last, HighKey::Split { .. }));
            assert_eq!(page.last.text(), key.as_str());
            assert_eq!(
                serde_json::to_string(&page.last).unwrap(),
                serde_json::to_string(key).unwrap()
            );
        }
        for val in [
            "",
            "a",
            "🦊",
            &head,
            &values[0],
            &values[1],
            &format!("{head}霧"),
        ] {
            let low = format!("{val}\0");
            let high = format!("{val}\x01");
            let start = keys.partition_point(|k| k < &low);
            let stop = keys.partition_point(|k| k < &high);
            assert_eq!(
                HighKey::range(&pages, &low, &high),
                start..(stop + 1).min(keys.len())
            );
        }
        drop(pages);
        assert_eq!(pool.metadata.stats()["used_bytes"], 0);
    }

    #[test]
    fn exact_boundaries_even_when_prefix_splits_unicode() {
        for original in [
            "a".repeat(12),
            format!("{}雪{}\0id", "x".repeat(15), "π".repeat(512)),
            "q".repeat(131073),
        ] {
            let key = HighKey::new(original.clone());
            assert_eq!(key.text(), original);
            if original.contains('雪') {
                assert!(key.stored() < 100);
            }
            for probe in [
                "",
                "q",
                "xxxxxxxxxxxxxxx",
                "xxxxxxxxxxxxxxx雪",
                "zzzzzzzzzzzzzzzzzzz",
                &original,
                &(original.clone() + "2"),
            ] {
                assert_eq!(key.before(probe), original.as_str() < probe);
            }
            assert_eq!(
                serde_json::to_string(&key).unwrap(),
                serde_json::to_string(&original).unwrap()
            );
        }
    }
}

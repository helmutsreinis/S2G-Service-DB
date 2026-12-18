//! Lossless in-memory page boundaries. Keep a leading byte prefix to reject
//! most binary-search probes without decoding a compressed key. Serialize
//! the original string so old readers and incremental checkpoints agree.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;

const PREFIX: usize = 16;

#[derive(Clone)]
pub(super) enum HighKey {
    Plain(Box<str>),
    Packed { bytes: Box<[u8]>, len: u32 },
}
impl HighKey {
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
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Plain(s) => s.len(),
            Self::Packed { len, .. } => *len as usize,
        }
    }
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Plain(s) => Cow::Borrowed(s),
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
        if let Self::Packed { bytes, .. } = self {
            let prefix = &key.as_bytes()[..PREFIX.min(key.len())];
            if &bytes[..PREFIX] != prefix {
                return &bytes[..PREFIX] < prefix;
            }
        }
        self.text().as_ref() < key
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

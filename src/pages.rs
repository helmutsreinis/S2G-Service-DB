//! PC03 immutable sorted pages plus a persistent overlay of later writes.
//! The sparse directory has one high key per block. Only point reads enter
//! the shared cache. Scans recheck the underlying bytes even on cache hits.
use crate::{
    Error, Result, fail,
    model::{Record, State, invalid},
    pool::{Body, Pool},
};
use imbl::{OrdMap, ordmap::DiffItem};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};

pub(crate) const MAX_ROW: usize = 32 << 20;
const TARGET: usize = 64 << 10;
const HEADER: usize = 14;

#[derive(Serialize, Deserialize)]
pub(crate) struct Page {
    offset: u64,
    length: u32,
    count: u32,
    last: String,
    crc: u32,
}
pub(crate) type Directory = BTreeMap<String, Vec<Page>>;
struct Segment {
    file: Mutex<File>,
    pool: Arc<Pool>,
    id: u64,
    seq: u64,
}
struct Base {
    segment: Arc<Segment>,
    pages: Vec<Page>,
}

pub(crate) struct Block {
    pub data: Box<[u8]>,
    offsets: Box<[u32]>,
}
impl Block {
    pub fn size(&self) -> usize {
        self.data.len() + 4 * self.offsets.len()
    }
    fn parse(data: Vec<u8>, page: &Page, lower: Option<&str>, seq: u64) -> Result<Self> {
        if crc32fast::hash(&data) != page.crc {
            fail!("page checksum mismatch at {}", page.offset)
        }
        let mut offsets = Vec::new();
        let mut pos = 0;
        let mut previous = lower;
        while pos < data.len() {
            let frame = &data[pos..];
            if frame.len() < HEADER {
                fail!("short page frame")
            }
            let k = u16::from_le_bytes(frame[..2].try_into().unwrap()) as usize;
            let n = u32::from_le_bytes(frame[2..6].try_into().unwrap()) as usize;
            let version = u64::from_le_bytes(frame[6..HEADER].try_into().unwrap());
            if !(1..=1024).contains(&k)
                || !(2..=MAX_ROW).contains(&n)
                || HEADER + k + n > frame.len()
                || version > seq
            {
                fail!("invalid row frame")
            }
            let key = std::str::from_utf8(&frame[HEADER..HEADER + k])
                .map_err(|_| invalid("invalid key encoding"))?;
            if previous.is_some_and(|p| p >= key) {
                fail!("unsorted page")
            }
            previous = Some(key);
            offsets.push(pos as u32);
            pos += HEADER + k + n;
        }
        if previous != Some(page.last.as_str()) || offsets.len() != page.count as usize {
            fail!("page directory mismatch")
        }
        Ok(Self {
            data: data.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
        })
    }
    // Access only frames checked above. A point read decodes one JSON body.
    fn frame(&self, index: usize) -> (&str, u64, &[u8]) {
        let start = self.offsets[index] as usize;
        let end = self
            .offsets
            .get(index + 1)
            .map_or(self.data.len(), |p| *p as usize);
        let b = &self.data[start..end];
        let k = u16::from_le_bytes(b[..2].try_into().unwrap()) as usize;
        let seq = u64::from_le_bytes(b[6..HEADER].try_into().unwrap());
        (
            std::str::from_utf8(&b[HEADER..HEADER + k]).unwrap(),
            seq,
            &b[HEADER + k..],
        )
    }
}
impl Base {
    fn load(&self, i: usize, scan: bool) -> Result<Arc<Block>> {
        let page = &self.pages[i];
        let s = &self.segment;
        s.pool.block((s.id, page.offset), scan, || {
            let mut data = vec![0; page.length as usize];
            let mut file = s.file.lock().map_err(|_| Error::Unknown)?;
            file.seek(SeekFrom::Start(page.offset))?;
            file.read_exact(&mut data)?;
            drop(file);
            Block::parse(
                data,
                page,
                i.checked_sub(1).map(|p| self.pages[p].last.as_str()),
                s.seq,
            )
        })
    }
    fn find(&self, key: &str) -> Result<Option<(Arc<Block>, usize)>> {
        let i = self.pages.partition_point(|p| p.last.as_str() < key);
        if i == self.pages.len() {
            return Ok(None);
        }
        let block = self.load(i, false)?;
        let j = block.offsets.partition_point(|pos| {
            let b = &block.data[*pos as usize..];
            let len = u16::from_le_bytes(b[..2].try_into().unwrap()) as usize;
            &b[HEADER..HEADER + len] < key.as_bytes()
        });
        Ok((j < block.offsets.len() && block.frame(j).0 == key).then_some((block, j)))
    }
}

#[derive(Clone)]
struct Version {
    seq: u64,
    body: Option<Arc<Body>>,
}
impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.seq == other.seq
    }
}
#[derive(Default, Clone)]
pub(crate) struct Rows {
    base: Option<Arc<Base>>,
    delta: OrdMap<String, Version>,
    len: usize,
}
impl State {
    pub fn page_stats(&self) -> Result<serde_json::Value> {
        let mut stats = self.pool.stats()?;
        stats["directory_pages"] =
            serde_json::json!(self.tables.values().map(|t| t.rows.pages()).sum::<usize>());
        stats["overlay_keys"] = serde_json::json!(
            self.tables
                .values()
                .map(|t| t.rows.pending())
                .sum::<usize>()
        );
        Ok(stats)
    }
}
type Item = (String, u64, Arc<Record>);
enum RowRef<'a> {
    Disk(Arc<Block>, usize),
    Recent(&'a Body),
}
impl RowRef<'_> {
    fn read(self) -> Result<Arc<Record>> {
        match self {
            Self::Disk(block, i) => Ok(Arc::new(serde_json::from_slice(block.frame(i).2)?)),
            Self::Recent(body) => body.read(),
        }
    }
    fn append(self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Disk(block, i) => out.extend_from_slice(block.frame(i).2),
            Self::Recent(body) => body.append(out)?,
        }
        Ok(())
    }
}
impl Rows {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn pages(&self) -> usize {
        self.base.as_ref().map_or(0, |b| b.pages.len())
    }
    pub fn pending(&self) -> usize {
        self.delta.len()
    }
    pub fn get(&self, key: &str) -> Result<Option<Arc<Record>>> {
        if let Some(v) = self.delta.get(key) {
            return v.body.as_ref().map(|b| b.read()).transpose();
        }
        let Some(base) = &self.base else {
            return Ok(None);
        };
        let Some((block, j)) = base.find(key)? else {
            return Ok(None);
        };
        Ok(Some(Arc::new(serde_json::from_slice(block.frame(j).2)?)))
    }
    pub fn version(&self, key: &str) -> Result<Option<u64>> {
        if let Some(v) = self.delta.get(key) {
            return Ok(v.body.as_ref().map(|_| v.seq));
        }
        let Some(base) = &self.base else {
            return Ok(None);
        };
        Ok(base.find(key)?.map(|(b, j)| b.frame(j).1))
    }
    pub fn contains_key(&self, key: &str) -> Result<bool> {
        Ok(self.version(key)?.is_some())
    }
    pub fn put(
        &mut self,
        key: &str,
        old: bool,
        new: Option<Arc<Record>>,
        seq: u64,
        pool: &Arc<Pool>,
    ) -> Result<()> {
        let body = new.map(|r| pool.store(r)).transpose()?;
        self.len = self.len - usize::from(old) + usize::from(body.is_some());
        // Retain every deletion through the next switch, even for an insert
        // made after the last checkpoint. A checkpoint may include the insert.
        self.delta.insert(key.into(), Version { seq, body });
        Ok(())
    }
    pub fn iter(&self) -> impl Iterator<Item = Result<Item>> + '_ {
        self.entries().map(|entry| {
            let (key, seq, body) = entry?;
            Ok((key, seq, body.read()?))
        })
    }
    fn entries(&self) -> impl Iterator<Item = Result<(String, u64, RowRef<'_>)>> + '_ {
        let mut delta = self.delta.iter().peekable();
        let mut pages = self
            .base
            .iter()
            .flat_map(|base| (0..base.pages.len()).map(|i| base.load(i, true)));
        let mut block: Option<Arc<Block>> = None;
        let mut j = 0;
        std::iter::from_fn(move || {
            loop {
                if block.as_ref().is_none_or(|b| j == b.offsets.len()) {
                    block = match pages.next() {
                        Some(Ok(b)) => Some(b),
                        Some(Err(e)) => return Some(Err(e)),
                        None => None,
                    };
                    j = 0;
                }
                let disk = block.as_ref().map(|b| b.frame(j));
                if let Some((k, seq, _)) = disk {
                    if delta.peek().is_none_or(|(next, _)| k < next.as_str()) {
                        j += 1;
                        return Some(Ok((
                            k.into(),
                            seq,
                            RowRef::Disk(block.as_ref().unwrap().clone(), j - 1),
                        )));
                    }
                    if delta.peek().is_some_and(|(next, _)| k == next.as_str()) {
                        j += 1
                    }
                }
                let (k, v) = delta.next()?;
                if let Some(body) = &v.body {
                    return Some(Ok((k.clone(), v.seq, RowRef::Recent(body))));
                }
            }
        })
    }
    pub fn values(&self) -> impl Iterator<Item = Result<Arc<Record>>> + '_ {
        self.iter().map(|entry| entry.map(|(_, _, r)| r))
    }

    // Only committed snapshots are compared. A commit sequence identifies
    // the final version for a key even if a later commit restored its value.
    fn carry(&mut self, old: &Self, new: &Self) -> Result<()> {
        for change in old.delta.diff(&new.delta) {
            let (k, v) = match change {
                DiffItem::Add(k, v) | DiffItem::Update { new: (k, v), .. } => (k, v),
                DiffItem::Remove(..) => fail!("unexpected removed overlay"),
            };
            self.delta.insert(k.clone(), v.clone());
        }
        self.len = new.len;
        Ok(())
    }
}

// Reuse the latest indexes, catalog and subscriptions. Replace only the rows
// captured at the cut. Unchanged subtrees are skipped by the persistent map.
pub(crate) fn advance(staged: &mut State, old: &State, new: &State) -> Result<()> {
    if old.seq == new.seq {
        return Ok(());
    }
    let mut next = new.clone();
    for (name, table) in &mut next.tables {
        if let Some(prev) = old.tables.get(name) {
            let mut rows = staged.get(name)?.rows.clone();
            rows.carry(&prev.rows, &table.rows)?;
            Arc::make_mut(table).rows = rows;
        }
    }
    *staged = next;
    Ok(())
}

pub(crate) fn attach(s: &mut State, file: File, mut directory: Directory, end: u64) -> Result<()> {
    let seg = Arc::new(Segment {
        file: Mutex::new(file),
        pool: s.pool.clone(),
        id: s.pool.file_id(),
        seq: s.seq,
    });
    let mut offset = 0u64;
    for (name, table) in &mut s.tables {
        if table.legacy_rows.is_some() || table.rows.pending() != 0 {
            fail!("unexpected inline rows")
        }
        let pages = directory
            .remove(name)
            .ok_or_else(|| invalid("missing table directory"))?;
        let mut len = 0usize;
        let mut previous = None;
        for page in &pages {
            if page.offset != offset
                || page.length as usize > MAX_ROW + TARGET + HEADER + 1024
                || page.count == 0
                || page.count > page.length / (HEADER + 3) as u32
                || page.last.is_empty()
                || page.last.len() > 1024
                || previous.is_some_and(|k| k >= &page.last)
            {
                fail!("invalid page directory")
            }
            offset = offset
                .checked_add(page.length as u64)
                .filter(|n| *n <= end)
                .ok_or_else(|| invalid("invalid page offset"))?;
            len = len
                .checked_add(page.count as usize)
                .ok_or_else(|| invalid("row count overflow"))?;
            previous = Some(&page.last);
        }
        Arc::make_mut(table).rows = Rows {
            base: Some(Arc::new(Base {
                segment: seg.clone(),
                pages,
            })),
            delta: OrdMap::new(),
            len,
        };
    }
    if !directory.is_empty() || offset != end {
        fail!("segment length mismatch")
    }
    Ok(())
}

pub(crate) fn write_pages(s: &State, out: &mut impl Write) -> Result<(Directory, u64)> {
    let mut dir = Directory::new();
    let mut offset = 0u64;
    let mut buf = Vec::with_capacity(TARGET);
    for (name, tab) in &s.tables {
        let mut pages = Vec::new();
        let mut count = 0u32;
        let mut total = 0;
        for entry in tab.rows.entries() {
            let (key, seq, row) = entry?;
            let start = buf.len();
            buf.extend((key.len() as u16).to_le_bytes());
            buf.extend([0; 4]);
            buf.extend(seq.to_le_bytes());
            buf.extend(key.as_bytes());
            let body = buf.len();
            row.append(&mut buf)?;
            let n = buf.len() - body;
            if n > MAX_ROW || key.len() > 1024 {
                fail!("row too large")
            }
            buf[start + 2..start + 6].copy_from_slice(&(n as u32).to_le_bytes());
            count += 1;
            total += 1;
            if buf.len() >= TARGET || total == tab.rows.len() {
                pages.push(Page {
                    offset,
                    length: buf.len() as u32,
                    count,
                    last: key,
                    crc: crc32fast::hash(&buf),
                });
                out.write_all(&buf)?;
                offset += buf.len() as u64;
                count = 0;
                buf.clear();
            }
        }
        if total != tab.rows.len() {
            fail!("invalid row count")
        }
        dir.insert(name.clone(), pages);
    }
    Ok((dir, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Schema, Table};
    use serde_json::json;
    #[test]
    fn known_frame_and_bounds() -> Result<()> {
        let mut state = State {
            seq: 5,
            ..Default::default()
        };
        let mut t = Table::new(Schema {
            pk: "id".into(),
            ..Default::default()
        });
        let row = Arc::new(serde_json::from_value(json!({"id":7}))?);
        t.rows.put("7", false, Some(row), 5, &state.pool)?;
        state.tables.insert("d.t".into(), Arc::new(t));
        let mut data = Vec::new();
        let (mut dir, len) = write_pages(&state, &mut data)?;
        assert_eq!(
            hex::encode(&data),
            "0100080000000500000000000000377b226964223a377d"
        );
        let p = &mut dir.get_mut("d.t").unwrap()[0];
        let b = Block::parse(data.clone(), p, None, 5)?;
        assert_eq!(b.frame(0), ("7", 5, br#"{"id":7}"#.as_slice()));
        assert!(Block::parse(data.clone(), p, Some("7"), 5).is_err());
        assert!(Block::parse(data.clone(), p, None, 4).is_err());
        for pos in [0, 2, 5, 14] {
            let mut bad = data.clone();
            bad[pos] = 255;
            p.crc = crc32fast::hash(&bad);
            assert!(Block::parse(bad, p, None, 5).is_err());
        }
        p.offset = u64::MAX;
        Arc::make_mut(state.tables.get_mut("d.t").unwrap()).rows = Default::default();
        assert!(attach(&mut state, tempfile::tempfile()?, dir, len).is_err());
        Ok(())
    }
}

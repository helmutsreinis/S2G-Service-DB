//! Writing and binding immutable row and index pages.
use super::*;
use std::io::Write;

// Per-table policy follows the published directory. Speculative checkpoints
// and failed switches never age the live policy. Count distinct changed keys,
// so repeatedly patching one hot row still looks sparse.
#[derive(Clone, Copy, Serialize, Deserialize, Default)]
pub(crate) struct Shape {
    pub(super) small: bool,
    age: u8,
}
impl Shape {
    fn next(self, rows: &Rows, mode: crate::RowLayout) -> Self {
        use crate::RowLayout::*;
        let changed = rows.pending();
        let size = rows.len().max(1);
        let small = match mode {
            Standard => false,
            Small => true,
            Adaptive if changed == 0 => return self,
            Adaptive if self.age < 2 => self.small,
            Adaptive if changed <= size / 8 => true,
            Adaptive if changed >= size.div_ceil(2) => false,
            Adaptive => self.small,
        };
        Self {
            small,
            age: if small != self.small {
                1
            } else {
                self.age.saturating_add(1).min(2)
            },
        }
    }
}

// A layout directly names each file backing a live page. No recursive
// manifest lookup is needed. Force a self-contained generation periodically
// so startup verifies at most eight files, even for mostly idle tables.
pub(crate) const MAX_DEPTH: u8 = 7;
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Layout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
    pub depth: u8,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) shapes: BTreeMap<String, Shape>,
    pub rows: Directory,
    pub indexes: BTreeMap<String, Directory>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub composites: BTreeMap<String, Directory>,
    pub parents: BTreeMap<String, Parent>,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Parent {
    pub digest: String,
    pub end: u64,
}

impl Segment {
    pub fn open(
        file: File,
        pool: Arc<Pool>,
        seq: u64,
        digest: String,
        end: u64,
    ) -> Result<Arc<Self>> {
        let file_bytes = file.metadata()?.len();
        if end > file_bytes {
            fail!("truncated segment")
        }
        Ok(Arc::new(Self {
            file: Mutex::new(file),
            file_bytes,
            id: pool.file_id(),
            pool,
            seq,
            digest,
            end,
        }))
    }
}

struct Binder<'a> {
    files: Arc<Files>,
    names: BTreeMap<String, Arc<str>>,
    current: &'a str,
    offset: u64,
}
impl Binder<'_> {
    fn bind(&mut self, mut pages: Vec<Page>, index: bool) -> Result<Rows> {
        let mut len = 0usize;
        let mut previous: Option<&HighKey> = None;
        for page in &mut pages {
            let local = page.file.is_none();
            if local {
                if page.offset != self.offset {
                    fail!("invalid page offset")
                }
            } else if page.stem() == self.current {
                fail!("circular page reference")
            }
            let name = if local { self.current } else { page.stem() };
            page.file = Some(
                self.names
                    .get(name)
                    .ok_or_else(|| invalid("unknown page source"))?
                    .clone(),
            );
            let source = source_file(&self.files, page.stem())?;
            let min = if index { 7 } else { (HEADER + 3) as u32 };
            if page.charge.is_none() {
                page.charge = Page::reserve(&source.pool, &page.last)?;
            }
            if page.packed
                || page.length as usize > MAX_INDEX + TARGET + HEADER
                || page.count == 0
                || page.count > page.length / min
                || page.last.len() == 0
                || page.last.len() > if index { MAX_INDEX } else { 1024 }
                || previous.is_some_and(|k| !k.before(&page.last.text()))
            {
                fail!("invalid page directory")
            }
            let end = page
                .offset
                .checked_add(page.length as u64)
                .filter(|n| *n <= source.end)
                .ok_or_else(|| invalid("invalid page offset"))?;
            if local {
                self.offset = end;
            }
            len = len
                .checked_add(page.count as usize)
                .ok_or_else(|| invalid("row count overflow"))?;
            previous = Some(&page.last);
        }
        pages.shrink_to_fit();
        if index {
            HighKey::share(
                &mut pages,
                &source_file(&self.files, self.current)?.pool.metadata,
            );
        }
        Ok(Rows {
            shape: Shape::default(),
            split: false,
            pending_version: None,
            scan_columns: Default::default(),
            base: Some(Arc::new(Base {
                pass: Default::default(),
                files: self.files.clone(),
                scratch: None,
                index,
                pages,
            })),
            delta: OrdMap::new(),
            len,
        })
    }
}
pub(crate) fn attach(
    s: &mut State,
    current: &str,
    files: Files,
    mut layout: Layout,
    legacy: bool,
) -> Result<()> {
    let end = source_file(&files, current)?.end;
    s.pool.track(&files)?;
    let mut binder = Binder {
        names: files
            .keys()
            .map(|name| (name.clone(), Arc::from(name.as_str())))
            .collect(),
        files: Arc::new(files),
        current,
        offset: 0,
    };
    for (name, table) in &mut s.tables {
        let table = Arc::make_mut(table);
        if table.legacy_rows.is_some() {
            fail!("unexpected inline rows")
        }
        table.rows = binder.bind(
            layout
                .rows
                .remove(name)
                .ok_or_else(|| invalid("missing table directory"))?,
            false,
        )?;
        table.rows.split = layout.catalog.is_some();
        table.rows.shape = layout.shapes.remove(name).unwrap_or_default();
        if table.schema.rules.backfilling {
            table.rows.pending_version = table.schema.rules.row_version.clone();
        }
        if let Some(rank) = &mut table.rank {
            rank.attach(&table.rows, &s.pool.metadata)?;
        }
        if legacy {
            table.import_indexes(s.seq, &s.pool)?;
        } else {
            if table.legacy_idx.is_some() {
                fail!("unexpected inline indexes")
            }
            table.idx.clear();
            let indexes = layout
                .indexes
                .remove(name)
                .ok_or_else(|| invalid("missing index directory"))?;
            for (columns, pages) in indexes {
                table.idx.insert(columns, binder.bind(pages, true)?);
            }
            let mut ordered = layout.composites.remove(name).unwrap_or_default();
            for (c, index) in &mut table.composites {
                index.rows = binder.bind(
                    ordered
                        .remove(c)
                        .ok_or_else(|| invalid("missing composite pages"))?,
                    true,
                )?;
                if index.rows.len() != table.rows.len() {
                    fail!("invalid composite row count")
                }
                index.rank.attach(&index.rows, &s.pool.metadata)?;
            }
            if !ordered.is_empty() {
                fail!("unused composite pages")
            }
            for (c, rank) in &mut table.secondary_ranks {
                rank.attach(
                    table
                        .idx
                        .get(c)
                        .ok_or_else(|| invalid("missing ranked index"))?,
                    &s.pool.metadata,
                )?;
            }
            for c in table
                .schema
                .foreign
                .iter()
                .map(|f| &f.col)
                .chain(&table.schema.unique)
                .chain(table.schema.partial.iter().map(|p| &p.columns))
            {
                if !table.idx.contains_key(c) {
                    fail!("missing constraint index")
                }
            }
        }
    }
    if !layout.composites.is_empty()
        || !layout.rows.is_empty()
        || !layout.indexes.is_empty()
        || binder.offset != end
    {
        fail!("segment length mismatch")
    }
    s.generation = (!legacy).then_some(layout.depth);
    Ok(())
}

#[derive(Default, Serialize, Clone)]
pub(crate) struct PageStats {
    pub file_sync_us: u64,
    pub stage_us: u64,
    pub encode_pages_us: u64,
    pub encode_catalog_us: u64,
    pub rank_us: u64,
    pub continuation_sync_us: u64,
    pub publish_us: u64,
    pub manifest_move_us: u64,
    pub manifest_flush_us: u64,
    pub manifest_dir_us: u64,
    pub initial_wal_us: u64,
    pub initial_dir_us: u64,
    pub locked_sync_us: u64,
    pub tail_sync_us: u64,
    pub pack_partition: u64,
    pub pack_partitions: u64,
    pub pack_scan_pages: u64,
    pub pack_local_unused_bytes: u64,
    pub payload_stage_us: u64,
    pub sync_cost_bytes: u64,
    pub compacted_packs: u64,
    pub repack_pages: u64,
    pub pack_dead_bytes: u64,
    pub compacted_ranks: u64,
    pub written_pages: u64,
    pub row_bytes: u64,
    pub split_fields: u64,
    pub staged_payloads: u64,
    pub packed_fields: u64,
    pub staged_bytes: u64,
    pub cost_deferred: u64,
    pub sampled_inline: u64,
    pub split_bytes: u64,
    pub carried_fields: u64,
    pub metadata_vetoes: u64,
    pub cache_adjustments: u64,
    pub layout_switches: u64,
    pub changed_keys: u64,
    pub reused_pages: u64,
    pub reused_bytes: u64,
    pub index_bytes: u64,
    pub depth: u8,
    pub source_files: usize,
}
#[derive(Default)]
pub(crate) struct Plan {
    pub split: bool,
    pub layout: Layout,
    pub files: Files,
    pub offset: u64,
    pub stats: PageStats,
}

struct Builder<'a, W> {
    pool: &'a Pool,
    plan: Plan,
    out: &'a mut W,
    buf: Vec<u8>,
    index_target: usize,
    row_target: usize,
    fields: field_layout::Placement,
}
impl<W: Write> Builder<'_, W> {
    fn reuse(&mut self, base: &Base, page: &Page) -> Result<()> {
        let source = source_file(&base.files, page.stem())?;
        if !self.plan.files.contains_key(page.stem()) {
            self.plan
                .files
                .insert(page.stem().to_owned(), source.clone());
            self.plan.layout.parents.insert(
                page.stem().to_owned(),
                Parent {
                    digest: source.digest.clone(),
                    end: source.end,
                },
            );
        }
        self.plan.stats.reused_pages += 1;
        self.plan.stats.reused_bytes += page.length as u64;
        Ok(())
    }
    fn flush(
        &mut self,
        pages: &mut Vec<Page>,
        last: String,
        count: u32,
        index: bool,
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let length = u32::try_from(self.buf.len()).map_err(|_| invalid("page too large"))?;
        let last = HighKey::new(last);
        pages.push(Page {
            charge: Page::reserve(self.pool, &last)?,
            packed: false,
            file: None,
            offset: self.plan.offset,
            length,
            count,
            last,
            crc: crc32fast::hash(&self.buf),
        });
        self.out.write_all(&self.buf)?;
        self.plan.offset += length as u64;
        self.plan.stats.written_pages += 1;
        if index {
            self.plan.stats.index_bytes += length as u64;
        } else {
            self.plan.stats.row_bytes += length as u64;
        }
        self.buf.clear();
        Ok(())
    }
    fn write_range<'a>(
        &mut self,
        pages: &mut Vec<Page>,
        entries: impl Iterator<Item = Result<(String, u64, RowRef<'a>)>>,
        index: bool,
    ) -> Result<()> {
        let mut count = 0u32;
        let mut last = String::new();
        for entry in entries {
            let (key, seq, row) = entry?;
            let buf = &mut self.buf;
            if index {
                if key.len() > MAX_INDEX {
                    fail!("index key too large")
                }
                buf.extend((key.len() as u32).to_le_bytes());
                buf.extend(key.as_bytes());
            } else {
                if key.len() > 1024 {
                    fail!("row key too large")
                }
                let start = buf.len();
                buf.extend((key.len() as u16).to_le_bytes());
                buf.extend([0; 4]);
                buf.extend(seq.to_le_bytes());
                buf.extend(key.as_bytes());
                let body = buf.len();
                self.fields
                    .append(row, &key, buf, &mut self.plan, self.pool)?;
                let n = buf.len() - body;
                if n > MAX_ROW {
                    fail!("row too large")
                }
                buf[start + 2..start + 6].copy_from_slice(&(n as u32).to_le_bytes());
            }
            last = key;
            count += 1;
            // Shorter durable index pages reduce cold-probe reads. Avoid
            // repeating very large high keys too often in the directory.
            let target = if !index {
                self.row_target
            } else if last.len() <= 1024 {
                self.index_target
            } else {
                TARGET
            };
            if buf.len() >= target {
                self.flush(pages, std::mem::take(&mut last), count, index)?;
                count = 0;
            }
        }
        self.flush(pages, last, count, index)
    }
    fn build(&mut self, rows: &Rows, index: bool) -> Result<Vec<Page>> {
        let mut pages = Vec::new();
        if self.plan.layout.depth != 0
            && let Some(base) = &rows.base
            && base.scratch.is_none()
        {
            // Coalesce a previously split run when every page is already
            // dirty. Never pull a clean page into the migration.
            if !index
                && rows.shape.small
                && self.row_target == TARGET
                && rows.pending() >= base.pages.len()
                && !base.pages.is_empty()
            {
                let mut low = Unbounded;
                let all_dirty = base.pages.iter().all(|p| {
                    let key = p.last.text().into_owned();
                    let dirty = rows
                        .delta
                        .range::<_, String>((low.clone(), Included(key.clone())))
                        .next()
                        .is_some();
                    low = Excluded(key);
                    dirty
                });
                if all_dirty {
                    self.write_range(&mut pages, rows.entries(), false)?;
                    if pages.iter().map(|p| p.count as usize).sum::<usize>() != rows.len() {
                        fail!("invalid page count")
                    }
                    return Ok(pages);
                }
            }
            let mut low = Unbounded;
            for (i, page) in base.pages.iter().enumerate() {
                let last = page.last.text().into_owned();
                let high = Included(last.clone());
                let dirty = rows
                    .delta
                    .range::<_, String>((low.clone(), high.clone()))
                    .next()
                    .is_some();
                let repack = !index && self.fields.rewrite.contains(&i);
                if repack {
                    self.plan.stats.repack_pages += 1;
                }
                if dirty || repack {
                    self.write_range(&mut pages, rows.range(low, high, i..i + 1, true), index)?;
                } else {
                    self.reuse(base, page)?;
                    let key = page.last.for_checkpoint(&last);
                    pages.push(Page {
                        charge: Page::reserve(self.pool, &key)?,
                        file: page.file.clone(),
                        packed: page.packed,
                        last: key,
                        offset: page.offset,
                        length: page.length,
                        count: page.count,
                        crc: page.crc,
                    });
                }
                low = Excluded(last);
            }
            self.write_range(&mut pages, rows.range(low, Unbounded, 0..0, true), index)?;
        } else {
            self.write_range(&mut pages, rows.entries(), index)?;
        }
        if pages.iter().map(|p| p.count as usize).sum::<usize>() != rows.len() {
            fail!("invalid page count")
        }
        Ok(pages)
    }
}

pub(crate) fn write_pages(
    s: &State,
    out: &mut impl Write,
    incremental: bool,
    compact: bool,
) -> Result<Plan> {
    let _page = s.pool.transient.transient(TARGET)?;
    let mut w = Builder {
        pool: &s.pool,
        plan: Plan::default(),
        out,
        index_target: 16 << 10,
        row_target: TARGET,
        fields: field_layout::Placement::default(),
        buf: Vec::with_capacity(TARGET),
    };
    if incremental
        && let Some(depth) = s.generation
        && depth < MAX_DEPTH
    {
        w.plan.layout.depth = depth + 1;
    }
    let candidate = if compact && s.pool.layout == crate::RowLayout::Adaptive {
        let mut tables = s
            .tables
            .iter()
            .filter(|(_, t)| t.rows.split && t.rows.pages() > 0);
        let count = tables.clone().count();
        if count == 0 {
            None
        } else {
            s.pool
                .samples
                .compaction_turn()
                .and_then(|turn| tables.nth(turn % count).map(|(k, _)| (k, turn / count)))
        }
    } else {
        None
    };
    for (name, tab) in &s.tables {
        let mut shape = tab.rows.shape.next(&tab.rows, s.pool.layout);
        if s.pool.layout == crate::RowLayout::Adaptive {
            let cache = s.pool.cache_ceiling();
            if cache > 0 && cache < (TARGET as u64) && !shape.small {
                shape.small = true;
                w.plan.stats.cache_adjustments += 1;
            }
            // Estimates only guide placement. Actual directory reservations
            // remain authoritative and include pinned generations.
            let estimate = (tab.rows.pages() as u64)
                .saturating_mul(if tab.rows.shape.small { 1 } else { 8 })
                .saturating_add(tab.rows.pending() as u64)
                .saturating_mul((size_of::<Page>() + 16) as u64);
            if shape.small && s.pool.metadata.available() < estimate {
                shape.small = false;
                w.plan.stats.metadata_vetoes += 1;
            }
            if shape.small != tab.rows.shape.small {
                shape.age = 1;
            }
        }
        if tab.rows.split && w.plan.layout.depth != 0 {
            w.plan.split = true;
        }
        w.fields.compact = candidate.filter(|(k, _)| *k == name).map(|(_, turn)| turn);
        w.fields
            .select(name, &tab.rows, incremental, &s.pool, &mut w.plan.stats)?;
        if shape.small != tab.rows.shape.small {
            w.plan.stats.layout_switches += 1;
        }
        if s.pool.layout != crate::RowLayout::Standard {
            w.plan.layout.shapes.insert(name.clone(), shape);
        }
        w.plan.stats.changed_keys += tab.rows.pending() as u64;
        w.row_target = if shape.small { 8 << 10 } else { TARGET };
        let rows = w.build(&tab.rows, false)?;
        w.plan.layout.rows.insert(name.clone(), rows);
        let mut indexes = Directory::new();
        for (columns, idx) in &tab.idx {
            indexes.insert(columns.clone(), w.build(idx, true)?);
        }
        w.plan.layout.indexes.insert(name.clone(), indexes);
        for (c, index) in &tab.composites {
            let pages = if index.compact {
                w.build(&index.rows, true)?
            } else {
                // A legacy directory must not reuse fixed-width pages, even
                // in an incremental checkpoint. Stream the already sorted keys.
                let mut pages = Vec::new();
                let entries = index.rows.entries().map(|entry| {
                    let (key, seq, row) = entry?;
                    Ok((crate::rank::Composite::compact_key(&key)?, seq, row))
                });
                w.write_range(&mut pages, entries, true)?;
                w.plan.stats.compacted_ranks += 1;
                pages
            };
            w.plan
                .layout
                .composites
                .entry(name.clone())
                .or_default()
                .insert(c.clone(), pages);
        }
    }
    w.plan.stats.sync_cost_bytes = s.pool.samples.sync_cost();
    w.fields.sync(&s.pool, &mut w.plan.stats)?;
    if w.plan.files.is_empty() {
        w.plan.layout.depth = 0;
    }
    w.plan.stats.depth = w.plan.layout.depth;
    w.plan.stats.source_files = w.plan.files.len();
    Ok(w.plan)
}

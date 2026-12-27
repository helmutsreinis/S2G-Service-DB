//! Snapshot-local, typed inputs for repeated aggregate scans.
//! No predicate results, literals, or disk representations are cached.
use super::*;
use crate::{
    budget::{Budget, Lease},
    sql::scalar::Bound,
};
use std::sync::{Mutex, OnceLock};

type Cell = Option<Decimal>;
const WIDTH: usize = 256;

// A mutation replaces only the touched block. The old snapshot owns the old
// blocks until its last reader leaves. Keys and unchanged columns are shared.
struct Chunk<T> {
    data: Box<[T]>,
    _lease: Lease,
}
impl<T> Chunk<T> {
    fn new(data: Vec<T>, extra: usize, budget: &Arc<Budget>) -> Option<Arc<Self>> {
        let bytes = size_of::<T>()
            .checked_mul(data.len())?
            .checked_add(extra + 128)?;
        let lease = budget.lease(bytes).ok()?;
        Some(Arc::new(Self {
            data: data.into_boxed_slice(),
            _lease: lease,
        }))
    }
}
type Key = Box<str>;
fn key_chunk(keys: Vec<Key>, budget: &Arc<Budget>) -> Option<Arc<Chunk<Key>>> {
    let extra = keys.iter().map(|k| k.len() + 16).sum();
    Chunk::new(keys, extra, budget)
}
#[derive(Clone)]
struct Batch {
    keys: Arc<Chunk<Key>>,
    data: Vec<Arc<Chunk<Cell>>>,
}
// A snapshot shares the directory tree and all untouched batches. A point
// update copies only one tree path and one batch's column handles.
type Blocks = imbl::Vector<Arc<Batch>>;
#[derive(Clone, Default)]
struct Cache {
    flights: Flights,
    fields: Vec<(String, Kind)>,
    blocks: Blocks,
}
type Slot = Arc<Mutex<Arc<Cache>>>;
#[derive(Default, Clone)]
pub(crate) struct Columns(OnceLock<Slot>);

// Codes are private to this column. Never compare codes from different
// fields or expose them as SQL values. Strings retain exact spelling.
const MAX_GROUPS: usize = 4096;
#[derive(Default)]
struct Symbols {
    ids: std::collections::HashMap<Arc<str>, u32>,
    values: Vec<(Arc<str>, Lease)>,
}
#[derive(Clone)]
enum Kind {
    Integer,
    Number,
    Boolean,
    Text(Arc<Mutex<Symbols>>, Arc<Budget>),
}
impl Kind {
    fn decode(&self, raw: Option<i64>) -> Result<V> {
        let Some(value) = raw else { return Ok(V::Null) };
        Ok(match self {
            Self::Integer | Self::Number => V::from(value),
            Self::Boolean => V::Bool(value != 0),
            Self::Text(dict, _) => {
                let dict = dict.lock().map_err(|_| crate::Error::Unknown)?;
                V::String(
                    dict.values
                        .get(value as usize)
                        .ok_or(crate::Error::Unknown)?
                        .0
                        .to_string(),
                )
            }
        })
    }
}
fn cell(v: Option<&V>, kind: &Kind) -> Option<Cell> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Some(None);
    };
    let value = match kind {
        Kind::Integer => Decimal::from(v.as_i64()?),
        Kind::Number => number(v, false)?,
        Kind::Boolean => number(v, true)?,
        Kind::Text(dict, budget) => {
            let s = v.as_str()?;
            let mut dict = dict.lock().ok()?;
            let code = if let Some(id) = dict.ids.get(s) {
                *id
            } else {
                if dict.values.len() >= MAX_GROUPS || s.len() > 1024 {
                    return None;
                }
                let lease = budget.lease(160 + s.len()).ok()?;
                let id = dict.values.len() as u32;
                let symbol = Arc::<str>::from(s);
                dict.values.push((symbol.clone(), lease));
                dict.ids.insert(symbol, id);
                id
            };
            Decimal::from(code)
        }
    };
    Some(Some(value))
}
impl Columns {
    pub(crate) fn change(
        &mut self,
        key: &str,
        old: bool,
        new: Option<&Record>,
        pool: &crate::pool::Pool,
    ) {
        let Some(slot) = self.0.take() else { return };
        // Never fail a write or share an empty cache slot across diverging snapshots.
        let Some(budget) = pool.scan_budget.get() else {
            return;
        };
        let Ok(guard) = slot.lock() else { return };
        if let Some(next) = guard.change(key, old, new, budget) {
            let _ = self.0.set(Arc::new(Mutex::new(Arc::new(next))));
        }
    }
}
impl Cache {
    fn change(
        &self,
        key: &str,
        old: bool,
        new: Option<&Record>,
        budget: &Arc<Budget>,
    ) -> Option<Self> {
        if self.blocks.is_empty() {
            return None;
        }
        let b = self
            .blocks
            .binary_search_by(|b| b.keys.data.last().unwrap().as_ref().cmp(key))
            .unwrap_or_else(|i| i)
            .min(self.blocks.len() - 1);
        let block = &self.blocks[b];
        let pos = block.keys.data.binary_search_by(|k| k.as_ref().cmp(key));
        if old != pos.is_ok() || (!old && new.is_none()) {
            return None;
        }
        let at = pos.unwrap_or_else(|i| i);
        let mut result = self.clone();
        let mut next = (**block).clone();
        if !old || new.is_none() {
            let mut keys = block.keys.data.to_vec();
            if old {
                keys.remove(at);
            } else {
                keys.insert(at, key.into());
            }
            if keys.is_empty() {
                result.blocks.remove(b);
                return Some(result);
            }
            next.keys = key_chunk(keys, budget)?;
        }
        for (i, (field, kind)) in self.fields.iter().enumerate() {
            let source = &block.data[i].data;
            let value = if let Some(row) = new {
                cell(row.get(field), kind)?
            } else {
                None
            };
            if old && new.is_some() && source[at] == value {
                continue;
            }
            let mut values = source.to_vec();
            if new.is_none() {
                values.remove(at);
            } else if old {
                values[at] = value;
            } else {
                values.insert(at, value);
            }
            next.data[i] = Chunk::new(values, 0, budget)?;
        }
        if next.keys.data.len() > WIDTH * 2 {
            let mut right = Batch {
                keys: key_chunk(next.keys.data[WIDTH..].to_vec(), budget)?,
                data: vec![],
            };
            next.keys = key_chunk(next.keys.data[..WIDTH].to_vec(), budget)?;
            for col in &mut next.data {
                right
                    .data
                    .push(Chunk::new(col.data[WIDTH..].to_vec(), 0, budget)?);
                *col = Chunk::new(col.data[..WIDTH].to_vec(), 0, budget)?;
            }
            result.blocks.insert(b + 1, Arc::new(right));
        }
        result.blocks[b] = Arc::new(next);
        Some(result)
    }
}

// Scratch contains serialized Records with validated field names. Decode
// only requested values, skipping long strings and nested JSON in place.
struct Projection<'a> {
    fields: &'a [(String, Kind)],
    values: &'a mut [Cell],
}
impl<'de> serde::de::Visitor<'de> for Projection<'_> {
    type Value = bool;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a scratch record")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<bool, A::Error> {
        self.values.fill(None);
        let mut valid = true;
        let mut found = 0;
        while let Some(k) = map.next_key::<&str>()? {
            if found < self.fields.len()
                && let Some(i) = self.fields.iter().position(|(s, _)| s == k)
            {
                self.values[i] = match &self.fields[i].1 {
                    Kind::Integer => map.next_value::<Option<i64>>()?.map(Decimal::from),
                    Kind::Boolean => map
                        .next_value::<Option<bool>>()?
                        .map(|v| Decimal::from(u8::from(v))),
                    kind => match cell(Some(&map.next_value::<V>()?), kind) {
                        Some(value) => value,
                        None => {
                            valid = false;
                            None
                        }
                    },
                };
                found += 1;
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(valid)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Clone, PartialEq)]
struct Term {
    left: usize,
    multiply: Option<usize>,
    op: Op,
    rhs: Decimal,
}

fn number(v: &V, boolean: bool) -> Option<Decimal> {
    if boolean {
        return Some(Decimal::from(u8::from(v.as_bool()?)));
    }
    let n = v.as_number()?;
    let value = n.as_i64().map(Decimal::from).or_else(|| dec(v))?;
    // A numeric cache cannot preserve a signed zero in group keys or extrema.
    if value.is_zero() && n.as_str().starts_with('-') {
        return None;
    }
    Some(value)
}

fn compile(
    tab: &Table,
    filters: &[V],
    fields: &[(bool, String)],
    expressions: &BTreeMap<usize, Bound<'_>>,
) -> Option<(Vec<String>, Vec<Term>)> {
    let mut names = vec![];
    let mut field = |(right, c): &(bool, String)| {
        if *right {
            return None;
        }
        let boolean = match tab.schema.fields.get(c)?.as_str() {
            "int" | "bigint" | "double" | "decimal" => false,
            "bool" | "boolean" => true,
            _ => return None,
        };
        let idx = names.iter().position(|v| v == c).unwrap_or_else(|| {
            names.push(c.clone());
            names.len() - 1
        });
        Some((idx, boolean))
    };
    let mut terms = Vec::new();
    for (i, p) in filters.iter().enumerate() {
        let op = match p[1].as_str()? {
            "=" => Op::Eq,
            "!=" | "<>" => Op::Ne,
            "<" => Op::Lt,
            "<=" => Op::Le,
            ">" => Op::Gt,
            ">=" => Op::Ge,
            _ => return None,
        };
        let (left, boolean, multiply) = match expressions.get(&i) {
            None => {
                let (a, b) = field(&fields[i])?;
                (a, b, None)
            }
            Some(Bound::Call("*", args)) => {
                let [Bound::Field(x), Bound::Field(y)] = args.as_slice() else {
                    return None;
                };
                let (a, false) = field(x)? else { return None };
                let (b, false) = field(y)? else { return None };
                (a, false, Some(b))
            }
            _ => return None,
        };
        terms.push(Term {
            left,
            multiply,
            op,
            rhs: number(&p[2], boolean)?,
        });
    }
    Some((names, terms))
}

// Populate in key order for updates. Defer spilled records and visit those in
// file order, scattering their projected values back to the original slots.
fn populate(
    tx: &Txn,
    rows: &crate::pages::Rows,
    cache: &mut Cache,
    first: usize,
    budget: &Arc<Budget>,
) -> Result<bool> {
    let Some(parts) = rows.projection_ranges() else {
        return populate_range(tx, rows, cache, first, budget, 0..rows.pages(), rows.len());
    };
    let mut existing = std::mem::take(&mut cache.blocks).into_iter();
    let mut jobs = Vec::new();
    for (range, len) in parts {
        let blocks = existing.by_ref().take(len.div_ceil(WIDTH)).collect();
        jobs.push((
            range,
            len,
            Cache {
                flights: Flights::default(),
                fields: cache.fields.clone(),
                blocks,
            },
        ));
    }
    if existing.next().is_some() {
        return Ok(false);
    }
    let run = |(range, len, mut partial)| -> Result<Option<Blocks>> {
        if !populate_range(tx, rows, &mut partial, first, budget, range, len)? {
            return Ok(None);
        }
        Ok(Some(partial.blocks))
    };
    // Merge in primary-key order only after all checked reads succeed.
    if let Ok(_slot) = crate::pages::SCAN_WORKERS.try_lock() {
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut jobs = jobs.into_iter();
            let head = jobs.next().unwrap();
            for job in jobs {
                let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope, move || run(job))
                else {
                    return Ok(false);
                };
                workers.push(worker);
            }
            let Some(blocks) = run(head)? else {
                return Ok(false);
            };
            cache.blocks.extend(blocks);
            for worker in workers {
                let Some(blocks) = worker.join().map_err(|_| crate::Error::Unknown)?? else {
                    return Ok(false);
                };
                cache.blocks.extend(blocks);
            }
            Ok(true)
        })
    } else {
        for job in jobs {
            let Some(blocks) = run(job)? else {
                return Ok(false);
            };
            cache.blocks.extend(blocks);
        }
        Ok(true)
    }
}
fn populate_range(
    tx: &Txn,
    rows: &crate::pages::Rows,
    cache: &mut Cache,
    first: usize,
    budget: &Arc<Budget>,
    range: std::ops::Range<usize>,
    mut remaining: usize,
) -> Result<bool> {
    use crate::pages::RowRef;
    let missing = &cache.fields[first..];
    let mut values = vec![None; missing.len()];
    let mut deferred = Vec::new();
    let mut entries = rows.projection_entries(range);
    let mut b = 0;
    while remaining > 0 {
        let size = cache
            .blocks
            .get(b)
            .map_or(remaining.min(WIDTH), |block| block.keys.data.len());
        if size > remaining {
            return Ok(false);
        }
        let mut keys = vec![];
        let mut data = Vec::new();
        for _ in missing {
            let Some(col) = Chunk::new(vec![None; size], 0, budget) else {
                return Ok(false);
            };
            data.push(col);
        }
        for j in 0..size {
            tx.check_cancel()?;
            let Some(entry) = entries.next() else {
                return Ok(false);
            };
            let (k, _, body) = entry?;
            if let Some(block) = cache.blocks.get(b) {
                if block.keys.data[j].as_ref() != k {
                    return Ok(false);
                }
            } else {
                keys.push(k.into_boxed_str());
            }
            match body {
                RowRef::Recent(body) => {
                    if let Some(row) = body.resident() {
                        for (i, (field, kind)) in missing.iter().enumerate() {
                            let Some(value) = cell(row.get(field), kind) else {
                                return Ok(false);
                            };
                            Arc::get_mut(&mut data[i]).unwrap().data[j] = value;
                        }
                    } else {
                        deferred.push((body, b, j));
                    }
                }
                RowRef::Disk(block, i) => {
                    if !project(block.frame(i).2, &mut values, missing, &mut data, j)? {
                        return Ok(false);
                    }
                }
                RowRef::Member => return Ok(false),
            }
        }
        if !keys.is_empty() {
            let Some(keys) = key_chunk(keys, budget) else {
                return Ok(false);
            };
            cache.blocks.push_back(Arc::new(Batch { keys, data }));
        } else {
            Arc::make_mut(&mut cache.blocks[b]).data.extend(data);
        }
        remaining -= size;
        b += 1;
    }
    if let Some(extra) = entries.next() {
        extra?;
        return Ok(false);
    }
    deferred.sort_unstable_by_key(|(body, _, _)| body.scan_order());
    let mut buf = crate::pool::ScanBuffer::default();
    for (body, b, j) in deferred {
        tx.check_cancel()?;
        if !project(
            body.scan_bytes(&mut buf)?,
            &mut values,
            missing,
            &mut Arc::make_mut(&mut cache.blocks[b]).data[first..],
            j,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn project(
    bytes: &[u8],
    values: &mut [Cell],
    missing: &[(String, Kind)],
    data: &mut [Arc<Chunk<Cell>>],
    j: usize,
) -> Result<bool> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let valid = serde::Deserializer::deserialize_map(
        &mut de,
        Projection {
            fields: missing,
            values,
        },
    )?;
    de.end()?;
    if !valid {
        return Ok(false);
    }
    for (i, &value) in values.iter().enumerate() {
        // Only newly allocated columns are populated, before publication.
        Arc::get_mut(&mut data[i]).unwrap().data[j] = value;
    }
    Ok(true)
}

type StateCells = Vec<(V, u64)>;
#[derive(Clone)]
pub(super) enum Output {
    Global(StateCells),
    Groups(BTreeMap<String, StateCells>),
}

pub(super) struct Inputs<'a> {
    pub filters: &'a [V],
    pub fields: &'a [(bool, String)],
    pub predicates: &'a BTreeMap<usize, Bound<'a>>,
    pub projection: &'a [super::Projection<'a>],
    pub expressions: &'a BTreeMap<usize, Bound<'a>>,
    pub keys: &'a [(bool, String)],
    pub full_read: bool,
    pub top: Option<(&'a [V], usize)>,
}
#[derive(Clone, Copy, PartialEq)]
enum Aggregate {
    Key(usize),
    Count,
    Sum,
    Min,
    Max,
}
#[derive(Clone, PartialEq)]
struct Input {
    integral: bool,
    op: Aggregate,
    left: Option<usize>,
    multiply: Option<usize>,
}

fn bind(tab: &Table, q: &Inputs<'_>, names: &mut Vec<String>) -> Option<(Vec<usize>, Vec<Input>)> {
    if q.projection.len() > 16 {
        return None;
    }
    let mut field = |(right, c): &(bool, String), allow_key: bool| {
        if *right {
            return None;
        }
        match tab.schema.fields.get(c)?.as_str() {
            "int" | "bigint" | "double" | "decimal" => (),
            "boolean" | "bool" | "text" | "varchar" | "uuid" if allow_key => (),
            _ => return None,
        }
        Some(names.iter().position(|name| name == c).unwrap_or_else(|| {
            names.push(c.clone());
            names.len() - 1
        }))
    };
    if q.keys.len() > 8 {
        return None;
    }
    let mut keys = Vec::new();
    for k in q.keys {
        if !matches!(
            tab.schema.fields.get(&k.1)?.as_str(),
            "int" | "bigint" | "bool" | "boolean" | "text" | "varchar" | "uuid"
        ) {
            return None;
        }
        keys.push(field(k, true)?);
    }
    let mut inputs = Vec::new();
    for (i, (_, fun, source)) in q.projection.iter().enumerate() {
        let op = match *fun {
            "" => Aggregate::Key(q.keys.iter().position(|k| Some(k) == source.as_ref())?),
            "count" => Aggregate::Count,
            "sum" | "avg" | "sum_zero" => Aggregate::Sum,
            "min" => Aggregate::Min,
            "max" => Aggregate::Max,
            _ => return None,
        };
        let (left, multiply) = match (source, q.expressions.get(&i)) {
            (Some(c), None) => (
                Some(field(
                    c,
                    matches!(op, Aggregate::Key(_) | Aggregate::Count),
                )?),
                None,
            ),
            (None, None) if matches!(op, Aggregate::Count) => (None, None),
            (None, Some(Bound::Call("*", args))) => {
                let [Bound::Field(x), Bound::Field(y)] = args.as_slice() else {
                    return None;
                };
                (Some(field(x, false)?), Some(field(y, false)?))
            }
            _ => return None,
        };
        inputs.push(Input {
            integral: false,
            op,
            left,
            multiply,
        });
    }
    Some((keys, inputs))
}

#[derive(Clone, Copy, Default)]
struct Acc {
    integer: i64,
    value: Decimal,
    n: u64,
}
// For integer reductions, bind each input once per block. Visit
// selected rows in input order so checked products and partial sums have
// the same overflow boundaries as the general scan.
fn integer_block<const PARTIAL: bool>(
    block: &Batch,
    filter: Option<(usize, Decimal)>,
    group: Option<usize>,
    inputs: &[Input],
    global: &mut [Acc],
    dense: &mut [Option<Vec<Acc>>],
    dense_count: &mut usize,
) -> Option<bool> {
    let columns = &block.data;
    let mut selected = [(0u16, 0u8); WIDTH * 2];
    let mut n = 0;
    for i in 0..block.keys.data.len() {
        if let Some((idx, expected)) = filter
            && columns[idx].data[i] != Some(expected)
        {
            continue;
        }
        let k = if let Some(index) = group {
            let Some(k) = columns[index].data[i].and_then(|v| u8::try_from(v.mantissa()).ok())
            else {
                return Some(false);
            };
            k
        } else {
            0
        };
        selected[n] = (i as u16, k);
        n += 1;
    }
    let selected = &selected[..n];
    if group.is_some() {
        for &(_, k) in selected {
            dense[k as usize].get_or_insert_with(|| {
                *dense_count += 1;
                vec![Acc::default(); inputs.len()]
            });
        }
    }
    for (j, input) in inputs.iter().enumerate() {
        if matches!(input.op, Aggregate::Key(_)) {
            continue;
        }
        let left = input.left.map(|idx| &columns[idx].data);
        let right = input.multiply.map(|idx| &columns[idx].data);
        for &(row, k) in selected {
            let i = row as usize;
            let mut x = 1;
            if let Some(values) = left {
                let Some(v) = values[i] else { continue };
                x = v.mantissa() as i64;
            }
            if let Some(values) = right {
                let Some(v) = values[i] else { continue };
                x = x.checked_mul(v.mantissa() as i64)?;
            }
            let cell = if group.is_some() {
                &mut dense[k as usize].as_mut().unwrap()[j]
            } else {
                &mut global[j]
            };
            cell.integer = match input.op {
                // With nonnegative terms an overflow in any partial also
                // overflows the ordered sum. Otherwise retry serially.
                Aggregate::Sum if PARTIAL && x < 0 => return None,
                Aggregate::Sum => cell.integer.checked_add(x)?,
                Aggregate::Min if cell.n > 0 => cell.integer.min(x),
                Aggregate::Max if cell.n > 0 => cell.integer.max(x),
                _ => x,
            };
            cell.n += 1;
        }
    }
    Some(true)
}

// Limit fan-out across the process, including when unrelated stores scan.
static REDUCERS: [Mutex<()>; 3] = [const { Mutex::new(()) }; 3];

struct Partial {
    global: Vec<Acc>,
    dense: Vec<Option<Vec<Acc>>>,
}
impl Partial {
    fn new(width: usize, grouped: bool) -> Self {
        Self {
            global: vec![Acc::default(); width],
            dense: vec![None; if grouped { 256 } else { 0 }],
        }
    }
    fn merge(&mut self, other: Self, inputs: &[Input]) -> Option<()> {
        let merge = |left: &mut [Acc], right: Vec<Acc>| {
            for ((l, r), input) in left.iter_mut().zip(right).zip(inputs) {
                if r.n == 0 {
                    continue;
                }
                l.integer = match input.op {
                    Aggregate::Sum => l.integer.checked_add(r.integer)?,
                    Aggregate::Min if l.n > 0 => l.integer.min(r.integer),
                    Aggregate::Max if l.n > 0 => l.integer.max(r.integer),
                    _ => r.integer,
                };
                l.n += r.n;
            }
            Some(())
        };
        merge(&mut self.global, other.global)?;
        for (l, r) in self.dense.iter_mut().zip(other.dense) {
            if let Some(r) = r {
                if let Some(l) = l {
                    merge(l, r)?
                } else {
                    *l = Some(r)
                }
            }
        }
        Some(())
    }
}

fn parallel_fold(
    tx: &Txn,
    blocks: &Blocks,
    filter: Option<(usize, Decimal)>,
    group: Option<usize>,
    inputs: &[Input],
) -> Result<Option<Partial>> {
    let Some(_slot) = REDUCERS.iter().find_map(|s| s.try_lock().ok()) else {
        return Ok(None);
    };
    let fold = |chunk: std::ops::Range<usize>| -> Result<Option<Partial>> {
        let mut state = Partial::new(inputs.len(), group.is_some());
        let mut count = 0;
        for index in chunk {
            let block = &blocks[index];
            tx.check_cancel()?;
            if integer_block::<true>(
                block,
                filter,
                group,
                inputs,
                &mut state.global,
                &mut state.dense,
                &mut count,
            ) != Some(true)
            {
                return Ok(None);
            }
        }
        Ok(Some(state))
    };
    std::thread::scope(|scope| {
        let stride = blocks.len().div_ceil(4);
        let mut chunks = (0..blocks.len())
            .step_by(stride)
            .map(|i| i..blocks.len().min(i + stride));
        let head = chunks.next().unwrap();
        let mut workers = Vec::new();
        for chunk in chunks {
            let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope, move || fold(chunk))
            else {
                return Ok(None);
            };
            workers.push(worker);
        }
        let mut result = fold(head)?;
        for worker in workers {
            let next = worker.join().map_err(|_| crate::Error::Unknown)??;
            if let (Some(left), Some(right)) = (&mut result, next) {
                if left.merge(right, inputs).is_none() {
                    result = None;
                }
            } else {
                result = None;
            }
        }
        Ok(result)
    })
}

// For a bounded product of text/UUID/Boolean domains, ranks address a
// group directly. Snapshot each dictionary once, never once per result.
// The extra rank represents NULL, and unused combinations have no state.
struct Axis {
    column: usize,
    ranks: Vec<usize>,
    values: Vec<V>,
}
struct DirectGroups {
    axes: Vec<Axis>,
    slots: Vec<u16>,
    cells: Vec<Acc>,
    width: usize,
    limit: Option<usize>,
}
impl DirectGroups {
    fn new(
        snapshot: &Cache,
        keys: &[usize],
        width: usize,
        order: Option<&(Vec<bool>, usize)>,
    ) -> Option<Self> {
        if keys.len() < 2 {
            return None;
        }
        let mut axes = Vec::new();
        let mut size = 1usize;
        for (i, &column) in keys.iter().enumerate() {
            let mut values = match &snapshot.fields[column].1 {
                Kind::Text(dict, _) => {
                    let symbols = dict.lock().ok()?;
                    size = size.checked_mul(symbols.values.len() + 1)?;
                    if size > 65536 {
                        return None;
                    }
                    symbols
                        .values
                        .iter()
                        .map(|(s, _)| V::String(s.to_string()))
                        .collect::<Vec<_>>()
                }
                Kind::Boolean => {
                    size = size.checked_mul(3)?;
                    if size > 65536 {
                        return None;
                    }
                    vec![V::Bool(false), V::Bool(true)]
                }
                _ => return None,
            };
            values.push(V::Null);
            let mut codes = (0..values.len()).collect::<Vec<_>>();
            if let Some((directions, _)) = order {
                codes.sort_unstable_by(|&a, &b| {
                    let ord = cmp(&values[a], &values[b]);
                    if directions[i] { ord.reverse() } else { ord }
                });
            }
            let mut ranks = vec![0; codes.len()];
            let values = codes
                .into_iter()
                .enumerate()
                .map(|(rank, code)| {
                    ranks[code] = rank;
                    values[code].take()
                })
                .collect();
            axes.push(Axis {
                column,
                ranks,
                values,
            });
        }
        Some(Self {
            axes,
            slots: vec![u16::MAX; size],
            cells: Vec::with_capacity(width * size.min(MAX_GROUPS)),
            width,
            limit: order.map(|(_, limit)| *limit),
        })
    }

    fn state(&mut self, columns: &[Arc<Chunk<Cell>>], row: usize) -> Option<&mut [Acc]> {
        let mut slot = 0;
        for axis in &self.axes {
            let code = columns[axis.column].data[row]
                .map_or(axis.ranks.len() - 1, |v| v.mantissa() as usize);
            slot = slot * axis.ranks.len() + axis.ranks[code];
        }
        let id = &mut self.slots[slot];
        if *id == u16::MAX {
            let count = self.cells.len() / self.width;
            if count >= MAX_GROUPS {
                return None;
            }
            *id = count as u16;
            self.cells
                .resize(self.cells.len() + self.width, Acc::default());
        }
        let start = usize::from(*id) * self.width;
        Some(&mut self.cells[start..start + self.width])
    }

    fn output(self, tx: &Txn, inputs: &[Input]) -> Result<Option<Output>> {
        let mut output = BTreeMap::new();
        let mut key_bytes = 0;
        let mut key = vec![V::Null; self.axes.len()];
        for (mut slot, id) in self.slots.into_iter().enumerate() {
            if id == u16::MAX {
                continue;
            }
            tx.check_cancel()?;
            // Slots are in SQL key order when the full key is ordered.
            // Still accumulate every row to preserve overflow and filter errors.
            let keep = self.limit.is_none_or(|limit| output.len() < limit);
            for (axis, dest) in self.axes.iter().zip(&mut key).rev() {
                let v = &axis.values[slot % axis.values.len()];
                slot /= axis.values.len();
                key_bytes += v.as_str().map_or(16, str::len);
                if keep {
                    dest.clone_from(v)
                }
            }
            if key_bytes > 2 << 20 {
                return Ok(None);
            }
            if keep {
                let start = usize::from(id) * self.width;
                let state = finish(inputs, &self.cells[start..start + self.width], &key)?;
                output.insert(serde_json::to_string(&key)?, state);
            }
        }
        Ok(Some(Output::Groups(output)))
    }
}

fn finish(inputs: &[Input], cells: &[Acc], key: &[V]) -> Result<StateCells> {
    inputs
        .iter()
        .zip(cells)
        .map(|(input, cell)| {
            let value = match input.op {
                Aggregate::Key(i) => key[i].clone(),
                Aggregate::Count => V::Null,
                _ if cell.n == 0 => V::Null,
                _ if input.integral => V::from(cell.integer),
                _ => serde_json::from_str(&cell.value.to_string())?,
            };
            Ok((value, cell.n))
        })
        .collect()
}

// Preselect only when ORDER BY specifies every group key in key order.
// This makes the order total. Other orders retain the row executor's
// serialized-key tie break and HAVING always runs before LIMIT.
fn key_order(q: &Inputs<'_>) -> Option<(Vec<bool>, usize)> {
    let (order, limit) = q.top?;
    if order.len() != q.keys.len() || limit > 1024 {
        return None;
    }
    let mut dirs = Vec::new();
    for (term, key) in order.iter().zip(q.keys) {
        let alias = term[0].as_str()?;
        let mut matches = q.projection.iter().filter(|(name, _, _)| *name == alias);
        let (_, "", Some(source)) = matches.next()? else {
            return None;
        };
        if key != source || matches.next().is_some() {
            return None;
        }
        dirs.push(term[1] == true);
    }
    Some((dirs, limit))
}

pub(super) fn aggregate(tx: &Txn, tab: &Table, q: Inputs<'_>) -> Result<Option<Output>> {
    let Inputs {
        filters,
        fields,
        predicates: expressions,
        ..
    } = q;
    let rows = &tab.rows;
    let pool = &tx.s.pool;
    // Immutable pages must still be checked on every scan. Keep explicitly
    // budgeted stores and version backfills on their existing charged paths.
    if rows.len() < 512
        || rows.has_split_fields()
        || rows.pending_version.is_some()
        || tab.schema.collection
        || pool.memory.is_some()
        || pool.metadata.ceiling() != u64::MAX
        || pool.transient.ceiling() != u64::MAX
        || pool.options.cache_bytes == 0
        || filters.len() > 8
    {
        return Ok(None);
    }
    let Some((mut names, mut terms)) = compile(tab, filters, fields, expressions) else {
        return Ok(None);
    };
    let Some((mut keys, mut inputs)) = bind(tab, &q, &mut names) else {
        return Ok(None);
    };
    if names.is_empty() {
        return Ok(None);
    }
    let budget = pool.scan_budget.get_or_init(|| {
        Arc::new(Budget::new(Some(
            pool.options.cache_bytes.min(8 << 20) as u64
        )))
    });
    let slot = rows.scan_columns.0.get_or_init(Default::default);
    let current = slot.lock().map_err(|_| crate::Error::Unknown)?.clone();
    // A second pass over a narrow checkpoint costs substantially more
    // than taking the remaining small fixed-width fields while decoding.
    // Only speculate for unrestricted readers with ample cache headroom.
    let requested = names.len();
    if q.full_read
        && current.fields.is_empty()
        && rows.pages() >= 16
        && rows.pending() == 0
        && tab.schema.fields.len() <= 8
    {
        let spare = budget.available() as usize;
        let estimate = rows
            .len()
            .saturating_mul(96 + size_of::<Cell>() * (requested + 2));
        if estimate <= spare / 4 * 3
            && rows.len().saturating_mul(2 * size_of::<Cell>()) <= spare / 4
        {
            for (name, ty) in &tab.schema.fields {
                if name != &tab.schema.pk
                    && matches!(ty.as_str(), "int" | "bigint" | "bool" | "boolean")
                    && !names.contains(name)
                {
                    names.push(name.clone());
                    if names.len() == requested + 2 {
                        break;
                    }
                }
            }
        }
    }
    let mut mapping = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        if let Some(i) = current.fields.iter().position(|(field, _)| *field == name) {
            mapping.push(i);
        } else {
            mapping.push(current.fields.len() + missing.len());
            let kind = match tab.schema.fields[&name].as_str() {
                "int" | "bigint" => Kind::Integer,
                "bool" | "boolean" => Kind::Boolean,
                "text" | "varchar" | "uuid" => Kind::Text(Default::default(), budget.clone()),
                _ => Kind::Number,
            };
            missing.push((name, kind));
        }
    }
    for term in &mut terms {
        term.left = mapping[term.left];
        term.multiply = term.multiply.map(|i| mapping[i]);
    }
    let warm = missing.is_empty();
    let arrival = rows.scan_arrival();
    let snapshot = if warm {
        current
    } else {
        let mut next = (*current).clone();
        next.fields.extend(missing);
        if !populate(tx, rows, &mut next, current.fields.len(), budget)? {
            if next.fields.len() <= requested || !current.fields.is_empty() {
                return Ok(None);
            }
            // Long primary keys can exceed the estimate. Retry only the
            // requested columns, releasing all partial chunks first.
            next.blocks.clear();
            next.fields.truncate(requested);
            if !populate(tx, rows, &mut next, 0, budget)? {
                return Ok(None);
            }
        }
        let next = Arc::new(next);
        let mut guard = slot.lock().map_err(|_| crate::Error::Unknown)?;
        if Arc::ptr_eq(&guard, &current) {
            *guard = next.clone();
        }
        next
    };
    for input in &mut inputs {
        input.left = input.left.map(|i| mapping[i]);
        input.multiply = input.multiply.map(|i| mapping[i]);
        let integer = |i: usize| matches!(snapshot.fields[i].1, Kind::Integer);
        input.integral = input.left.is_some_and(integer) && input.multiply.is_none_or(integer);
    }
    for index in &mut keys {
        *index = mapping[*index];
    }
    let compute = || reduce(tx, &snapshot, &keys, &inputs, &terms, &q);
    if !warm {
        return compute();
    }
    let verify = || rows.verify_scan(arrival, || tx.check_cancel());
    if rows.len() >= 131072
        && q.full_read
        && q.top.is_none()
        && keys.len() <= 1
        && inputs
            .iter()
            .all(|i| i.integral || matches!(i.op, Aggregate::Key(_) | Aggregate::Count))
    {
        let result = snapshot
            .flights
            .run(&keys, &inputs, &terms, compute, verify)?;
        tx.check_cancel()?;
        return Ok(result);
    }
    verify()?;
    compute()
}

// Registrations belong to one immutable column snapshot. An edit, split or
// projection extension must never inherit the old snapshot's in-flight work.
#[derive(Default)]
struct Flights(Mutex<Vec<std::sync::Weak<Flight>>>);
impl Clone for Flights {
    fn clone(&self) -> Self {
        Self::default()
    }
}
struct Flight {
    keys: Vec<usize>,
    inputs: Vec<Input>,
    terms: Vec<Term>,
    result: Arc<Mutex<Option<Output>>>,
}
impl Flights {
    fn run(
        &self,
        keys: &[usize],
        inputs: &[Input],
        terms: &[Term],
        compute: impl FnOnce() -> Result<Option<Output>>,
        verify: impl FnOnce() -> Result<()>,
    ) -> Result<Option<Output>> {
        let mut active = self.0.lock().map_err(|_| crate::Error::Unknown)?;
        active.retain(|w| w.strong_count() > 0);
        let shared = active
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find(|f| f.keys == keys && f.inputs == inputs && f.terms == terms)
            .map(|f| f.result.clone());
        if let Some(result) = shared {
            drop(active);
            verify()?;
            let ready = result.lock().map_err(|_| crate::Error::Unknown)?.clone();
            // The producer may have cancelled or taken the ordinary fallback.
            return if ready.is_some() {
                Ok(ready)
            } else {
                compute()
            };
        }
        let result = Arc::new(Mutex::new(None));
        let mut ready = result.lock().map_err(|_| crate::Error::Unknown)?;
        let registration = Arc::new(Flight {
            keys: keys.to_vec(),
            inputs: inputs.to_vec(),
            terms: terms.to_vec(),
            result: result.clone(),
        });
        active.push(Arc::downgrade(&registration));
        drop(active);
        // Followers can verify while the producer reduces. Stop accepting
        // new readers before publishing. No finished result is cached.
        let output = compute();
        drop(registration);
        if Arc::strong_count(&result) > 1 {
            *ready = output.as_ref().ok().and_then(Clone::clone);
        }
        drop(ready);
        verify()?;
        output
    }
}

fn reduce(
    tx: &Txn,
    snapshot: &Cache,
    keys: &[usize],
    inputs: &[Input],
    terms: &[Term],
    q: &Inputs<'_>,
) -> Result<Option<Output>> {
    let count_star = keys.is_empty()
        && matches!(
            inputs,
            [Input {
                op: Aggregate::Count,
                left: None,
                ..
            }]
        );
    let order = key_order(q);
    let mut direct = DirectGroups::new(snapshot, keys, inputs.len(), order.as_ref());
    let mut global = vec![Acc::default(); inputs.len()];
    let mut groups = std::collections::HashMap::<Vec<Option<i64>>, Vec<Acc>>::new();
    // A dense single key is common for categories and symbol codes.
    // Avoid allocating or hashing a tuple on every matching row.
    let mut dense: Vec<Option<Vec<Acc>>> = vec![None; if keys.len() == 1 { 256 } else { 0 }];
    let mut dense_count = 0;
    let mut tuple = Vec::with_capacity(keys.len());
    let integer_blocks = !count_star
        && keys.len() <= 1
        && inputs
            .iter()
            .all(|i| i.integral || matches!(i.op, Aggregate::Key(_) | Aggregate::Count))
        && (terms.is_empty()
            || matches!(
                terms,
                [Term {
                    op: Op::Eq,
                    multiply: None,
                    ..
                }]
            ));
    let blocks = &snapshot.blocks;
    let mut remaining = blocks.len();
    if integer_blocks
        && blocks.len() >= 1024
        && let Some(partial) = parallel_fold(
            tx,
            blocks,
            terms.first().map(|t| (t.left, t.rhs)),
            keys.first().copied(),
            inputs,
        )?
    {
        global = partial.global;
        dense = partial.dense;
        dense_count = dense.iter().flatten().count();
        remaining = 0;
    }
    for block in blocks.iter().take(remaining) {
        tx.check_cancel()?;
        if integer_blocks && groups.is_empty() {
            match integer_block::<false>(
                block,
                terms.first().map(|t| (t.left, t.rhs)),
                keys.first().copied(),
                inputs,
                &mut global,
                &mut dense,
                &mut dense_count,
            ) {
                Some(true) => continue,
                Some(false) => (), // A sparse or NULL group key needs the general loop.
                None => return Ok(None),
            }
        }
        let columns = &block.data;
        'row: for i in 0..block.keys.data.len() {
            for term in terms {
                let Some(mut value) = columns[term.left].data[i] else {
                    continue 'row;
                };
                if let Some(index) = term.multiply {
                    let Some(other) = columns[index].data[i] else {
                        continue 'row;
                    };
                    value = value
                        .checked_mul(other)
                        .ok_or_else(|| invalid("arithmetic overflow"))?;
                }
                if !match term.op {
                    Op::Eq => value == term.rhs,
                    Op::Ne => value != term.rhs,
                    Op::Lt => value < term.rhs,
                    Op::Le => value <= term.rhs,
                    Op::Gt => value > term.rhs,
                    Op::Ge => value >= term.rhs,
                } {
                    continue 'row;
                }
            }
            if count_star {
                global[0].n += 1;
                continue;
            }
            let cells: &mut [Acc] = if let Some(direct) = &mut direct {
                let Some(state) = direct.state(columns, i) else {
                    return Ok(None);
                };
                state
            } else if keys.is_empty() {
                &mut global
            } else if let [index] = keys
                && let Some(v) = columns[*index].data[i]
                && let Ok(k) = u8::try_from(v.mantissa())
            {
                let slot = &mut dense[k as usize];
                if slot.is_none() {
                    if dense_count + groups.len() >= MAX_GROUPS {
                        return Ok(None);
                    }
                    dense_count += 1;
                }
                slot.get_or_insert_with(|| vec![Acc::default(); inputs.len()])
            } else {
                tuple.clear();
                for &index in keys {
                    // Bound keys are integers, booleans or column-local symbol IDs.
                    tuple.push(columns[index].data[i].map(|v| v.mantissa() as i64));
                }
                if let Some(group) = groups.get_mut(&tuple) {
                    group
                } else {
                    if dense_count + groups.len() >= MAX_GROUPS {
                        return Ok(None);
                    }
                    groups
                        .entry(tuple.clone())
                        .or_insert_with(|| vec![Acc::default(); inputs.len()])
                }
            };
            for (input, cell) in inputs.iter().zip(cells) {
                if matches!(input.op, Aggregate::Key(_)) {
                    continue;
                }
                if matches!(input.op, Aggregate::Count) {
                    cell.n +=
                        u64::from(input.left.is_none_or(|idx| columns[idx].data[i].is_some()));
                    continue;
                }
                let Some(mut value) = input
                    .left
                    .map_or(Some(Decimal::ONE), |index| columns[index].data[i])
                else {
                    continue;
                };
                // An overflowing integral partial must use the ordinary
                // executor, which can promote the expression to decimal.
                if input.integral {
                    let mut x = value.mantissa() as i64;
                    if let Some(index) = input.multiply {
                        let Some(y) = columns[index].data[i] else {
                            continue;
                        };
                        let Some(product) = x.checked_mul(y.mantissa() as i64) else {
                            return Ok(None);
                        };
                        x = product;
                    }
                    cell.integer = match input.op {
                        _ if cell.n == 0 => x,
                        Aggregate::Min => cell.integer.min(x),
                        Aggregate::Max => cell.integer.max(x),
                        _ => {
                            let Some(sum) = cell.integer.checked_add(x) else {
                                return Ok(None);
                            };
                            sum
                        }
                    };
                    cell.n += 1;
                    continue;
                }
                if let Some(index) = input.multiply {
                    let Some(rhs) = columns[index].data[i] else {
                        continue;
                    };
                    value = value
                        .checked_mul(rhs)
                        .ok_or_else(|| invalid("arithmetic overflow"))?
                        .normalize();
                }
                cell.value = match input.op {
                    Aggregate::Count | Aggregate::Key(_) => cell.value,
                    _ if cell.n == 0 => value,
                    Aggregate::Min if value < cell.value => value,
                    Aggregate::Max if value > cell.value => value,
                    Aggregate::Sum => cell
                        .value
                        .checked_add(value)
                        .ok_or_else(|| invalid("overflow"))?,
                    _ => cell.value,
                };
                cell.n += 1;
            }
        }
    }
    if let Some(direct) = direct {
        return direct.output(tx, inputs);
    }
    if keys.is_empty() {
        return Ok(Some(Output::Global(finish(inputs, &global, &[])?)));
    }
    let mut output = BTreeMap::new();
    let mut key_bytes = 0;
    let mut decoded = Vec::with_capacity(groups.len() + dense_count);
    let compact = dense
        .into_iter()
        .enumerate()
        .filter_map(|(i, state)| Some((vec![Some(i as i64)], state?)));
    for (tuple, cells) in groups.into_iter().chain(compact) {
        let key = keys
            .iter()
            .zip(tuple)
            .map(|(&idx, value)| snapshot.fields[idx].1.decode(value))
            .collect::<Result<Vec<_>>>()?;
        key_bytes += key
            .iter()
            .map(|v| v.as_str().map_or(16, str::len))
            .sum::<usize>();
        if key_bytes > 2 << 20 {
            return Ok(None);
        }
        decoded.push((key, cells));
    }
    if let Some((directions, limit)) = order
        && limit < decoded.len()
    {
        decoded.select_nth_unstable_by(limit, |(a, _), (b, _)| {
            for ((x, y), desc) in a.iter().zip(b).zip(&directions) {
                let ord = cmp(x, y);
                if !ord.is_eq() {
                    return if *desc { ord.reverse() } else { ord };
                }
            }
            std::cmp::Ordering::Equal
        });
        decoded.truncate(limit);
    }
    for (key, cells) in decoded {
        let encoded = serde_json::to_string(&key)?;
        output.insert(encoded, finish(inputs, &cells, &key)?);
    }
    Ok(Some(Output::Groups(output)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_directory_shares_untouched_batches_across_edits_and_splits() {
        let budget = Arc::new(Budget::new(Some(8 << 20)));
        let mut original = Cache {
            fields: vec![("n".into(), Kind::Integer)],
            ..Cache::default()
        };
        // Enough batches to cross directory leaves. The middle batch is
        // full, so inserting inside it forces a split.
        for b in 0..192 {
            let count = if b == 90 { WIDTH * 2 } else { 1 };
            let keys = (0..count)
                .map(|i| format!("{b:03}-{i:04}").into_boxed_str())
                .collect();
            original.blocks.push_back(Arc::new(Batch {
                keys: key_chunk(keys, &budget).unwrap(),
                data: vec![Chunk::new(vec![Some(Decimal::ONE); count], 0, &budget).unwrap()],
            }));
        }
        let row: Record = serde_json::from_str(r#"{"n":2}"#).unwrap();
        let changed = original
            .change("090-0511", true, Some(&row), &budget)
            .unwrap();
        for (i, (a, b)) in original.blocks.iter().zip(&changed.blocks).enumerate() {
            assert_eq!(Arc::ptr_eq(a, b), i != 90);
        }
        assert_eq!(original.blocks[90].data[0].data[511], Some(Decimal::ONE));
        assert_eq!(changed.blocks[90].data[0].data[511], Some(Decimal::from(2)));
        let split = changed
            .change("090-0000a", false, Some(&row), &budget)
            .unwrap();
        assert_eq!(split.blocks.len(), 193);
        assert!(Arc::ptr_eq(&original.blocks[91], &split.blocks[92]));
        assert_eq!(&*split.blocks[91].keys.data[256], "090-0511");
        assert_eq!(split.blocks[91].data[0].data[256], Some(Decimal::from(2)));
        let deleted = split.change("000-0000", true, None, &budget).unwrap();
        assert!(Arc::ptr_eq(&deleted.blocks[0], &original.blocks[1]));
        let appended = deleted
            .change("999-0000", false, Some(&row), &budget)
            .unwrap();
        assert_eq!(&*appended.blocks.back().unwrap().keys.data[1], "999-0000");
        assert_eq!(original.blocks.len(), 192);
    }

    #[test]
    fn concurrent_reductions_verify_independently_and_expire() -> Result<()> {
        let flights = Flights::default();
        let other_snapshot = flights.clone();
        let compute = || Ok(Some(Output::Global(vec![(V::from(5), 1)])));
        let (entered, wait) = std::sync::mpsc::channel();
        let (verified, resume) = std::sync::mpsc::channel();
        std::thread::scope(|s| -> Result<()> {
            let f = &flights;
            let head = s.spawn(move || {
                f.run(
                    &[],
                    &[],
                    &[],
                    || {
                        entered.send(()).unwrap();
                        resume
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                        compute()
                    },
                    || Ok(()),
                )
            });
            wait.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            // Even while a matching producer is active, other snapshots
            // and filters must perform their own independent reductions.
            let isolated = flights.clone();
            assert!(
                isolated
                    .run(&[], &[], &[], || Ok(None), || Ok(()))?
                    .is_none()
            );
            let predicate = Term {
                left: 0,
                multiply: None,
                op: Op::Eq,
                rhs: Decimal::ONE,
            };
            assert!(
                f.run(&[], &[], &[predicate], || Ok(None), || Ok(()))?
                    .is_none()
            );
            assert!(
                f.run(
                    &[],
                    &[],
                    &[],
                    || panic!("duplicate scan"),
                    || Err(crate::Error::Unknown)
                )
                .is_err()
            );
            let follower = s.spawn(move || {
                f.run(
                    &[],
                    &[],
                    &[],
                    || panic!("duplicate scan"),
                    || {
                        verified.send(()).unwrap();
                        Ok(())
                    },
                )
            });
            assert!(matches!(follower.join().unwrap()?,Some(Output::Global(v)) if v[0].0==5));
            head.join().unwrap()?;
            Ok(())
        })?;
        // Never reuse a previous result, even if the bindings are identical.
        for f in [&flights, &other_snapshot] {
            assert!(f.run(&[], &[], &[], || Ok(None), || Ok(()))?.is_none());
        }
        Ok(())
    }

    #[test]
    fn parallel_partial_handles_absent_groups_nulls_and_overflow() {
        let inputs = [
            Aggregate::Sum,
            Aggregate::Min,
            Aggregate::Max,
            Aggregate::Count,
        ]
        .map(|op| Input {
            op,
            integral: true,
            left: Some(0),
            multiply: None,
        });
        let cells = |x| {
            vec![
                Acc {
                    integer: x,
                    n: 1,
                    ..Default::default()
                };
                4
            ]
        };
        let mut a = Partial::new(4, true);
        a.dense[0] = Some(cells(3));
        let mut b = Partial::new(4, true);
        b.dense[0] = Some(cells(8));
        b.dense[1] = Some(cells(12));
        b.dense[0].as_mut().unwrap()[2].n = 0;
        a.merge(b, &inputs).unwrap();
        let row = a.dense[0].as_ref().unwrap();
        assert_eq!(
            (row[0].integer, row[1].integer, row[2].integer, row[3].n),
            (11, 3, 3, 2)
        );
        assert_eq!(a.dense[1].as_ref().unwrap()[0].integer, 12);
        let mut c = Partial::new(4, true);
        c.dense[0] = Some(cells(i64::MAX));
        assert!(a.merge(c, &inputs).is_none());
    }
}

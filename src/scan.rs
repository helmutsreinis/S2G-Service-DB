//! Snapshot-local, typed inputs for repeated numeric/boolean counts.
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
#[derive(Clone, Default)]
struct Cache {
    fields: Vec<(String, bool)>,
    blocks: Vec<Batch>,
}
type Slot = Arc<Mutex<Arc<Cache>>>;
#[derive(Default, Clone)]
pub(crate) struct Columns(OnceLock<Slot>);

fn cell(v: Option<&V>, boolean: bool) -> Option<Cell> {
    match v {
        None | Some(V::Null) => Some(None),
        Some(v) => number(v, boolean).map(Some),
    }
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
            .partition_point(|b| b.keys.data.last().is_some_and(|k| k.as_ref() < key))
            .min(self.blocks.len() - 1);
        let block = &self.blocks[b];
        let pos = block.keys.data.binary_search_by(|k| k.as_ref().cmp(key));
        if old != pos.is_ok() || (!old && new.is_none()) {
            return None;
        }
        let at = pos.unwrap_or_else(|i| i);
        let mut result = self.clone();
        let mut next = block.clone();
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
        for (i, (field, boolean)) in self.fields.iter().enumerate() {
            let source = &block.data[i].data;
            let value = if let Some(row) = new {
                cell(row.get(field), *boolean)?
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
            result.blocks.insert(b + 1, right);
        }
        result.blocks[b] = next;
        Some(result)
    }
}

// Scratch contains serialized Records with validated field names. Decode
// only requested values, skipping long strings and nested JSON in place.
struct Projection<'a> {
    fields: &'a [&'a str],
    values: &'a mut [V],
}
impl<'de> serde::de::Visitor<'de> for Projection<'_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a scratch record")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<(), A::Error> {
        self.values.fill(V::Null);
        let mut found = 0;
        while let Some(k) = map.next_key::<&str>()? {
            if found < self.fields.len()
                && let Some(i) = self.fields.iter().position(|&s| s == k)
            {
                self.values[i] = map.next_value()?;
                found += 1;
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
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
    n.as_i64().map(Decimal::from).or_else(|| dec(v))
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
    use crate::pages::RowRef;
    let missing = &cache.fields[first..];
    let fields = missing
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    let mut values = vec![V::Null; fields.len()];
    let mut deferred = Vec::new();
    let mut entries = rows.entries();
    let mut remaining = rows.len();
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
                        for (i, (field, boolean)) in missing.iter().enumerate() {
                            let Some(value) = cell(row.get(field), *boolean) else {
                                return Ok(false);
                            };
                            Arc::get_mut(&mut data[i]).unwrap().data[j] = value;
                        }
                    } else {
                        deferred.push((body, b, j));
                    }
                }
                RowRef::Disk(block, i) => {
                    if !project(
                        block.frame(i).2,
                        &fields,
                        &mut values,
                        missing,
                        &mut data,
                        j,
                    )? {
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
            cache.blocks.push(Batch { keys, data });
        } else {
            cache.blocks[b].data.extend(data);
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
            &fields,
            &mut values,
            missing,
            &mut cache.blocks[b].data[first..],
            j,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn project(
    bytes: &[u8],
    fields: &[&str],
    values: &mut [V],
    missing: &[(String, bool)],
    data: &mut [Arc<Chunk<Cell>>],
    j: usize,
) -> Result<bool> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    serde::Deserializer::deserialize_map(&mut de, Projection { fields, values })?;
    de.end()?;
    for (i, (_, boolean)) in missing.iter().enumerate() {
        let Some(value) = cell(Some(&values[i]), *boolean) else {
            return Ok(false);
        };
        // Only newly allocated columns are populated, before publication.
        Arc::get_mut(&mut data[i]).unwrap().data[j] = value;
    }
    Ok(true)
}

pub(super) fn count(
    tx: &Txn,
    tab: &Table,
    filters: &[V],
    fields: &[(bool, String)],
    expressions: &BTreeMap<usize, Bound<'_>>,
) -> Result<Option<u64>> {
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
        || !(1..=8).contains(&filters.len())
    {
        return Ok(None);
    }
    let Some((names, mut terms)) = compile(tab, filters, fields, expressions) else {
        return Ok(None);
    };
    let budget = pool.scan_budget.get_or_init(|| {
        Arc::new(Budget::new(Some(
            pool.options.cache_bytes.min(8 << 20) as u64
        )))
    });
    let slot = rows.scan_columns.0.get_or_init(Default::default);
    let current = slot.lock().map_err(|_| crate::Error::Unknown)?.clone();
    let mut mapping = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        if let Some(i) = current.fields.iter().position(|(field, _)| *field == name) {
            mapping.push(i);
        } else {
            mapping.push(current.fields.len() + missing.len());
            let boolean = matches!(tab.schema.fields[&name].as_str(), "bool" | "boolean");
            missing.push((name, boolean));
        }
    }
    for term in &mut terms {
        term.left = mapping[term.left];
        term.multiply = term.multiply.map(|i| mapping[i]);
    }
    let snapshot = if missing.is_empty() {
        rows.verify_scan(|| tx.check_cancel())?;
        current
    } else {
        let mut next = (*current).clone();
        next.fields.extend(missing);
        if !populate(tx, rows, &mut next, current.fields.len(), budget)? {
            return Ok(None);
        }
        let next = Arc::new(next);
        let mut guard = slot.lock().map_err(|_| crate::Error::Unknown)?;
        if Arc::ptr_eq(&guard, &current) {
            *guard = next.clone();
        }
        next
    };
    let mut count = 0;
    for block in &snapshot.blocks {
        tx.check_cancel()?;
        let columns = &block.data;
        'row: for i in 0..block.keys.data.len() {
            for term in &terms {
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
            count += 1;
        }
    }
    Ok(Some(count))
}

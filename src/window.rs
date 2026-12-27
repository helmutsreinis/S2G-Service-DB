//! Stable external merge. Equal keys retain input order across run boundaries.
//! Temporary files belong to the query or the pinned transaction, never the WAL.
use super::*;
use crate::{Error, pool::Pool};
use std::{
    cmp::Ordering,
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, Write},
};

const MEMORY: usize = 1 << 20;
const FRAME: usize = 64 << 20;
type Entry = (Vec<V>, V);

pub(super) struct Charge {
    pool: Arc<Pool>,
    _buffer: crate::budget::QueryCharge,
    bytes: u64,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.pool.temp.release(self.bytes);
    }
}
pub(super) struct Writer {
    file: BufWriter<File>,
    charge: Charge,
}
impl Writer {
    pub fn new(tx: &Txn) -> Result<Self> {
        let mut buffer = crate::budget::QueryCharge::default();
        buffer.resize(&tx.s.pool, 65536)?;
        Ok(Self {
            file: BufWriter::with_capacity(65536, tempfile::tempfile()?),
            charge: Charge {
                pool: tx.s.pool.clone(),
                _buffer: buffer,
                bytes: 0,
            },
        })
    }
    pub fn put(&mut self, item: &Entry) -> Result<()> {
        let _encoded = if self.charge.pool.transient.ceiling() != u64::MAX {
            let mut count = crate::snapshots::Count::default();
            serde_json::to_writer(&mut count, item)?;
            self.charge.pool.transient.transient(count.0 as usize)?
        } else {
            None
        };
        let data = serde_json::to_vec(item)?;
        if data.len() > FRAME {
            fail!("sort record too large")
        }
        let bytes = data.len() as u64 + 8;
        self.charge.pool.temp.take_disk(bytes)?;
        self.charge.bytes += bytes;
        self.file.write_all(&(data.len() as u32).to_le_bytes())?;
        self.file.write_all(&crc32fast::hash(&data).to_le_bytes())?;
        self.file.write_all(&data)?;
        Ok(())
    }
    pub fn finish(mut self) -> Result<Run> {
        self.file.flush()?;
        let mut f = self.file.into_inner().map_err(|e| e.into_error())?;
        f.rewind()?;
        Ok(Run::Disk(
            BufReader::with_capacity(65536, f),
            self.charge,
            0,
        ))
    }
}
pub(super) enum Run {
    Memory(std::vec::IntoIter<Entry>, crate::budget::QueryCharge),
    Disk(BufReader<File>, Charge, u64),
}
impl Run {
    pub fn rewind(&mut self) -> Result<()> {
        let Self::Disk(f, _, pos) = self else {
            fail!("expected join partition")
        };
        f.rewind()?;
        *pos = 0;
        Ok(())
    }
    pub fn take(&mut self) -> Result<Option<Entry>> {
        let Self::Disk(f, charge, pos) = self else {
            if let Self::Memory(it, _charge) = self {
                return Ok(it.next());
            }
            return Err(Error::Unknown);
        };
        if *pos == charge.bytes {
            return Ok(None);
        }
        let mut word = [0; 4];
        f.read_exact(&mut word)?;
        let n = u32::from_le_bytes(word) as usize;
        if n > FRAME || *pos + 8 + n as u64 > charge.bytes {
            fail!("invalid temporary frame")
        }
        f.read_exact(&mut word)?;
        let _frame = charge.pool.transient.transient(n)?;
        let mut bytes = vec![0; n];
        f.read_exact(&mut bytes)?;
        if crc32fast::hash(&bytes) != u32::from_le_bytes(word) {
            fail!("temporary checksum mismatch")
        }
        *pos += 8 + n as u64;
        Ok(Some(serde_json::from_slice(&bytes)?))
    }
}

#[derive(Default)]
pub(super) struct Sorter {
    charge: crate::budget::QueryCharge,
    pub top: Option<usize>,
    pub names_size: usize,
    directions: Vec<bool>,
    block: Vec<Entry>,
    bytes: usize,
    levels: Vec<Option<Run>>,
    pub spills: usize,
}
fn compare(a: &Entry, b: &Entry, dirs: &[bool]) -> Ordering {
    for ((x, y), desc) in a.0.iter().zip(&b.0).zip(dirs) {
        let order = cmp(x, y);
        if !order.is_eq() {
            return if *desc { order.reverse() } else { order };
        }
    }
    Ordering::Equal
}
impl Sorter {
    pub fn new(directions: Vec<bool>) -> Self {
        Self {
            directions,
            ..Default::default()
        }
    }
    pub fn push(&mut self, tx: &Txn, keys: Vec<V>, row: V) -> Result<()> {
        let entry = (keys, row);
        let size = if self.names_size > 0 {
            3 + array_size(&entry.0)? + result_size(&entry.1)? + self.names_size
        } else {
            let mut size = crate::snapshots::Count::default();
            serde_json::to_writer(&mut size, &entry)?;
            size.0 as usize
        };
        if size > FRAME {
            fail!("sort record too large")
        }
        let n = size + size_of::<Entry>() + entry.0.len() * size_of::<V>();
        // The global first K cannot contain a record ranked after K
        // in its own run. Stable ordering keeps earlier ties first.
        if let Some(k) = self.top
            && self.block.len() > k
            && (self.bytes + n > MEMORY || self.block.len() >= 4096)
        {
            self.sort();
            self.block.truncate(k);
            let mut retained = crate::snapshots::Count::default();
            for item in &self.block {
                serde_json::to_writer(&mut retained, item)?;
                retained.0 +=
                    (self.names_size + size_of::<Entry>() + item.0.len() * size_of::<V>()) as u64;
            }
            self.bytes = retained.0 as usize;
        }
        if !self.block.is_empty() && (self.bytes + n > MEMORY || self.block.len() >= 4096) {
            self.flush(tx)?;
        }
        if let Err(e) = self.charge.resize(&tx.s.pool, self.bytes + n) {
            if self.block.is_empty() {
                return Err(e);
            }
            self.flush(tx)?;
            self.charge.resize(&tx.s.pool, n)?;
        }
        self.bytes += n;
        self.block.push(entry);
        Ok(())
    }
    fn sort(&mut self) {
        if !self.directions.is_empty() {
            self.block.sort_by(|a, b| compare(a, b, &self.directions));
        }
    }
    fn merge(&self, tx: &Txn, mut left: Run, mut right: Run) -> Result<Run> {
        let mut w = Writer::new(tx)?;
        let mut a = left.take()?;
        let mut b = right.take()?;
        while a.is_some() || b.is_some() {
            tx.check_cancel()?;
            let first = match (&a, &b) {
                (Some(x), Some(y)) => !compare(x, y, &self.directions).is_gt(),
                _ => a.is_some(),
            };
            let (item, run) = if first {
                (&mut a, &mut left)
            } else {
                (&mut b, &mut right)
            };
            w.put(item.as_ref().ok_or(Error::Unknown)?)?;
            *item = run.take()?;
        }
        w.finish()
    }
    fn flush(&mut self, tx: &Txn) -> Result<()> {
        self.sort();
        let mut w = Writer::new(tx)?;
        for entry in self.block.drain(..) {
            tx.check_cancel()?;
            w.put(&entry)?;
        }
        self.bytes = 0;
        self.charge = Default::default();
        self.spills += 1;
        let mut run = w.finish()?;
        for i in 0..self.levels.len() {
            let Some(left) = self.levels[i].take() else {
                self.levels[i] = Some(run);
                return Ok(());
            };
            run = self.merge(tx, left, run)?;
        }
        self.levels.push(Some(run));
        Ok(())
    }
    pub fn finish(mut self, tx: &Txn) -> Result<Cursor> {
        self.sort();
        let mut run = Run::Memory(
            std::mem::take(&mut self.block).into_iter(),
            std::mem::take(&mut self.charge),
        );
        for older in std::mem::take(&mut self.levels).into_iter().flatten() {
            run = self.merge(tx, older, run)?;
        }
        Ok(Cursor {
            run,
            pending: None,
            position: 0,
            identity: String::new(),
        })
    }
}
pub(crate) struct Cursor {
    run: Run,
    pending: Option<Entry>,
    pub position: usize,
    pub identity: String,
}
impl Cursor {
    pub fn next(&mut self) -> Result<Option<Entry>> {
        if self.pending.is_some() {
            return Ok(self.pending.take());
        }
        self.run.take()
    }
    pub fn put_back(&mut self, entry: Entry) {
        self.pending = Some(entry);
    }
}

// Preserve input order within a group, including for checked decimal
// addition. Only the current group's accumulator is needed during merge.
pub(super) fn accumulate(acc: &mut [(V, u64)], cols: &[V], values: V) -> Result<()> {
    let V::Array(values) = values else {
        fail!("invalid group record")
    };
    if values.len() != cols.len() {
        fail!("invalid group width")
    }
    for ((c, (cur, n)), v) in cols.iter().zip(acc).zip(values) {
        if v.is_null() {
            continue;
        }
        *n += 1;
        match text(c, "fn")? {
            "count" | "count_distinct" | "has_rows" => (),
            "bool_and" | "bool_or" => {
                let x = v
                    .as_bool()
                    .ok_or_else(|| invalid("boolean aggregate input"))?;
                let and = c["fn"] == "bool_and";
                let old = cur.as_bool().unwrap_or(and);
                *cur = json!(if and { old && x } else { old || x });
            }
            "var_pop" | "stddev_pop" => {
                // Welford state is included in the partial group when spilling.
                let x = v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| invalid("numeric input"))?;
                let mean = cur[0].as_f64().unwrap_or(0.0);
                let next = mean + (x - mean) / (*n as f64);
                let m2 = cur[1].as_f64().unwrap_or(0.0) + (x - mean) * (x - next);
                if !m2.is_finite() || !next.is_finite() {
                    fail!("variance overflow")
                }
                *cur = json!([next, m2]);
            }
            "sum" | "sum_zero" | "avg" => {
                // Keep integral sums exact, promoting to checked decimal on
                // overflow or a non-integer input (including fractional text).
                if let Some(x) = v.as_i64()
                    && let Some(old) = if cur.is_null() { Some(0) } else { cur.as_i64() }
                    && let Some(sum) = old.checked_add(x)
                {
                    *cur = V::from(sum);
                    continue;
                }
                let sum = dec(cur)
                    .unwrap_or_default()
                    .checked_add(dec(&v).ok_or_else(|| invalid("numeric input"))?)
                    .ok_or_else(|| invalid("overflow"))?;
                *cur = serde_json::from_str(&sum.to_string())?;
            }
            "min" if !cur.is_null() && cmp(cur, &v).is_le() => (),
            "max" if !cur.is_null() && cmp(cur, &v).is_ge() => (),
            _ => *cur = v,
        }
    }
    Ok(())
}
pub(super) fn grouped_row(cols: &[V], acc: &[(V, u64)]) -> Result<V> {
    let mut row = json!({});
    for (c, (v, n)) in cols.iter().zip(acc) {
        row[text(c, "as")?] = match text(c, "fn")? {
            "count" | "count_distinct" => json!(n),
            "var_pop" | "stddev_pop" if *n > 0 => {
                let variance =
                    v[1].as_f64().ok_or_else(|| invalid("variance state"))? / (*n as f64);
                json!(if c["fn"] == "stddev_pop" {
                    variance.sqrt()
                } else {
                    variance
                })
            }
            "has_rows" => json!(*n > 0),
            "sum_zero" if *n == 0 => json!(0),
            "avg" if *n > 0 => serde_json::from_str(
                &(dec(v).ok_or_else(|| invalid("number"))? / Decimal::from(*n)).to_string(),
            )?,
            _ => v.clone(),
        };
    }
    Ok(row)
}

pub(super) struct Ordered<'a> {
    order: &'a [V],
    having: &'a [V],
    kinds: Vec<Option<u8>>,
    pub sorter: Sorter,
    pub positions: Vec<Option<usize>>,
}
impl<'a> Ordered<'a> {
    pub fn new(order: &'a [V], having: &'a [V]) -> Self {
        Self {
            order,
            having,
            kinds: vec![None; order.len()],
            positions: Vec::new(),
            sorter: Sorter::new(order.iter().map(|term| term[1] == true).collect()),
        }
    }
    pub fn push(&mut self, tx: &Txn, row: V) -> Result<()> {
        self.push_with(tx, row, |_| fail!("order by projected field"))
    }
    pub fn push_with(
        &mut self,
        tx: &Txn,
        mut row: V,
        hidden: impl Fn(usize) -> Result<V>,
    ) -> Result<()> {
        // In-memory and spilled groups converge here, before ordering and LIMIT.
        for term in self.having {
            let value = &row[term[0].as_str().ok_or_else(|| invalid("having alias"))?];
            if !value.is_null()
                && !term[2].is_null()
                && std::mem::discriminant(value) != std::mem::discriminant(&term[2])
            {
                fail!("incompatible HAVING comparison")
            }
            if !test(
                value,
                term[1].as_str().ok_or_else(|| invalid("having operator"))?,
                &term[2],
            )? {
                return Ok(());
            }
        }
        if self.having.iter().any(|term| term[0] == "$count")
            && let Some(fields) = row.as_object_mut()
        {
            fields.remove("$count");
        }
        let mut keys = Vec::with_capacity(self.order.len());
        for (index, (term, kind)) in self.order.iter().zip(&mut self.kinds).enumerate() {
            let name = term[0].as_str().ok_or_else(|| invalid("order"))?;
            let projected = match self.positions.get(index) {
                Some(Some(slot)) => row.get(*slot),
                Some(None) => None,
                None => row.get(name),
            };
            let key = match projected {
                Some(value) => value.clone(),
                None => hidden(index)?,
            };
            let k = &key;
            if !k.is_null() {
                let ty = match k {
                    V::Bool(_) => 1,
                    V::String(_) => 2,
                    V::Number(_) => 3,
                    _ => fail!("expected scalar sort field"),
                };
                if kind.replace(ty).is_some_and(|prev| prev != ty) {
                    fail!("mixed sort types")
                }
            }
            keys.push(key);
        }
        self.sorter.push(tx, keys, row)
    }
    fn fold(&mut self, tx: &Txn, mut groups: Cursor, cols: &[V]) -> Result<()> {
        let mut current = None;
        let mut acc = vec![(V::Null, 0); cols.len()];
        while let Some((key, values)) = groups.next()? {
            tx.check_cancel()?;
            if current.as_ref().is_some_and(|prev| prev != &key) {
                self.push(tx, grouped_row(cols, &acc)?)?;
                acc.fill((V::Null, 0));
            }
            current = Some(key);
            if let V::Object(mut saved) = values {
                acc = serde_json::from_value(
                    saved
                        .remove("state")
                        .ok_or_else(|| invalid("group state"))?,
                )?;
                if acc.len() != cols.len() {
                    fail!("group state width")
                }
            } else {
                accumulate(&mut acc, cols, values)?;
            }
        }
        if current.is_some() {
            self.push(tx, grouped_row(cols, &acc)?)?;
        }
        Ok(())
    }
}

// Small integer-key reports can aggregate directly from visible records.
// On an unexpected representation or a growing group set, transfer the
// prefix to the normal grouping engine before processing the current row.
enum Input<'a> {
    Key,
    Count,
    Sum(&'a str),
}
pub(super) struct IntegerGroups<'a> {
    key: &'a str,
    inputs: Vec<Input<'a>>,
    values: Vec<Option<i64>>,
    states: BTreeMap<Option<i64>, Vec<(Decimal, u64)>>,
}
impl<'a> IntegerGroups<'a> {
    pub fn bind(
        tab: &Table,
        keys: &'a [(bool, String)],
        projection: &'a [Projection<'_>],
    ) -> Option<Self> {
        let [(false, key)] = keys else { return None };
        let integer = |c: &str| domain(tab.schema.fields.get(c)) == Some(Domain::Integer);
        if tab.schema.collection || !integer(key) || projection.len() > 16 {
            return None;
        }
        let mut inputs = Vec::new();
        for (_, fun, field) in projection {
            inputs.push(match (*fun, field) {
                ("", Some((false, c))) if c == key => Input::Key,
                ("count", None) => Input::Count,
                ("sum" | "sum_zero" | "avg", Some((false, c))) if integer(c) => Input::Sum(c),
                _ => return None,
            });
        }
        Some(Self {
            key,
            values: Vec::with_capacity(inputs.len()),
            inputs,
            states: BTreeMap::new(),
        })
    }

    pub fn push(&mut self, r: &Record) -> Result<bool> {
        let number = |name: &str| match r.get(name) {
            None | Some(V::Null) => Some(None),
            Some(V::Number(n)) if n.as_str() != "-0" => n.as_i64().map(Some),
            _ => None,
        };
        let Some(key) = number(self.key) else {
            return Ok(false);
        };
        if self.states.len() >= 64 && !self.states.contains_key(&key) {
            return Ok(false);
        }
        self.values.clear();
        for input in &self.inputs {
            self.values.push(match input {
                Input::Key => None,
                Input::Count => Some(0),
                Input::Sum(c) => {
                    let Some(v) = number(c) else { return Ok(false) };
                    v
                }
            });
        }
        let acc = self
            .states
            .entry(key)
            .or_insert_with(|| vec![(Decimal::ZERO, 0); self.inputs.len()]);
        for ((sum, n), v) in acc.iter_mut().zip(&self.values) {
            if let Some(x) = v {
                *n += 1;
                if *x != 0 {
                    *sum = sum
                        .checked_add(Decimal::from(*x))
                        .ok_or_else(|| invalid("overflow"))?;
                }
            }
        }
        Ok(true)
    }

    pub fn transfer(self, groups: &mut Groups) -> Result<()> {
        for (key, cells) in self.states {
            let mut state = Vec::with_capacity(cells.len());
            for (input, (sum, n)) in self.inputs.iter().zip(cells) {
                state.push(match input {
                    Input::Key => (json!(key), u64::from(key.is_some())),
                    Input::Sum(_) if n != 0 => (serde_json::from_str(&sum.to_string())?, n),
                    _ => (V::Null, n),
                });
            }
            // Use the ordinary serialized group key for stable order and spills.
            let encoded = serde_json::to_string(&[key])?;
            groups.bytes +=
                encoded.len() + 96 + state.len() * size_of::<(V, u64)>() + payload(&state)?;
            groups.states.insert(encoded, state);
        }
        Ok(())
    }
}

fn payload(cells: &[(V, u64)]) -> Result<usize> {
    let mut size = crate::snapshots::Count::default();
    for (v, _) in cells {
        match v {
            V::Null => (),
            V::Number(n) => size.0 += n.as_str().len() as u64,
            _ => serde_json::to_writer(&mut size, v)?,
        }
    }
    Ok(size.0 as usize)
}

// While the aggregate table fits, retain just one state per group. On
// pressure, seed a stable sort with those states before all later inputs.
#[derive(Default)]
pub(super) struct Groups {
    charge: crate::budget::QueryCharge,
    states: BTreeMap<String, Vec<(V, u64)>>,
    bytes: usize,
    tail: Option<Sorter>,
}
impl Groups {
    pub fn push(&mut self, tx: &Txn, cols: &[V], key: String, values: V) -> Result<()> {
        if let Some(tail) = &mut self.tail {
            return tail.push(tx, vec![V::String(key)], values);
        }
        let key_len = key.len();
        let acc = self.states.entry(key).or_insert_with(|| {
            self.bytes += key_len + 96 + cols.len() * size_of::<(V, u64)>();
            vec![(V::Null, 0); cols.len()]
        });
        self.bytes -= payload(acc)?;
        accumulate(acc, cols, values)?;
        self.bytes += payload(acc)?;
        self.charge.resize(&tx.s.pool, self.bytes)?;
        if self.states.len() > 1024 || self.bytes > MEMORY {
            let mut sorted = Sorter::new(vec![false]);
            for (k, state) in std::mem::take(&mut self.states) {
                tx.check_cancel()?;
                sorted.push(tx, vec![V::String(k)], json!({"state":state}))?;
            }
            self.tail = Some(sorted);
            self.charge = Default::default();
        }
        Ok(())
    }
    pub fn finish(self, tx: &Txn, cols: &[V], out: &mut Ordered<'_>) -> Result<usize> {
        if let Some(sorter) = self.tail {
            let spills = sorter.spills;
            out.fold(tx, sorter.finish(tx)?, cols)?;
            return Ok(spills);
        }
        for state in self.states.into_values() {
            tx.check_cancel()?;
            out.push(tx, grouped_row(cols, &state)?)?;
        }
        Ok(0)
    }
}

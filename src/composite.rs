//! Ordered companions for integer tuples. Ordinary posting lists retain
//! their JSON encoding for equality probes and referential integrity.
use super::*;
use crate::{
    model::{Schema, index_key},
    pool::Pool,
};
use std::fmt::Write;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Composite {
    // Distinguish a rebuilt companion from an overlay on the checkpoint cut.
    #[serde(skip)]
    pub(crate) generation: std::sync::Arc<()>,
    #[serde(default)]
    pub(crate) compact: bool,
    pub(crate) rank: Rank,
    #[serde(skip)]
    pub(crate) rows: Rows,
}

const MIN: i128 = i64::MIN as i128;
const END: i128 = i64::MAX as i128 + 1;
type Range = (i128, i128);

// A length byte followed by big-endian six-bit digits. Reverse both
// length and digits for negatives. Existing readers keep their encoding
// until the next checkpoint publishes compact pages.
fn encode(value: &str, pk: &str, compact: bool) -> Result<String> {
    let tuple = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or_else(|| invalid("rank tuple"))?;
    let mut out = String::with_capacity(32 + pk.len());
    out.push('~');
    for field in tuple.split(',').chain((!pk.starts_with('[')).then_some(pk)) {
        let n = field.parse::<i64>().map_err(|_| invalid("rank integer"))?;
        if !compact {
            write!(out, "{:016x}", (n as u64) ^ (1 << 63)).map_err(|_| invalid("rank tuple"))?;
            continue;
        }
        push_integer(&mut out, n);
    }
    out.push('\0');
    out.push_str(pk);
    Ok(out)
}

fn push_integer(out: &mut String, n: i64) {
    let mag = n.unsigned_abs();
    let width = (64 - mag.leading_zeros()).div_ceil(6) as u8;
    out.push((if n < 0 { 75 - width } else { 75 + width }) as char);
    let bits = if n < 0 { !mag } else { mag };
    for i in (0..width).rev() {
        out.push((48 + ((bits >> (i * 6)) & 63) as u8) as char);
    }
}

fn prefix(key: &str, count: usize, compact: bool) -> Result<&str> {
    let mut end = 1;
    if compact {
        for _ in 0..count {
            let code = *key
                .as_bytes()
                .get(end)
                .ok_or_else(|| invalid("short tuple"))?;
            let width = code.abs_diff(75);
            if width > 11 {
                fail!("invalid tuple width")
            }
            end += 1 + width as usize;
        }
    } else {
        end += 16 * count;
    }
    key.get(..end).ok_or_else(|| invalid("short tuple fence"))
}

fn component(key: &str, i: usize, compact: bool) -> Result<i128> {
    let at = prefix(key, i, compact)?.len();
    if compact {
        let part = &prefix(key, i + 1, true)?.as_bytes()[at..];
        let neg = part[0] < 75;
        let mut n = 0i128;
        for &digit in &part[1..] {
            if !(48..112).contains(&digit) {
                fail!("invalid tuple digit")
            }
            n = n * 64 + i128::from(if neg { 111 - digit } else { digit - 48 });
        }
        return Ok(if neg { -n } else { n });
    }
    let digits = key
        .get(at..at + 16)
        .ok_or_else(|| invalid("short tuple fence"))?;
    let bits = u64::from_str_radix(digits, 16).map_err(|_| invalid("invalid tuple fence"))?;
    Ok(((bits ^ (1 << 63)) as i64) as i128)
}

impl Composite {
    // Both representations sort by the same numeric tuple, including the
    // tie breaker. This also converts fences whose original key was deleted.
    pub(crate) fn compact_key(key: &str) -> Result<String> {
        if key.is_empty() {
            return Ok(String::new());
        }
        let (digits, pk) = key
            .split_once('\0')
            .ok_or_else(|| invalid("missing ranked membership"))?;
        if !digits.starts_with('~')
            || !(33..=81).contains(&digits.len())
            || (digits.len() - 1) % 16 != 0
        {
            fail!("invalid legacy rank")
        }
        let mut out = String::with_capacity(key.len());
        out.push('~');
        for i in 0..(digits.len() - 1) / 16 {
            push_integer(&mut out, component(digits, i, false)? as i64);
        }
        out.push('\0');
        out.push_str(pk);
        Ok(out)
    }

    pub(crate) fn compact_fences(&mut self) -> Result<()> {
        if !self.compact {
            let mut fences = OrdMap::new();
            for (k, v) in &self.rank.0 {
                let mut block = v.clone();
                block.charge = None;
                fences.insert(Self::compact_key(k)?, block);
            }
            self.rank = Rank(fences);
            self.compact = true;
        }
        Ok(())
    }

    pub(crate) fn carry_fences(
        &mut self,
        old: &Self,
        new: &Self,
        budget: &Arc<Budget>,
    ) -> Result<()> {
        use imbl::ordmap::DiffItem;
        for diff in old.rank.0.diff(&new.rank.0) {
            match diff {
                DiffItem::Add(k, b) | DiffItem::Update { new: (k, b), .. } => {
                    let mut block = b.clone();
                    block.charge = None;
                    block.reserve(budget)?;
                    self.rank.0.insert(Self::compact_key(k)?, block);
                }
                DiffItem::Remove(k, _) => {
                    self.rank.0.remove(&Self::compact_key(k)?);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn eligible(schema: &Schema, cols: &str) -> bool {
        let integer = |c: &str| {
            schema.required.contains(c)
                && matches!(
                    schema.fields.get(c).map(String::as_str),
                    Some("int" | "bigint")
                )
        };
        !schema.collection
            && (2..=4).contains(&cols.split(',').count())
            && cols.split(',').all(integer)
            && (cols == schema.pk || integer(&schema.pk))
    }
    #[cfg(test)]
    pub(crate) fn make_legacy(&mut self, source: &Rows, seq: u64, pool: &Pool) -> Result<()> {
        self.rows = Rows::default();
        for entry in source.primary_keys() {
            let key = entry?;
            let (value, pk) = key.split_once('\0').unwrap_or((&key, &key));
            self.rows
                .member_key(encode(value, pk, false)?, true, seq, pool)?;
        }
        self.rank = Rank::build(&self.rows, &pool.metadata)?;
        self.compact = false;
        Ok(())
    }

    fn build(
        source: &Rows,
        seq: u64,
        pool: &Pool,
        statement: Option<&crate::Statement>,
    ) -> Result<Self> {
        let mut rows = Rows::default();
        for entry in source.primary_keys() {
            if let Some(s) = statement {
                s.check()?;
            }
            let key = entry?;
            let (value, pk) = key.split_once('\0').unwrap_or((&key, &key));
            rows.member_key(encode(value, pk, true)?, true, seq, pool)?;
        }
        let rank = Rank::build(&rows, &pool.metadata)?;
        Ok(Self {
            generation: Default::default(),
            compact: true,
            rank,
            rows,
        })
    }
    pub(crate) fn change(
        &mut self,
        old: Option<&str>,
        new: Option<&str>,
        pk: &str,
        seq: u64,
        pool: &Pool,
    ) -> Result<bool> {
        for (value, add) in [(old, false), (new, true)] {
            if let Some(value) = value {
                let encoded = encode(value, pk, self.compact)?;
                self.rows.member_key(encoded.clone(), add, seq, pool)?;
                if !self
                    .rank
                    .update(&self.rows, &encoded, add, &pool.metadata)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    pub(crate) fn verify(&self, table: &Table, cols: &str) -> Result<()> {
        if !Self::eligible(&table.schema, cols)
            || (cols != table.schema.pk && !table.idx.contains_key(cols))
            || self.rows.len() != table.rows.len()
        {
            fail!("invalid composite directory")
        }
        self.rank.verify(&self.rows)?;
        for entry in table.rows.iter() {
            let (pk, _, r) = entry?;
            let value = index_key(&r, cols).ok_or_else(|| invalid("missing ranked tuple"))?;
            let encoded = encode(&value, &pk, self.compact)?;
            if !self.rows.contains_key(&encoded)? {
                fail!("composite membership mismatch")
            }
        }
        Ok(())
    }
}
impl Table {
    pub(crate) fn build_composites(
        &mut self,
        seq: u64,
        pool: &Pool,
        statement: Option<&crate::Statement>,
    ) -> Result<()> {
        if !(START..=MAX_BLOCKS * HALF).contains(&self.rows.len()) {
            return Ok(());
        }
        for (c, i) in std::iter::once((&self.schema.pk, &self.rows)).chain(self.idx.iter()) {
            if !self.composites.contains_key(c)
                && Composite::eligible(&self.schema, c)
                && i.len() == self.rows.len()
            {
                self.composites
                    .insert(c.clone(), Composite::build(i, seq, pool, statement)?);
            }
        }
        Ok(())
    }
}

pub(crate) struct Selection<'a> {
    pub column: &'a str,
    source: &'a Composite,
    bounds: Vec<Range>,
    desc: bool,
    switches: Vec<usize>,
}
impl<'a> Selection<'a> {
    pub(crate) fn choose(
        table: &'a Table,
        order: &[String],
        directions: &[bool],
        filters: &[(String, String, i64)],
    ) -> Option<Self> {
        if order.is_empty() || directions.len() != order.len() {
            return None;
        }
        'indexes: for (column, source) in &table.composites {
            let mut fields = column.split(',').collect::<Vec<_>>();
            if column != &table.schema.pk && !fields.contains(&table.schema.pk.as_str()) {
                fields.push(&table.schema.pk)
            }
            let mut bounds = vec![(MIN, END); fields.len()];
            for (field, op, n) in filters {
                let Some(i) = fields.iter().position(|f| *f == field) else {
                    continue 'indexes;
                };
                let (lo, hi) = &mut bounds[i];
                let v = *n as i128;
                match op.as_str() {
                    "=" => {
                        *lo = (*lo).max(v);
                        *hi = (*hi).min(v + 1);
                    }
                    "<" => *hi = (*hi).min(v),
                    "<=" => *hi = (*hi).min(v + 1),
                    ">" => *lo = (*lo).max(v + 1),
                    ">=" => *lo = (*lo).max(v),
                    _ => continue 'indexes,
                }
            }
            // Leading equality predicates make their components constant.
            let mut pos = 0;
            let desc = directions[0];
            let mut last = desc;
            let mut switches = Vec::new();
            for (requested, &direction) in order.iter().zip(directions) {
                while pos < fields.len()
                    && fields[pos] != requested
                    && bounds[pos].1 == bounds[pos].0 + 1
                {
                    pos += 1;
                }
                if fields.get(pos).copied() != Some(requested.as_str()) {
                    continue 'indexes;
                }
                if direction != last {
                    switches.push(pos);
                    last = direction;
                }
                pos += 1;
            }
            return Some(Self {
                switches,
                column,
                source,
                bounds,
                desc,
            });
        }
        None
    }

    pub(crate) fn page(
        &self,
        skip: usize,
        limit: usize,
        check: impl Fn() -> Result<()>,
    ) -> Result<Vec<String>> {
        if self.bounds.iter().any(|(lo, hi)| lo >= hi) {
            return Ok(Vec::new());
        }
        let mut page = Page {
            selection: self,
            check,
            skip,
            limit,
            result: Vec::with_capacity(limit),
            fences: self.source.rank.0.iter().collect(),
        };
        let mut pieces: Vec<_> = (0..page.fences.len()).map(Piece::Block).collect();
        if !self.desc {
            pieces.reverse()
        }
        page.walk(pieces, &self.switches, self.desc)?;
        Ok(page.result)
    }
}

// A reversal only changes order within an equal-prefix group. Keep whole
// interior fences as references and split only boundary blocks into keys.
// Each nested walk consumes its parent's run from the opposite end.
enum Piece {
    Block(usize),
    Key(String),
}
struct Page<'a, F> {
    selection: &'a Selection<'a>,
    check: F,
    skip: usize,
    limit: usize,
    result: Vec<String>,
    fences: Vec<(&'a String, &'a Block)>,
}
impl<F: Fn() -> Result<()>> Page<'_, F> {
    // At a direction change the destination stays in the same equal-prefix
    // group as the physical offset. Keep the whole group, including any
    // earlier blocks whose inclusive fences could overlap its first key.
    fn trim(&mut self, input: &mut Vec<Piece>, n: usize, desc: bool) -> Result<()> {
        let compact = self.selection.source.compact;
        let mut totals = vec![0usize];
        for piece in input.iter().rev() {
            let count = match piece {
                Piece::Key(_) => 1,
                Piece::Block(i) => {
                    (self.check)()?;
                    let (low, block) = self.fences[*i];
                    let high = self.fences.get(i + 1).map(|p| p.0.as_str());
                    match self.coverage(low, high)? {
                        None => 0,
                        Some(true) => block.len(),
                        Some(false) => {
                            let mut count = 0;
                            for k in self.selection.source.rows.rank_keys(low).take(block.len()) {
                                count += usize::from(self.matches(&k?)?);
                            }
                            count
                        }
                    }
                }
            };
            let total = totals[totals.len() - 1] + count;
            if total > self.skip {
                let mut keep = input.len() - (totals.len() - 1);
                if let Some(edge) = self.edge(piece, desc, n, compact)? {
                    while keep < input.len() {
                        if let Some(prev) = self.edge(&input[keep], !desc, n, compact)?
                            && prev != edge
                        {
                            break;
                        }
                        keep += 1;
                    }
                } else {
                    return Ok(());
                }
                self.skip -= totals[input.len() - keep];
                input.truncate(keep);
                return Ok(());
            }
            totals.push(total);
        }
        self.skip -= totals[totals.len() - 1];
        input.clear();
        Ok(())
    }

    fn edge<'b>(
        &'b self,
        piece: &'b Piece,
        upper: bool,
        n: usize,
        compact: bool,
    ) -> Result<Option<&'b str>> {
        let key = match piece {
            Piece::Key(k) => Some(k.as_str()),
            Piece::Block(i) => self
                .fences
                .get(i + usize::from(upper))
                .map(|p| p.0.as_str()),
        };
        key.filter(|k| !k.is_empty())
            .map(|k| prefix(k, n, compact))
            .transpose()
    }

    fn walk(&mut self, mut input: Vec<Piece>, switches: &[usize], desc: bool) -> Result<()> {
        let compact = self.selection.source.compact;
        if self.skip >= HALF
            && let Some(n) = switches.first()
        {
            self.trim(&mut input, *n, desc)?;
        }
        let mut group = String::new();
        let mut run = Vec::new();
        let mut count = Some(0usize);
        while self.result.len() < self.limit {
            let Some(piece) = input.pop() else { break };
            let mut size = Some(1);
            let key = match &piece {
                Piece::Key(k) => k.as_str(),
                Piece::Block(i) => {
                    (self.check)()?;
                    let (low, block) = self.fences[*i];
                    let high = self.fences.get(i + 1).map(|p| p.0.as_str());
                    let full = match self.coverage(low, high)? {
                        None => continue,
                        Some(full) => full,
                    };
                    if switches.is_empty() && full && self.skip >= block.len() {
                        self.skip -= block.len();
                        continue;
                    }
                    let whole = if let (Some(n), Some(high)) = (switches.first(), high) {
                        !low.is_empty() && prefix(low, *n, compact)? == prefix(high, *n, compact)?
                    } else {
                        false
                    };
                    if !whole {
                        let start = input.len();
                        for entry in self.selection.source.rows.rank_keys(low).take(block.len()) {
                            let k = entry?;
                            if full || self.matches(&k)? {
                                input.push(Piece::Key(k));
                            }
                        }
                        if !desc {
                            input[start..].reverse()
                        }
                        continue;
                    }
                    size = full.then_some(block.len());
                    low.as_str()
                }
            };
            if let Some((&n, rest)) = switches.split_first() {
                let current = prefix(key, n, compact)?;
                if group != current {
                    if !run.is_empty() {
                        self.finish_run(&mut run, count, rest, !desc)?;
                        count = Some(0);
                    }
                    group.clear();
                    group.push_str(current);
                }
                count = count.zip(size).map(|(a, b)| a + b);
                run.push(piece);
            } else if self.skip > 0 {
                self.skip -= 1;
            } else if let Piece::Key(k) = piece {
                self.result.push(k);
            }
        }
        if !run.is_empty() && self.result.len() < self.limit {
            self.finish_run(&mut run, count, &switches[1..], !desc)?;
        }
        Ok(())
    }

    // The order inside a skipped prefix is irrelevant. Reuse the buffer
    // for short groups, including the common case of distinct sort values.
    fn finish_run(
        &mut self,
        run: &mut Vec<Piece>,
        count: Option<usize>,
        rest: &[usize],
        desc: bool,
    ) -> Result<()> {
        if let Some(n) = count
            && self.skip >= n
        {
            self.skip -= n;
            run.clear();
        } else if matches!(run.as_slice(), [Piece::Key(_)]) {
            if let Some(Piece::Key(k)) = run.pop() {
                self.result.push(k);
            }
        } else {
            self.walk(std::mem::take(run), rest, desc)?;
        }
        Ok(())
    }

    fn matches(&self, k: &str) -> Result<bool> {
        for (i, &(lo, hi)) in self.selection.bounds.iter().enumerate() {
            if (lo, hi) != (MIN, END)
                && !(lo..hi).contains(&component(k, i, self.selection.source.compact)?)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // None excludes the block. Later components have safe extrema only
    // when the two fence keys share every earlier component.
    fn coverage(&self, low: &str, high: Option<&str>) -> Result<Option<bool>> {
        let compact = self.selection.source.compact;
        let mut full = true;
        for (p, &(lo, hi)) in self.selection.bounds.iter().enumerate() {
            if (lo, hi) == (MIN, END) {
                continue;
            }
            let Some(high) = high else {
                return Ok(Some(false));
            };
            if low.is_empty() || prefix(low, p, compact)? != prefix(high, p, compact)? {
                return Ok(Some(false));
            }
            let (a, b) = (component(low, p, compact)?, component(high, p, compact)?);
            if b < lo || a >= hi {
                return Ok(None);
            }
            full &= a >= lo && b < hi;
        }
        Ok(Some(full))
    }
}

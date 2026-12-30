use crate::{Error, Result, fail, storage::*};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use imbl::{OrdMap, OrdSet, Vector};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    path::Path,
    sync::Arc,
};

pub type Row = Map<String, V>;
pub(crate) use crate::record::Record;
pub fn invalid(s: &str) -> Error {
    Error::Invalid(s.into())
}
pub fn name(s: &str) -> Result<String> {
    if s.len() > 100 || s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        fail!("invalid identifier")
    }
    Ok(s.to_ascii_lowercase())
}
pub fn table(db: &str, t: &str) -> Result<String> {
    if db.is_empty() && !t.contains('.') {
        return Err(Error::NoDatabaseSelected);
    }
    let (d, t) = t.split_once('.').unwrap_or((db, t));
    Ok(format!("{}.{}", name(d)?, name(t)?))
}
pub fn text<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| invalid(&format!("missing {k}")))
}
// Expand scientific notation without floating point or unbounded exponent allocation.
pub(crate) fn decimal_text(raw: &str) -> Result<String> {
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => (
            m,
            e.parse::<i32>()
                .map_err(|_| invalid("invalid decimal exponent"))?,
        ),
        None => (unsigned, 0),
    };
    let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
        || exponent.unsigned_abs() > 147455
        || mantissa.len() > 147456
    {
        fail!("invalid decimal")
    }
    let point = whole.len() as i32 + exponent;
    let digits = format!("{whole}{frac}");
    let (whole, frac) = if point <= 0 {
        (
            "0".to_owned(),
            format!("{}{digits}", "0".repeat((-point) as usize)),
        )
    } else if point as usize >= digits.len() {
        (
            format!("{digits}{}", "0".repeat(point as usize - digits.len())),
            String::new(),
        )
    } else {
        let (w, f) = digits.split_at(point as usize);
        (w.to_owned(), f.to_owned())
    };
    let w = whole.trim_start_matches('0');
    let f = frac.trim_end_matches('0');
    if w.len() > 131072 || f.len() > 16383 {
        fail!("decimal precision")
    }
    let mut out = if w.is_empty() {
        "0".into()
    } else {
        w.to_owned()
    };
    if !f.is_empty() {
        out.push('.');
        out.push_str(f)
    }
    if raw.starts_with('-') && out != "0" {
        out.insert(0, '-')
    }
    Ok(out)
}
pub fn dec(v: &V) -> Option<Decimal> {
    let text = match v {
        V::String(s) => s.as_str(),
        V::Number(n) => n.as_str(),
        _ => return None,
    };
    Decimal::from_str_exact(text).ok()
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}
pub fn key(v: &V) -> Result<String> {
    let scalar = |x: &V| x.is_i64() || x.is_u64() || x.is_string();
    if !(scalar(v)
        || v.as_array()
            .is_some_and(|a| (2..=32).contains(&a.len()) && a.iter().all(scalar)))
    {
        fail!("expected integer or string key")
    }
    let encoded = scalar_encoding(v);
    if encoded.len() > 1024 {
        fail!("expected integer or string key")
    }
    Ok(encoded)
}
pub(crate) fn tuple<'a>(cols: &str, get: impl Fn(&str) -> Option<&'a V>) -> Option<V> {
    let part = |c: &str| get(c).filter(|v| !v.is_null()).cloned();
    if !cols.contains(',') {
        return part(cols);
    }
    cols.split(',')
        .map(part)
        .collect::<Option<Vec<_>>>()
        .map(V::Array)
}
pub(crate) fn includes(cols: &str, c: &str) -> bool {
    cols.split(',').any(|p| p == c)
}
// With arbitrary_precision, a Number already owns its JSON spelling.
fn scalar_encoding(v: &V) -> String {
    match v {
        V::Number(n) => n.as_str().to_owned(),
        _ => v.to_string(),
    }
}

#[test]
fn scalar_encodings_match_json() {
    for s in [
        "0",
        "-1",
        "18446744073709551615",
        "1.200",
        "1.234e+50",
        "null",
        r#""a\\b""#,
    ] {
        let v: V = serde_json::from_str(s).unwrap();
        assert_eq!(scalar_encoding(&v), serde_json::to_string(&v).unwrap());
    }
}

// Numeric scalar index values can borrow their canonical JSON spelling
// until the membership key is assembled.
fn mutation_key<'a>(r: &'a Record, columns: &str) -> Option<std::borrow::Cow<'a, str>> {
    if !columns.contains(',') {
        return r.get(columns).map(|v| match v {
            V::Number(n) => std::borrow::Cow::Borrowed(n.as_str()),
            _ => std::borrow::Cow::Owned(v.to_string()),
        });
    }
    index_key(r, columns).map(std::borrow::Cow::Owned)
}

// Use a JSON tuple for composite keys to keep column boundaries unambiguous.
pub(crate) fn index_key(r: &Record, columns: &str) -> Option<String> {
    if !columns.contains(',') {
        return r.get(columns).map(scalar_encoding);
    }
    let values = columns
        .split(',')
        .map(|c| r.get(c))
        .collect::<Option<Vec<_>>>()?;
    serde_json::to_string(&values).ok()
}
pub fn expand(dir: &Path, v: &V) -> Result<V> {
    expand_charged(dir, v, None)
}
pub fn expand_charged(dir: &Path, v: &V, budget: Option<&Arc<crate::budget::Budget>>) -> Result<V> {
    if let Some(id) = v.get("$pulse").and_then(V::as_str) {
        let size = v["bytes"].as_u64().unwrap_or(0);
        let _bytes = budget
            .map(|b| b.transient(size.min(crate::storage::MAX as u64) as usize))
            .transpose()?;
        if v.get("member").is_some() || v.get("offset").is_some() {
            let offset = v["offset"]
                .as_u64()
                .ok_or_else(|| invalid("missing payload offset"))?;
            let bytes = read_member(dir, id, offset, size, text(v, "member")?)?;
            let value: V = serde_json::from_slice(&bytes)?;
            if value.get("$pulse").is_some() {
                fail!("invalid packed value")
            }
            return Ok(value);
        }
        Ok(serde_json::from_slice(&read_blob(dir, id)?)?)
    } else {
        Ok(v.clone())
    }
}
pub fn external(
    dir: &Path,
    v: &mut V,
    pool: &crate::pool::Pool,
    writer: &mut Option<BlobWriter>,
) -> Result<()> {
    if v.get("$pulse").is_some() {
        fail!("reserved field")
    }
    if v.is_object() || v.is_array() || v.as_str().is_some_and(|s| s.len() > 32768) {
        let b = serde_json::to_vec(&*v)?;
        if b.len() > 32768 {
            if writer.is_none() {
                *writer = Some(pool.blobs.writer()?);
            }
            *v = json!({"$pulse":stage_blob(dir,&b,writer.as_ref())?,"bytes":b.len()});
        }
    }
    Ok(())
}
pub fn normalize(v: &V) -> Result<Row> {
    let mut r = Row::new();
    for (k, v) in v.as_object().ok_or_else(|| invalid("row expected"))? {
        if r.insert(name(k)?, v.clone()).is_some() {
            fail!("duplicate field")
        }
    }
    Ok(r)
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub role: bool,
    pub roles: Set<String>,
    pub inherited: Map<String, u8>,
    pub blocked: Map<String, u8>,
    pub hash: String,
    pub admin: bool,
    pub ai: bool,
    pub active: bool,
    pub generation: u64,
    pub rights: Map<String, u8>,
    pub deny: Map<String, u8>,
}
impl User {
    pub fn new(password: &str, admin: bool, ai: bool) -> Result<Self> {
        if !(12..=256).contains(&password.len()) {
            fail!("use 12-256 password bytes")
        }
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map_err(|_| invalid("hashing failed"))?
            .to_string();
        Ok(Self {
            hash,
            admin,
            ai,
            active: true,
            generation: 1,
            ..Default::default()
        })
    }
    pub fn verify(&self, pw: &str) -> bool {
        !self.role
            && self.active
            && pw.len() <= 256
            && PasswordHash::new(&self.hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(pw.as_bytes(), &hash)
                    .is_ok()
            })
    }
    pub fn can_with(&self, t: &str, mask: u8, extra: u8) -> bool {
        if !self.active {
            return false;
        }
        if self.admin {
            return true;
        }
        let db = t.split('.').next().unwrap_or_default();
        let sum = |m: &Map<String, u8>| {
            m.get(t).copied().unwrap_or(0) | m.get(&format!("{db}.*")).copied().unwrap_or(0)
        };
        (extra | sum(&self.rights) | sum(&self.inherited))
            & !(sum(&self.deny) | sum(&self.blocked))
            & mask
            == mask
    }
}
pub const READ: u8 = 1;
pub const INSERT: u8 = 2;
pub const UPDATE: u8 = 4;
pub const DELETE: u8 = 8;
pub fn mask(level: &str) -> Result<u8> {
    if level.contains(',') {
        return level
            .split(',')
            .try_fold(0, |bits, part| mask(part).map(|v| bits | v));
    }
    Ok(match level.to_lowercase().as_str() {
        "readonly" | "r" | "select" => READ,
        "readwrite" | "rw" => 15,
        "write" => 14,
        "insert" => INSERT,
        "update" => UPDATE,
        "delete" => DELETE,
        "all" => 31,
        _ => fail!("unknown permission"),
    })
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Schema {
    #[serde(default)]
    pub sizes: Map<String, (u32, u32)>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub defaults: Row,
    #[serde(default, skip_serializing_if = "crate::rules::Rules::empty")]
    pub rules: crate::rules::Rules,
    pub pk: String,
    pub fields: Map<String, String>,
    pub required: Set<String>,
    pub unique: Set<String>,
    pub foreign: Vec<Foreign>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial: Vec<PartialUnique>,
    pub collection: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct PartialUnique {
    pub columns: String,
    pub field: String,
    pub equals: V,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Foreign {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub col: String,
    pub parent: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_cascade: bool,
    pub action: String,
}
type LegacyIndex = OrdMap<String, OrdSet<String>>;
type Index = crate::pages::Rows;
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Table {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) statistics: Option<Arc<crate::statistics::Statistics>>,
    #[serde(default)]
    pub(crate) stats_writes: usize,
    #[serde(default)]
    pub identity: i64,
    #[serde(default)]
    pub version_clock: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rank: Option<crate::rank::Rank>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub(crate) secondary_ranks: Map<String, crate::rank::Rank>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub(crate) composites: Map<String, crate::rank::Composite>,
    #[serde(skip)]
    pub(crate) reservations: Arc<std::sync::atomic::AtomicI64>,
    pub schema: Schema,
    // Only the two legacy JSON formats carried rows inside the catalog.
    #[serde(rename = "rows", skip_serializing)]
    pub legacy_rows: Option<OrdMap<String, Arc<Record>>>,
    #[serde(skip)]
    pub rows: crate::pages::Rows,
    #[serde(rename = "idx", skip_serializing)]
    pub legacy_idx: Option<Map<String, LegacyIndex>>,
    #[serde(skip)]
    pub idx: Map<String, Index>,
}
impl Table {
    // Shared by concurrent snapshots. Reserved tokens are stable even if
    // transactions commit out of order or a competing writer rolls back.
    pub(crate) fn reserve_version(&self) -> Result<i64> {
        use std::sync::atomic::Ordering::Relaxed;
        self.reservations
            .try_update(Relaxed, Relaxed, |n| {
                n.max(self.version_clock).checked_add(1)
            })
            .map(|n| n.max(self.version_clock) + 1)
            .map_err(|_| invalid("rowversion exhausted"))
    }
    pub fn new(schema: Schema) -> Self {
        let mut t = Self {
            schema,
            ..Default::default()
        };
        for c in t
            .schema
            .foreign
            .iter()
            .map(|f| &f.col)
            .chain(&t.schema.unique)
            .chain(t.schema.partial.iter().map(|p| &p.columns))
        {
            t.idx.entry(c.clone()).or_default();
        }
        t
    }
    pub fn import_indexes(&mut self, seq: u64, pool: &crate::pool::Pool) -> Result<()> {
        for (columns, buckets) in self
            .legacy_idx
            .take()
            .ok_or_else(|| invalid("missing legacy indexes"))?
        {
            let mut idx = Index::default();
            for (value, keys) in buckets {
                if keys.is_empty() {
                    fail!("empty index bucket")
                }
                for k in keys {
                    idx.member(&value, &k, true, seq, pool)?;
                }
            }
            self.idx.insert(columns, idx);
        }
        Ok(())
    }
    pub(crate) fn duplicate<'a>(
        &self,
        k: &str,
        get: impl Fn(&str) -> Option<&'a V> + Copy,
        touched: impl Fn(&str) -> bool,
    ) -> Result<bool> {
        for (cols, predicate) in self
            .schema
            .unique
            .iter()
            .filter(|c| touched(c))
            .map(|c| (c, None))
            .chain(
                self.schema
                    .partial
                    .iter()
                    .filter(|p| {
                        (touched(&p.columns) || touched(&p.field))
                            && get(&p.field) == Some(&p.equals)
                    })
                    .map(|p| (&p.columns, Some(p))),
            )
        {
            if let Some(value) = tuple(cols, get) {
                for other in self.lookup(cols, &value)? {
                    let other = other?;
                    if other == k {
                        continue;
                    }
                    if let Some(p) = predicate
                        && self
                            .rows
                            .get(&other)?
                            .as_ref()
                            .and_then(|r| r.get(&p.field))
                            != Some(&p.equals)
                    {
                        continue;
                    }
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    pub fn lookup(
        &self,
        col: &str,
        val: &V,
    ) -> Result<Box<dyn Iterator<Item = Result<String>> + '_>> {
        if col == self.schema.pk {
            if let Ok(k) = key(val)
                && self.rows.contains_key(&k)?
            {
                return Ok(Box::new(std::iter::once(Ok(k))));
            }
        } else if let Some(idx) = self.idx.get(col) {
            return Ok(Box::new(idx.members(val.to_string())));
        }
        Ok(Box::new(std::iter::empty()))
    }
    fn index(
        &mut self,
        c: &str,
        seq: u64,
        pool: &Arc<crate::pool::Pool>,
        prepared: Option<Index>,
        statement: Option<&crate::Statement>,
    ) -> Result<()> {
        if self.schema.rules.backfilling
            && self
                .schema
                .rules
                .row_version
                .as_ref()
                .is_some_and(|v| includes(c, v))
        {
            fail!("wait for version backfill before indexing this column")
        }
        if self.idx.contains_key(c) {
            fail!("index exists")
        }
        let mut cols = Set::new();
        for col in c.split(',') {
            if name(col)? != col
                || !cols.insert(col)
                || !self.schema.collection && !self.schema.fields.contains_key(col)
            {
                fail!("invalid index column")
            }
        }
        let prepared_rank = prepared.is_none();
        let idx = match prepared {
            Some(idx) => idx,
            None => self.rows.build_index(seq, pool, c, statement)?,
        };
        if crate::rank::Rank::eligible(&self.schema, c, &idx) {
            self.secondary_ranks
                .insert(c.into(), crate::rank::Rank::build(&idx, &pool.metadata)?);
        }
        self.idx.insert(c.into(), idx);
        if c.contains(',') && prepared_rank {
            self.build_composites(seq, pool, statement)?;
        }
        self.statistics = None;
        Ok(())
    }
    pub(crate) fn update_indexes(
        &mut self,
        k: &str,
        old: Option<&Record>,
        new: Option<&Record>,
        patch: Option<&Row>,
        seq: u64,
        pool: &Arc<crate::pool::Pool>,
    ) -> Result<()> {
        for (c, i) in &mut self.idx {
            // Skip unrelated indexes before formatting any keys.
            if let (Some(_), Some(delta)) = (old, patch)
                && !c.split(',').any(|col| delta.contains_key(col))
            {
                continue;
            }
            let previous = old.and_then(|r| mutation_key(r, c));
            let next = new.and_then(|r| mutation_key(r, c));
            if previous != next {
                if c != &self.schema.pk
                    && let Some(rank) = self.composites.get_mut(c)
                    && !rank.change(previous.as_deref(), next.as_deref(), k, seq, pool)?
                {
                    self.composites.remove(c);
                }
                if let Some(v) = previous {
                    i.member(&v, k, false, seq, pool)?;
                    if let Some(rank) = self.secondary_ranks.get_mut(c)
                        && !rank.update(i, &format!("{v}\0{k}"), false, &pool.metadata)?
                    {
                        self.secondary_ranks.remove(c);
                    }
                }
                if let Some(v) = next {
                    i.member(&v, k, true, seq, pool)?;
                    if let Some(rank) = self.secondary_ranks.get_mut(c) {
                        if !rank.update(i, &format!("{v}\0{k}"), true, &pool.metadata)? {
                            self.secondary_ranks.remove(c);
                        }
                    } else if patch.is_some()
                        && i.len() == crate::rank::START
                        && crate::rank::Rank::eligible(&self.schema, c, i)
                    {
                        self.secondary_ranks
                            .insert(c.clone(), crate::rank::Rank::build(i, &pool.metadata)?);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn apply(
        &mut self,
        k: &str,
        patch: &Option<Row>,
        seq: u64,
        pool: &Arc<crate::pool::Pool>,
    ) -> Result<()> {
        let old = self.rows.get(k)?;
        self.apply_row(k, patch, seq, pool, old)
    }

    pub(crate) fn apply_row(
        &mut self,
        k: &str,
        patch: &Option<Row>,
        seq: u64,
        pool: &Arc<crate::pool::Pool>,
        old: Option<Arc<Record>>,
    ) -> Result<()> {
        if self.statistics.is_some() {
            self.stats_writes = self.stats_writes.saturating_add(1);
        }
        if let Some(delta) = patch {
            if let Some(c) = &self.schema.rules.row_version {
                let version = delta
                    .get(c)
                    .and_then(V::as_i64)
                    .ok_or_else(|| invalid("missing row version"))?;
                if version <= 0
                    || old
                        .as_ref()
                        .and_then(|r| r.get(c))
                        .and_then(V::as_i64)
                        .is_some_and(|v| v >= version)
                {
                    fail!("invalid row version")
                }
                self.version_clock = self.version_clock.max(version);
            }
            for (col, kind) in &self.schema.rules.generate {
                if kind == "identity"
                    && let Some(n) = delta.get(col).and_then(V::as_i64)
                {
                    self.identity = self.identity.max(n);
                }
            }
        }
        let new = patch
            .as_ref()
            .map(|p| Arc::new(Record::patch(old.as_deref(), p)));
        self.update_indexes(k, old.as_deref(), new.as_deref(), patch.as_ref(), seq, pool)?;
        let add = new.is_some();
        self.rows.put(k, old.is_some(), new, seq, pool)?;
        if old.is_some() != add {
            self.update_rank(k, add, &pool.metadata)?;
            if let Some(rank) = self.composites.get_mut(&self.schema.pk)
                && !rank.change((!add).then_some(k), add.then_some(k), k, seq, pool)?
            {
                self.composites.remove(&self.schema.pk);
            }
            if add && self.rows.len() == crate::rank::START {
                self.build_composites(seq, pool, None)?;
            }
        }
        Ok(())
    }
    // Verify every expected membership, then count actual memberships.
    // This detects extras without constructing a duplicate table or index.
    pub fn verify_indexes(&self) -> Result<()> {
        for (c, rank) in &self.composites {
            rank.verify(self, c)?;
        }
        if let Some(rank) = &self.rank {
            rank.verify(&self.rows)?;
        }
        for (c, rank) in &self.secondary_ranks {
            rank.verify(
                self.idx
                    .get(c)
                    .ok_or_else(|| invalid("missing ranked index"))?,
            )?;
        }
        for col in self
            .schema
            .foreign
            .iter()
            .map(|f| &f.col)
            .chain(&self.schema.unique)
            .chain(self.schema.partial.iter().map(|p| &p.columns))
        {
            if !self.idx.contains_key(col) {
                fail!("missing constraint index")
            }
        }
        for (columns, idx) in &self.idx {
            let mut expected = 0usize;
            for entry in self.rows.iter() {
                let (key, _, row) = entry?;
                if let Some(value) = index_key(&row, columns) {
                    if !idx.contains_key(&format!("{value}\0{key}"))? {
                        fail!("index mismatch")
                    }
                    expected += 1;
                }
            }
            if idx.verify_members()? != expected {
                fail!("index mismatch")
            }
        }
        Ok(())
    }
}

// Preserve the original JSON field names, order and value types on disk.
// Avoid a five-field JSON tree and repeated field names per retained event.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RowEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<Arc<str>>,
    #[serde(rename = "eventId")]
    pub id: String,
    pub key: V,
    pub operation: String,
    pub seq: u64,
    pub table: String,
}
// Delivery IDs are strings, but commit positions are numeric. Sorting the
// serialized IDs would move sequence 100 ahead of 99 in a backlogged hook.
#[derive(Clone, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct PendingKey {
    pub hook: String,
    position: Option<(u64, u64)>,
    pub id: String,
}
impl PendingKey {
    pub fn new(id: &str, d: &V) -> Self {
        let event = d["eventId"]
            .as_str()
            .or_else(|| d["body"]["eventId"].as_str());
        let position = event.and_then(|s| {
            let (seq, ordinal) = s.split_once('-')?;
            Some((seq.parse().ok()?, ordinal.parse().ok()?))
        });
        Self {
            hook: d["hook"].as_str().unwrap_or_default().into(),
            position,
            id: id.into(),
        }
    }
    #[cfg(feature = "network")]
    pub fn first(hook: &str) -> Self {
        Self {
            hook: hook.into(),
            ..Default::default()
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredJob {
    // Legacy requests and explicit batch limits require a manual resume.
    #[serde(default)]
    pub auto_resume: bool,
    #[serde(default)]
    pub catch_up_rounds: u32,
    pub kind: String,
    pub owner: String,
    pub generation: u64,
    pub epoch: u64,
    pub revision: u64,
    pub command: Option<V>,
    pub error: Option<String>,
}
impl StoredJob {
    pub fn finished(&self, error: Option<&str>) -> Self {
        Self {
            command: None,
            error: error.map(String::from),
            ..self.clone()
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub jobs: Map<u64, Arc<StoredJob>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl: Option<Arc<crate::ddl::Catalog>>,
    #[serde(skip)]
    pub blob_epoch: Arc<()>,
    #[serde(skip)]
    pub pool: Arc<crate::pool::Pool>,
    #[serde(skip)]
    pub generation: Option<u8>,
    #[serde(default)]
    pub streams: crate::streams::Streams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Arc<crate::history::History>>,
    #[serde(default)]
    pub receipts: OrdMap<String, Arc<V>>,
    pub seq: u64,
    pub dbs: Set<String>,
    pub tables: Map<String, Arc<Table>>,
    pub users: Arc<Map<String, User>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Arc<crate::security::Catalog>>,
    #[serde(default, skip_serializing_if = "OrdMap::is_empty")]
    pub procedures: OrdMap<String, Arc<crate::procedure::Procedure>>,
    #[serde(default, skip_serializing_if = "OrdMap::is_empty")]
    pub views: OrdMap<String, Arc<crate::views::View>>,
    pub hooks: OrdMap<String, V>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worker_hooks: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivery_policy: Option<Arc<crate::webhooks::limits::DeliveryPolicy>>,
    #[serde(skip)]
    pub(crate) outbox: crate::webhooks::limits::Usage,
    #[serde(skip)]
    pub(crate) pending_hooks: OrdSet<PendingKey>,
    pub queue: OrdMap<String, Arc<V>>,
    pub plans: OrdMap<String, V>,
    pub audit: Vector<Arc<V>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<Arc<crate::engine::export::Outbox>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_limits: Option<crate::history::AuditLimits>,
    #[serde(default)]
    pub audit_evicted: u64,
    #[serde(skip)]
    pub audit_charge: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scoped_hooks: bool,
    pub events: Vector<Arc<RowEvent>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Change {
    Job(u64, StoredJob),
    JobMode(u64, bool),
    VersionBatch(u64, u32, Vec<(String, i64)>, bool),
    Statistics(String, Arc<crate::statistics::Statistics>),
    Ddl(crate::ddl::Edit),
    Receipt(String, V),
    Database(String),
    Create(String, Schema),
    Index(String, String),
    Write(String, String, Option<Row>),
    Policy(Arc<crate::security::Catalog>),
    Account(String, User),
    Procedure(String, Option<crate::procedure::Procedure>),
    Hook(String, V),
    ManagedHook(String, V),
    WorkerHook(String, V),
    TenantHook(String, V),
    AuditLimits(crate::history::AuditLimits),
    EnableExport(String, u64),
    Exported(u64, u64),
    DeliveryPolicy(crate::webhooks::limits::DeliveryPolicy),
    Delivery(String, V),
    Plan(String, V),
    Audit(V),
    Event(Arc<RowEvent>),
    Cursor(String, String),
    Retain(u64),
    History(crate::history::Limits, u64),
    PrunePlans(u64),
}
impl State {
    fn memberships(&mut self) -> Result<()> {
        let raw = self.users.clone();
        for (key, user) in Arc::make_mut(&mut self.users) {
            user.inherited.clear();
            user.blocked.clear();
            let mut pending = user.roles.iter().collect::<Vec<_>>();
            let mut visited = Set::new();
            while let Some(k) = pending.pop() {
                if key == k {
                    fail!("role cycle")
                }
                if !visited.insert(k) {
                    continue;
                }
                let r = raw
                    .get(k)
                    .filter(|r| r.role)
                    .ok_or_else(|| invalid("unknown role"))?;
                if !r.active {
                    continue;
                }
                for (s, m) in &r.rights {
                    *user.inherited.entry(s.clone()).or_default() |= *m;
                }
                for (s, m) in &r.deny {
                    *user.blocked.entry(s.clone()).or_default() |= *m;
                }
                pending.extend(r.roles.iter());
            }
        }
        Ok(())
    }
    pub fn get(&self, t: &str) -> Result<&Table> {
        self.tables
            .get(t)
            .map(Arc::as_ref)
            .ok_or(Error::TableNotFound)
    }
    pub(crate) fn create_index(&mut self, t: &str, c: &str, prepared: Option<Index>) -> Result<()> {
        self.create_index_with(t, c, prepared, None)
    }
    pub(crate) fn create_index_with(
        &mut self,
        t: &str,
        c: &str,
        prepared: Option<Index>,
        statement: Option<&crate::Statement>,
    ) -> Result<()> {
        Arc::make_mut(self.tables.get_mut(t).ok_or_else(|| invalid("table"))?).index(
            c,
            self.seq + 1,
            &self.pool,
            prepared,
            statement,
        )
    }
    pub fn change(&mut self, c: &Change) -> Result<()> {
        use Change::*;
        match c {
            VersionBatch(id, round, keys, last) => {
                self.apply_version_batch(*id, *round, keys, *last)?
            }
            JobMode(id, auto) => {
                let job = Arc::make_mut(self.jobs.get_mut(id).ok_or(Error::Conflict)?);
                if job.command.is_none() {
                    return Err(Error::Conflict);
                }
                job.auto_resume = *auto;
            }
            Job(id, job) => {
                if job.command.is_some() {
                    if self.jobs.contains_key(id) {
                        return Err(Error::Conflict);
                    }
                    if self.jobs.len() >= 16 {
                        let oldest = self
                            .jobs
                            .iter()
                            .find(|(_, j)| j.command.is_none())
                            .map(|(id, _)| *id)
                            .ok_or_else(|| invalid("job history full"))?;
                        self.jobs.remove(&oldest);
                    }
                } else if self.jobs.get(id).is_none_or(|j| j.command.is_none()) {
                    return Err(Error::Conflict);
                }
                self.jobs.insert(*id, Arc::new(job.clone()));
            }
            Receipt(k, v) => {
                self.receipts.insert(k.clone(), Arc::new(v.clone()));
                self.record_receipt(k)?;
            }
            Ddl(edit) => self.edit_schema(edit)?,
            Statistics(t, s) => {
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or(Error::TableNotFound)?);
                tab.statistics = Some(s.clone());
                tab.stats_writes = 0;
            }
            Database(d) => {
                self.dbs.insert(d.clone());
            }
            Create(t, s) => {
                if self.views.contains_key(t) {
                    return Err(Error::TableExists);
                }
                self.tables
                    .insert(t.clone(), Arc::new(Table::new(s.clone())));
            }
            Index(t, c) => self.create_index(t, c, None)?,
            Write(t, k, p) => Arc::make_mut(
                self.tables.get_mut(t).ok_or_else(|| invalid("table"))?,
            )
            .apply(k, p, self.seq + 1, &self.pool)?,
            Policy(policy) => {
                if self.revision().checked_add(1) != Some(policy.revision) {
                    fail!("invalid policy sequence")
                }
                policy.validate(self)?;
                self.policy = Some(policy.clone());
            }
            Account(u, a) => {
                Arc::make_mut(&mut self.users).insert(u.clone(), a.clone());
                self.memberships()?;
            }
            Procedure(id, Some(p)) => {
                if self.procedures.len() >= 128 && !self.procedures.contains_key(id) {
                    fail!("procedure capacity reached")
                }
                p.validate(id, self)?;
                self.procedures.insert(id.clone(), Arc::new(p.clone()));
            }
            Procedure(id, None) => {
                if self.procedures.remove(id).is_none() {
                    fail!("unknown procedure")
                }
            }
            DeliveryPolicy(policy) => {
                policy.validate()?;
                self.delivery_policy = Some(Arc::new(policy.clone()));
            }
            TenantHook(k, h) => {
                if self.policy.is_none() {
                    return Err(Error::Denied);
                }
                self.scoped_hooks = true;
                self.hooks.insert(k.clone(), h.clone());
            }
            WorkerHook(k, h) => {
                self.worker_hooks = true;
                self.hooks.insert(k.clone(), h.clone());
            }
            Hook(k, h) | ManagedHook(k, h) => {
                self.hooks.insert(k.clone(), h.clone());
            }
            Delivery(k, d) => {
                self.outbox
                    .replace(k, self.queue.get(k).map(Arc::as_ref), d)?;
                if d["status"] == "pending" {
                    self.pending_hooks.insert(PendingKey::new(k, d));
                } else {
                    self.pending_hooks.remove(&PendingKey::new(k, d));
                }
                if d["status"] == "pending"
                    && self
                        .queue
                        .get(k)
                        .is_some_and(|x| x["status"] == "dead_letter")
                {
                    self.untrack_dead_letter(k)?;
                }
                self.queue.insert(k.clone(), Arc::new(d.clone()));
                self.record_delivery(k, d)?;
            }
            Plan(k, p) => {
                if self.at_plan_limit() && !self.plans.contains_key(k) {
                    fail!("approval capacity reached")
                }
                self.plans.insert(k.clone(), p.clone());
            }
            AuditLimits(limits) => self.configure_audit(*limits)?,
            EnableExport(id, bytes) => {
                if self.export.is_some() {
                    fail!("audit export already active")
                }
                self.export = Some(Arc::new(crate::engine::export::Outbox::new(
                    id.clone(),
                    *bytes,
                )?));
            }
            Exported(start, count) => {
                Arc::make_mut(self.export.as_mut().ok_or(Error::Unknown)?).ack(*start, *count)?
            }
            Audit(v) => {
                if let Some(queue) = &mut self.export {
                    Arc::make_mut(queue).push(v)?;
                }
                self.push_audit(v)?;
            }
            Event(v) => {
                self.events.push_back(v.clone());
                self.trim_events()?;
            }
            Cursor(k, v) => {
                self.streams.cursors.insert(k.clone(), v.clone());
            }
            History(limits, time) => self.configure_history(*limits, *time)?,
            PrunePlans(cutoff) => self.prune_plans(*cutoff)?,
            Retain(limit) => {
                self.streams.limit = Some(*limit);
                self.trim_events()?;
            }
        }
        Ok(())
    }
}

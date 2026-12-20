//! Closed, typed expressions. No user code or SQL is executed by a constraint.
use crate::{Error, Result, ddl::Edit, engine::Txn, fail, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    path::Path,
};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_version: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) backfilling: bool,
    pub generate: Map<String, String>,
    pub enums: Map<String, Set<String>>,
    pub checks: Vec<Expr>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub check_names: Map<String, usize>,
    pub literals: Row,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Expr {
    Pattern {
        input: Box<Expr>,
        pattern: String,
        #[serde(skip)]
        compiled: std::sync::OnceLock<Option<regex::Regex>>,
    },
    Col(String),
    Val(V),
    Op(String, Vec<Expr>),
}
fn pattern_regex(
    pattern: &str,
    compiled: &std::sync::OnceLock<Option<regex::Regex>>,
) -> Result<regex::Regex> {
    if pattern.len() > 1024 {
        fail!("pattern length")
    }
    compiled
        .get_or_init(|| {
            regex::RegexBuilder::new(pattern)
                .size_limit(128 << 10)
                .dfa_size_limit(128 << 10)
                .build()
                .ok()
        })
        .clone()
        .ok_or_else(|| invalid("invalid check pattern"))
}
impl Expr {
    fn references(&self, c: &str) -> bool {
        match self {
            Self::Pattern { input, .. } => input.references(c),
            Self::Col(n) => c == n,
            Self::Val(_) => false,
            Self::Op(_, args) => args.iter().any(|a| a.references(c)),
        }
    }
    fn kind(&self, s: &Schema, depth: usize) -> Result<&'static str> {
        if depth > 32 {
            fail!("check depth")
        }
        Ok(match self {
            Self::Pattern {
                input,
                pattern,
                compiled,
            } => {
                if input.kind(s, depth + 1)? != "text" {
                    fail!("expected text pattern input")
                }
                pattern_regex(pattern, compiled)?;
                "bool"
            }
            Self::Col(c) => match s.fields.get(c).ok_or(Error::ColumnNotFound)?.as_str() {
                "boolean" | "bool" => "bool",
                "int" | "bigint" | "double" | "decimal" => "number",
                "json" => "json",
                "binary" | "blob" => fail!("binary check"),
                _ => "text",
            },
            Self::Val(v) if v.is_boolean() => "bool",
            Self::Val(v) if v.is_number() => "number",
            Self::Val(v) if v.is_string() => "text",
            Self::Val(_) => fail!("check literal"),
            Self::Op(op, args) => {
                let types = args
                    .iter()
                    .map(|a| a.kind(s, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                match (op.as_str(), types.as_slice()) {
                    ("not", ["bool"])
                    | ("is_null" | "is_not_null", [_])
                    | ("and" | "or", ["bool", "bool"]) => "bool",
                    ("char_length" | "length", ["text"]) | ("jsonb_array_length", ["json"]) => {
                        "number"
                    }
                    ("jsonb_typeof", ["json"]) | ("btrim", ["text"]) => "text",
                    ("num_nonnulls", args) if !args.is_empty() && args.len() <= 32 => "number",
                    ("subtract" | "add", ["number", "number"]) => "number",
                    ("upper", ["text"]) => "text",
                    ("parse_json", ["text"]) => "json",
                    ("json_subset", ["json", "json"]) => "bool",
                    ("=" | "!=" | "<>" | "<" | ">" | "<=" | ">=", [a, b])
                        if a == b && *a != "json" =>
                    {
                        "bool"
                    }
                    ("in", [a, rest @ ..])
                        if !rest.is_empty()
                            && rest.len() <= 256
                            && rest.iter().all(|b| b == a)
                            && *a != "json" =>
                    {
                        "bool"
                    }
                    _ => fail!("invalid check expression"),
                }
            }
        })
    }
    fn eval<'a>(&self, dir: &Path, get: impl Fn(&str) -> Option<&'a V> + Copy) -> Result<V> {
        let (op, args) = match self {
            Self::Pattern {
                input,
                pattern,
                compiled,
            } => {
                let v = input.eval(dir, get)?;
                if v.is_null() {
                    return Ok(V::Null);
                }
                return Ok(json!(
                    pattern_regex(pattern, compiled)?
                        .is_match(v.as_str().ok_or(Error::CheckViolation)?)
                ));
            }
            Self::Col(c) => return get(c).map_or(Ok(V::Null), |v| expand(dir, v)),
            Self::Val(v) => return Ok(v.clone()),
            Self::Op(op, args) => (op.as_str(), args),
        };
        if op == "num_nonnulls" {
            let mut count = 0;
            for arg in args {
                if !arg.eval(dir, get)?.is_null() {
                    count += 1
                }
            }
            return Ok(json!(count));
        }
        let a = args.first().ok_or(Error::CheckViolation)?.eval(dir, get)?;
        match op {
            "is_null" => return Ok(json!(a.is_null())),
            "is_not_null" => return Ok(json!(!a.is_null())),
            "and" | "or" => {
                let stop = op == "or";
                if a == stop {
                    return Ok(a);
                }
                let b = args[1].eval(dir, get)?;
                return Ok(if b == stop {
                    b
                } else if a.is_null() || b.is_null() {
                    V::Null
                } else {
                    a
                });
            }
            _ => {}
        }
        if a.is_null() {
            return Ok(V::Null);
        }
        Ok(match op {
            "not" => json!(a == false),
            "btrim" => json!(a.as_str().ok_or(Error::CheckViolation)?.trim_matches(' ')),
            "upper" => json!(a.as_str().ok_or(Error::CheckViolation)?.to_uppercase()),
            "parse_json" => serde_json::from_str(a.as_str().ok_or(Error::CheckViolation)?)
                .map_err(|_| Error::CheckViolation)?,
            "json_subset" => {
                let b = args[1].eval(dir, get)?;
                if b.is_null() {
                    V::Null
                } else {
                    let allowed = b
                        .as_array()
                        .filter(|v| v.len() <= 256)
                        .ok_or(Error::CheckViolation)?;
                    json!(
                        a.as_array()
                            .is_some_and(|items| items.iter().all(|v| allowed.contains(v)))
                    )
                }
            }
            "subtract" | "add" => {
                let b = args[1].eval(dir, get)?;
                if b.is_null() {
                    V::Null
                } else {
                    let n = a
                        .as_i64()
                        .and_then(|n| {
                            if op == "add" {
                                n.checked_add(b.as_i64()?)
                            } else {
                                n.checked_sub(b.as_i64()?)
                            }
                        })
                        .ok_or(Error::CheckViolation)?;
                    json!(n)
                }
            }
            "length" | "char_length" => {
                json!(a.as_str().ok_or(Error::CheckViolation)?.chars().count())
            }
            "jsonb_typeof" => json!(match a {
                V::Null => "null",
                V::Bool(_) => "boolean",
                V::Number(_) => "number",
                V::String(_) => "string",
                V::Array(_) => "array",
                V::Object(_) => "object",
            }),
            "jsonb_array_length" => json!(a.as_array().ok_or(Error::CheckViolation)?.len()),
            "in" => {
                let mut result = json!(false);
                for expr in &args[1..] {
                    let b = expr.eval(dir, get)?;
                    if b.is_null() {
                        result = V::Null
                    } else if crate::query::test(&a, "=", &b)? {
                        return Ok(json!(true));
                    }
                }
                result
            }
            _ => {
                let b = args[1].eval(dir, get)?;
                if b.is_null() {
                    V::Null
                } else {
                    json!(crate::query::test(&a, op, &b)?)
                }
            }
        })
    }
}
impl Rules {
    pub fn empty(&self) -> bool {
        !self.backfilling
            && self.row_version.is_none()
            && self.generate.is_empty()
            && self.checks.is_empty()
            && self.check_names.is_empty()
            && self.enums.is_empty()
            && self.literals.is_empty()
    }
    pub fn references(&self, c: &str) -> bool {
        self.row_version.as_deref() == Some(c)
            || self.generate.contains_key(c)
            || self.enums.contains_key(c)
            || self.literals.contains_key(c)
            || self.checks.iter().any(|e| e.references(c))
    }
    pub fn validate(&self, s: &Schema, state: &State) -> Result<()> {
        if self.backfilling {
            fail!("reserved online version state")
        }
        if let Some(c) = &self.row_version
            && (s.fields.get(c).is_none_or(|ty| ty != "bigint")
                || !s.required.contains(c)
                || includes(&s.pk, c)
                || self.generate.contains_key(c)
                || s.defaults.contains_key(c)
                || self.checks.iter().any(|e| e.references(c))
                || s.unique.iter().any(|cols| includes(cols, c))
                || s.partial
                    .iter()
                    .any(|p| includes(&p.columns, c) || p.field == *c)
                || s.foreign.iter().any(|f| includes(&f.col, c)))
        {
            fail!("rowversion requires a dedicated non-null bigint column")
        }
        let mut positions = Set::new();
        for (label, pos) in &self.check_names {
            if *pos >= self.checks.len() || name(label)? != *label || !positions.insert(pos) {
                fail!("invalid check label")
            }
        }
        let mut labels = Set::new();
        for label in s.foreign.iter().filter_map(|f| f.name.as_ref()) {
            if name(label)? != *label
                || self.check_names.contains_key(label)
                || !labels.insert(label)
            {
                fail!("invalid foreign key label")
            }
        }
        if self.checks.len() > 128
            || self.generate.values().filter(|v| *v == "identity").count() > 1
        {
            fail!("too many rules")
        }
        for e in &self.checks {
            if e.kind(s, 0)? != "bool" {
                fail!("expected boolean check")
            }
        }
        for (c, labels) in &self.enums {
            if !s
                .fields
                .get(c)
                .is_some_and(|ty| matches!(ty.as_str(), "text" | "varchar"))
                || labels.is_empty()
                || labels.len() > 4096
                || labels.iter().any(|x| x.len() > 1024)
                || s.defaults
                    .get(c)
                    .is_some_and(|v| !v.as_str().is_some_and(|x| labels.contains(x)))
            {
                fail!("invalid enum")
            }
        }
        for (c, v) in &self.literals {
            let key_default = includes(&s.pk, c)
                && v.is_string()
                && s.fields
                    .get(c)
                    .is_some_and(|ty| ty == "text" || ty == "varchar");
            if (!key_default && s.fields.get(c).is_none_or(|ty| ty != "json"))
                || self.generate.contains_key(c)
                || v.is_null()
                || v.get("$pulse").is_some()
                || v.to_string().len() > 32768
                || s.defaults.contains_key(c)
            {
                fail!("invalid literal default")
            }
        }
        for (c, kind) in &self.generate {
            let ty = s.fields.get(c).ok_or(Error::ColumnNotFound)?.as_str();
            if s.defaults.contains_key(c)
                || self.enums.contains_key(c)
                || !match kind.as_str() {
                    "identity" => matches!(ty, "bigint" | "int"),
                    "uuid" => matches!(ty, "uuid" | "text" | "varchar"),
                    "now" => matches!(ty, "timestamp" | "datetime"),
                    "date" => ty == "date",
                    k => {
                        matches!(ty, "bigint" | "int")
                            && k.strip_prefix("sequence:")
                                .is_some_and(|id| state.sequence(id).is_some())
                    }
                }
            {
                fail!("invalid generator")
            }
        }
        Ok(())
    }
    pub fn check<'a>(&self, dir: &Path, get: impl Fn(&str) -> Option<&'a V> + Copy) -> Result<()> {
        for (c, labels) in &self.enums {
            if let Some(v) = get(c).filter(|v| !v.is_null())
                && !v.as_str().is_some_and(|x| labels.contains(x))
            {
                return Err(Error::CheckViolation);
            }
        }
        for e in &self.checks {
            if e.eval(dir, get)? == false {
                return Err(Error::CheckViolation);
            }
        }
        Ok(())
    }
}
impl Txn {
    pub(crate) fn generate(&mut self, t: &str, patch: &mut Row) -> Result<()> {
        let tab = self.s.get(t)?;
        if tab.schema.rules.empty() {
            return Ok(());
        }
        for (c, v) in &tab.schema.rules.literals {
            patch.entry(c.clone()).or_insert_with(|| v.clone());
        }
        let mut advances = Map::new();
        for (c, kind) in &tab.schema.rules.generate {
            if patch.contains_key(c) {
                continue;
            }
            let value = match kind.as_str() {
                "identity" => json!(
                    tab.identity
                        .checked_add(1)
                        .ok_or_else(|| invalid("identity exhausted"))?
                ),
                "uuid" => {
                    let mut b = rand::random::<[u8; 16]>();
                    b[6] = (b[6] & 15) | 64;
                    b[8] = (b[8] & 63) | 128;
                    let h = hex::encode(b);
                    json!(format!(
                        "{}-{}-{}-{}-{}",
                        &h[..8],
                        &h[8..12],
                        &h[12..16],
                        &h[16..20],
                        &h[20..]
                    ))
                }
                "now" | "date" => {
                    let d = time::OffsetDateTime::now_utc();
                    if kind == "date" {
                        json!(d.date().to_string())
                    } else {
                        json!(format!(
                            "{} {:02}:{:02}:{:02}.{:06}",
                            d.date(),
                            d.hour(),
                            d.minute(),
                            d.second(),
                            d.microsecond()
                        ))
                    }
                }
                k => {
                    let id = k
                        .strip_prefix("sequence:")
                        .ok_or_else(|| invalid("generator"))?;
                    let n = advances
                        .get(id)
                        .copied()
                        .or_else(|| self.s.sequence(id))
                        .ok_or_else(|| invalid("sequence missing"))?;
                    advances.insert(
                        id.to_owned(),
                        n.checked_add(1)
                            .ok_or_else(|| invalid("sequence exhausted"))?,
                    );
                    json!(n)
                }
            };
            patch.insert(c.clone(), value);
        }
        for (id, n) in advances {
            self.put(Change::Ddl(Edit::Advance(id, n)))?
        }
        Ok(())
    }
    pub(crate) fn install_rules(&mut self, q: &V) -> Result<()> {
        let t = self.target(q)?;
        let tab = self.s.get(&t)?;
        let mut s = tab.schema.clone();
        if s.collection || !s.rules.empty() {
            fail!("expected table without rules")
        }
        s.rules = serde_json::from_value(q["rules"].clone())?;
        if self
            .s
            .named(&t)
            .is_some_and(|names| s.rules.check_names.keys().any(|n| names.contains_key(n)))
        {
            return Err(Error::IndexExists);
        }
        if s.rules.row_version.is_some() {
            fail!("declare rowversion at table creation")
        }
        if let Some(values) = q.get("defaults") {
            for (c, v) in normalize(values)? {
                if s.defaults.insert(c, v).is_some() {
                    fail!("existing default")
                }
            }
        }
        s.validate_defaults()?;
        s.rules.validate(&s, &self.s)?;
        if let Some(keys) = q.get("foreign") {
            let keys: Vec<Foreign> = serde_json::from_value(keys.clone())?;
            if keys.len() != s.foreign.len() {
                return Err(Error::SchemaMismatch);
            }
            for (f, new) in s.foreign.iter_mut().zip(keys) {
                if f.col != new.col
                    || f.parent != new.parent
                    || f.target != new.target
                    || f.action != new.action
                    || f.update_cascade && !new.update_cascade
                {
                    return Err(Error::SchemaMismatch);
                }
                f.update_cascade = new.update_cascade;
            }
        }
        let mut high = tab.identity;
        for row in tab.rows.values() {
            self.check_cancel()?;
            let row = row?;
            s.rules.check(&self.dir, |c| row.get(c))?;
            for (c, k) in &s.rules.generate {
                if k == "identity"
                    && let Some(n) = row.get(c).and_then(V::as_i64)
                {
                    high = high.max(n)
                }
            }
        }
        self.put(Change::Ddl(Edit::Install(t, Box::new(s), high)))
    }
}

//! Generate a bounded set of synthetic insert drafts. Validate the entire set
//! against one private root and return only client-supplied columns. Defaults,
//! identities, timestamps and versions are assigned by the eventual commit.
use super::*;
use crate::{budget::QueryCharge, commit::JsonBudget};
use rand::{Rng, SeedableRng, rngs::StdRng};
use std::collections::{BTreeMap, BTreeSet};

#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Rule {
    Fixed { value: V },
    Sequence { start: i64 },
    Pattern { text: String },
    Default,
    Null,
}

fn unique(schema: &Schema, column: &str) -> bool {
    includes(&schema.pk, column) || schema.unique.iter().any(|cols| includes(cols, column))
}

fn synthetic(
    table: &str,
    schema: &Schema,
    col: &str,
    ty: &str,
    n: u64,
    rng: &mut StdRng,
) -> Result<V> {
    if let Some(labels) = schema.rules.enums.get(col) {
        return Ok(json!(labels.iter().nth(n as usize % labels.len())));
    }
    let distinct = unique(schema, col);
    let value = match ty {
        "int" | "bigint" => json!(rng.gen_range(1..=99)),
        "bool" | "boolean" => json!(n % 2 == 1),
        "decimal" | "double" => {
            let (width, scale) = schema.sizes.get(col).copied().unwrap_or((10, 2));
            let places = scale.min(2);
            let ceiling = 10u64.pow((width - scale).min(3) + places);
            let v = if distinct {
                n % ceiling
            } else {
                rng.gen_range(1..ceiling)
            };
            if places == 0 {
                json!(v)
            } else {
                json!(v as f64 / 10u64.pow(places) as f64)
            }
        }
        "date" | "timestamp" | "datetime" => {
            let day = format!("2026-{:02}-{:02}", n / 28 % 12 + 1, n % 28 + 1);
            if ty == "date" {
                json!(day)
            } else {
                json!(format!(
                    "{day} {:02}:{:02}:{:02}",
                    n % 24,
                    n % 60,
                    n / 60 % 60
                ))
            }
        }
        "uuid" => {
            let mut b: [u8; 16] = rng.r#gen();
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
        "json" => json!({"sample":n,"tags":["synthetic","test"],"active":n%2==1}),
        "binary" | "blob" => {
            json!(base64::engine::general_purpose::STANDARD.encode(format!("sample-{n}")))
        }
        "text" | "varchar" => {
            let first = ["Anna", "Luca", "Mara", "Leo", "Eva", "Noah", "Iris", "Sam"];
            let last = [
                "Reed", "Lake", "Fox", "Davis", "Berg", "Green", "Stone", "Silva",
            ];
            let i = n as usize;
            let (first, last) = (first[i % 8], last[i / 8 % 8]);
            let normalized = col.replace('_', "");
            let kind = match (normalized.as_str(), table.rsplit('.').next()) {
                ("name", Some("products" | "items")) => "product",
                ("name", Some("suppliers" | "companies" | "vendors")) => "company",
                (other, _) => other,
            };
            let mut s = match kind {
                s if s.contains("email") => format!(
                    "{}.{}.{n}@example.invalid",
                    first.to_lowercase(),
                    last.to_lowercase()
                ),
                "name" | "fullname" | "customername" => format!("{first} {last}"),
                "firstname" | "givenname" => first.into(),
                "lastname" | "surname" => last.into(),
                "phone" | "phonenumber" | "mobile" => format!("+1 202 555 01{:02}", n % 100),
                "street" | "address" => format!("{} Cedar Lane", n % 200 + 1),
                "city" => ["Riga", "Oslo", "Lisbon", "Dublin"][i % 4].into(),
                "country" | "countrycode" => ["LV", "NO", "PT", "IE"][i % 4].into(),
                "status" | "state" => ["Pending", "Processing", "Completed"][i % 3].into(),
                "sku" | "code" => format!("SKU-{n:06}"),
                "company" | "companyname" => format!("{} Trading", last),
                "product" | "productname" | "title" => format!(
                    "{} {}",
                    ["Slate", "Oak", "Linen"][i % 3],
                    ["Lamp", "Chair", "Desk", "Shelf"][i % 4]
                ),
                "url" | "website" => format!("https://example.invalid/item/{n}"),
                _ => format!("{col} {n}"),
            };
            let width = schema.sizes.get(col).map_or(usize::MAX, |v| v.0 as usize);
            if distinct && (!s.contains(&n.to_string()) || s.len() > width) {
                let suffix = format!("{n:x}");
                s.truncate(width.saturating_sub(suffix.len() + 1));
                if !s.is_empty() {
                    s.push('-');
                }
                s.push_str(&suffix[suffix.len().saturating_sub(width)..]);
            }
            // All generated text above is ASCII, including schema identifiers.
            s.truncate(width);
            V::String(s)
        }
        _ => fail!("choose a fixed value for {col}"),
    };
    Ok(value)
}

impl Txn {
    pub(super) fn generate_rows(mut self, q: &V) -> Result<V> {
        let table = self.target(q)?;
        let access = self.access(&table, READ | INSERT)?;
        // A projected schema can hide a key, check or generated column.
        access.full()?;
        let tenant = access.scope.map(|(col, _)| col.to_owned());
        let schema = self.s.get(&table)?.schema.clone();
        if schema.collection {
            fail!("generate rows for a typed table")
        }
        let count = q["count"]
            .as_u64()
            .filter(|n| (1..=64).contains(n))
            .ok_or_else(|| invalid("generate 1 to 64 rows"))? as usize;
        let seed = q["seed"]
            .as_u64()
            .filter(|n| *n <= u32::MAX as u64)
            .ok_or_else(|| invalid("use a 32-bit unsigned seed"))?;
        let rules: BTreeMap<String, Rule> =
            serde_json::from_value(q.get("rules").cloned().unwrap_or(json!({})))
                .map_err(|_| invalid("invalid generator rules"))?;
        let generated = |c: &str| {
            schema.rules.generate.contains_key(c)
                || schema.rules.row_version.as_deref() == Some(c)
                || tenant.as_deref() == Some(c)
        };
        for (c, rule) in &rules {
            if !schema.fields.contains_key(c) || generated(c) {
                fail!("unknown or generated column {c}")
            }
            match rule {
                Rule::Sequence { .. } if !matches!(schema.fields[c].as_str(), "int" | "bigint") => {
                    fail!("use a sequence on an integer column")
                }
                Rule::Pattern { .. }
                    if !matches!(schema.fields[c].as_str(), "text" | "varchar") =>
                {
                    fail!("use a pattern on a text column")
                }
                Rule::Default
                    if !schema.defaults.contains_key(c)
                        && !schema.rules.literals.contains_key(c) =>
                {
                    fail!("no database default for {c}")
                }
                _ => {}
            }
            if let Rule::Pattern { text } = rule
                && (text.len() > 512 || !text.contains("{n}"))
            {
                fail!("include {{n}} in a pattern of at most 512 bytes")
            }
        }

        let mut drafts = vec![Row::new(); count];
        let mut referenced = BTreeSet::new();
        let mut reference_budget = JsonBudget(1 << 20);
        let mut stride = 1usize;
        for fk in &schema.foreign {
            self.check_cancel()?;
            let cols: Vec<_> = fk.col.split(',').collect();
            let targets: Vec<_> = fk.target.split(',').collect();
            if cols.iter().all(|c| rules.contains_key(*c)) {
                continue;
            }
            self.access(&fk.parent, READ)?.read(&fk.target)?;
            if cols
                .iter()
                .any(|c| generated(c) || rules.contains_key(*c) || !referenced.insert(*c))
            {
                fail!("set all columns of the reference {} together", fk.col)
            }
            // Project only the referenced tuple. The normal SELECT path
            // checks grants and applies the parent's tenant filter.
            let projection: Vec<_> = targets
                .iter()
                .map(|c| json!({"col":c,"as":c,"fn":""}))
                .collect();
            let records = self.query(&json!({"op":"select","table":fk.parent,"cols":projection,
                "limit":64,"result_bytes":1<<20}))?;
            let parents: Vec<_> = records
                .as_array()
                .ok_or_else(|| invalid("expected parent rows"))?
                .iter()
                .filter(|row| targets.iter().all(|c| !row[*c].is_null()))
                .collect();
            if parents.is_empty() {
                if cols
                    .iter()
                    .any(|c| schema.required.contains(*c) || includes(&schema.pk, c))
                {
                    fail!("no usable parent keys in {} for {}", fk.parent, fk.col)
                }
                for row in &mut drafts {
                    for &c in &cols {
                        row.insert(c.into(), V::Null);
                    }
                }
                continue;
            }
            for (i, row) in drafts.iter_mut().enumerate() {
                let parent = parents[(seed as usize + i / stride) % parents.len()];
                for (&c, &target) in cols.iter().zip(&targets) {
                    // Bound retained tuples before cloning a wide key for many rows.
                    serde_json::to_writer(&mut reference_budget, &parent[target])
                        .map_err(|_| invalid("generated keys exceed 1 MiB. Reduce the count"))?;
                    row.insert(c.into(), parent[target].clone());
                }
            }
            if cols.iter().any(|c| includes(&schema.pk, c)) {
                stride = (stride * parents.len()).min(count);
            }
        }
        let automatic = |c: &str| {
            !generated(c)
                && !referenced.contains(c)
                && !rules.contains_key(c)
                && !schema.defaults.contains_key(c)
                && !schema.rules.literals.contains_key(c)
        };
        let counters: Vec<_> = schema
            .fields
            .iter()
            .filter(|(c, ty)| {
                automatic(c) && unique(&schema, c) && matches!(ty.as_str(), "int" | "bigint")
            })
            .map(|(c, _)| json!({"col":c,"fn":"max","as":c}))
            .collect();
        let maxima = if counters.is_empty() {
            V::Null
        } else {
            self.query(&json!({"op":"select","table":table,"cols":counters,"limit":1}))?
        };

        // This is the same isolated execution mode as SQL impact preview.
        // Validate inserts in order, so uniqueness also holds within the batch.
        self.impact = Some(Box::default());
        let mut rng = StdRng::seed_from_u64(seed);
        let mut budget = JsonBudget(1 << 20);
        let mut charge = QueryCharge::default();
        for (i, row) in drafts.iter_mut().enumerate() {
            self.check_cancel()?;
            let n = seed + i as u64 + 1;
            for (c, ty) in &schema.fields {
                if generated(c) || referenced.contains(c.as_str()) {
                    continue;
                }
                let value = match rules.get(c) {
                    Some(Rule::Default) => continue,
                    Some(Rule::Null) => V::Null,
                    Some(Rule::Fixed { value }) => value.clone(),
                    Some(Rule::Pattern { text }) => {
                        V::String(text.replace("{n}", &(i + 1).to_string()))
                    }
                    Some(Rule::Sequence { start }) => json!(
                        start
                            .checked_add(i as i64)
                            .ok_or_else(|| invalid("sequence overflow"))?
                    ),
                    None if !automatic(c) => continue,
                    None if matches!(ty.as_str(), "int" | "bigint") && unique(&schema, c) => {
                        let top = maxima[0][c].as_i64().unwrap_or(0).max(0);
                        json!(
                            top.checked_add(i as i64 + 1)
                                .ok_or_else(|| invalid("integer key exhausted"))?
                        )
                    }
                    None => synthetic(&table, &schema, c, ty, n, &mut rng)?,
                };
                row.insert(c.clone(), value);
            }
            serde_json::to_writer(&mut budget, &row)
                .map_err(|_| invalid("generated rows exceed 1 MiB. Reduce the count"))?;
            let command = json!({"op":"insert","table":table,"row":row});
            charge.output(&self.s.pool, &command)?;
            match self.execute(&command) {
                Err(
                    e @ (Error::CheckViolation
                    | Error::DuplicateKey
                    | Error::NotNull
                    | Error::ForeignKey
                    | Error::Invalid(_)),
                ) => fail!(
                    "row {} failed validation ({e}). Adjust the column rules or row count",
                    i + 1
                ),
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        let mut result = json!({"table":table,"sequence":self.base.seq.to_string()});
        result["rows"] = V::Array(
            drafts
                .into_iter()
                .map(|r| V::Object(r.into_iter().collect()))
                .collect(),
        );
        Ok(result)
    }
}

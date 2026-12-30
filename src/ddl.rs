//! Administrator-only schema edits and store-wide ordered migrations.
//! Replay uses validated edits, never SQL or a caller-provided checksum.
use crate::{Error, Result, engine::Txn, fail, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{collections::BTreeMap, sync::Arc, time::Instant};

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Catalog {
    epoch: u64,
    #[serde(default)]
    extended: bool,
    #[serde(default)]
    rules: bool,
    #[serde(default)]
    sequences: BTreeMap<String, i64>,
    ledger: imbl::Vector<Arc<V>>,
    names: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    constraints: BTreeMap<String, BTreeMap<String, UniqueBinding>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct UniqueBinding {
    pub label: Option<String>,
    pub owns_index: bool,
    // A previous release could record only the index label. Keep it
    // reusable when an administrator re-adds uniqueness to those columns.
    shared_label: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Edit {
    View(String, Option<crate::views::View>),
    Defaults,
    Extended,
    Rules,
    Sequence(String, i64),
    Advance(String, i64),
    KeyMove,
    Install(String, Box<Schema>, i64),
    Bind(String, Vec<Foreign>),
    Migration(V),
    Name(String, String, String),
    Unindex(String, String),
    Unique(String, String),
    DeclareUnique(String, String, UniqueBinding),
    DropUnique(String, String),
    Drop(String),
    Rename(String, String),
    Truncate(String),
    // A distinct WAL edit prevents older readers from skipping the backfill.
    AddVersion(String, Box<Schema>),
    BeginVersion(String, Box<Schema>),
    // Only non-key, unindexed scalar columns may be rewritten.
    Column(String, Box<Schema>, Option<String>, Option<String>),
}
impl Schema {
    pub(crate) fn rewrite_row(
        &self,
        row: &Record,
        from: Option<&String>,
        to: Option<&String>,
    ) -> Arc<Record> {
        let mut fields: Row = row.iter().map(|(c, v)| (c.to_owned(), v.clone())).collect();
        let value = match from {
            Some(c) => fields.remove(c),
            None => to.and_then(|c| self.defaults.get(c)).cloned(),
        };
        if let (Some(c), Some(v)) = (to, value) {
            fields.insert(c.clone(), v);
        }
        Arc::new(fields.into())
    }
    pub(crate) fn validate_edit_row(
        &self,
        dir: &std::path::Path,
        row: &Record,
        scan: Option<&str>,
    ) -> Result<()> {
        if let Some(c) = scan {
            match row.get(c).filter(|v| !v.is_null()) {
                Some(v) => self.validate_cell(c, &mut expand(dir, v)?)?,
                None if self.required.contains(c) => return Err(Error::NotNull),
                None => {}
            }
        } else {
            self.rules.check(dir, |c| row.get(c))?;
        }
        Ok(())
    }
    pub(crate) fn valid_cols(&self, cols: &str) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        cols.split(',')
            .all(|c| self.fields.contains_key(c) && seen.insert(c))
            && seen.len() <= 32
    }
    pub(crate) fn check_reference(&self, f: &Foreign, parent: &Schema) -> Result<()> {
        if self
            .rules
            .row_version
            .as_ref()
            .is_some_and(|c| includes(&f.col, c))
            || !self.valid_cols(&f.col)
            || !(parent.pk == f.target || parent.unique.contains(&f.target))
            || !matches!(f.action.as_str(), "cascade" | "restrict" | "set null")
            || f.action == "set null" && f.col.split(',').any(|c| self.required.contains(c))
            || !f
                .col
                .split(',')
                .map(|c| self.fields.get(c))
                .eq(f.target.split(',').map(|c| parent.fields.get(c)))
        {
            fail!("invalid foreign key")
        }
        Ok(())
    }
    pub(crate) fn validate_defaults(&mut self) -> Result<()> {
        let mut defaults = std::mem::take(&mut self.defaults);
        for (c, v) in &mut defaults {
            if !self.fields.contains_key(c)
                || includes(&self.pk, c)
                || v.is_null()
                || v.is_array()
                || v.is_object()
                || v.to_string().len() > 1024
            {
                fail!("expected a non-key scalar default up to 1024 bytes")
            }
            self.validate_cell(c, v)?;
        }
        self.defaults = defaults;
        Ok(())
    }
}
impl State {
    pub(crate) fn rules_enabled(&self) -> bool {
        self.ddl.as_ref().is_some_and(|c| c.rules)
    }
    pub(crate) fn sequence(&self, id: &str) -> Option<i64> {
        self.ddl.as_ref()?.sequences.get(id).copied()
    }
    pub(crate) fn extended(&self) -> bool {
        self.ddl.as_ref().is_some_and(|c| c.extended)
    }
    pub(crate) fn schema_epoch(&self) -> u64 {
        self.ddl.as_ref().map_or(0, |c| c.epoch)
    }
    pub(crate) fn migrations(&self) -> V {
        self.ddl
            .as_ref()
            .map_or_else(|| json!([]), |c| json!(c.ledger))
    }
    pub(crate) fn named(&self, t: &str) -> Option<&BTreeMap<String, String>> {
        self.ddl.as_ref()?.names.get(t)
    }
    pub(crate) fn index_list(&self, t: &str) -> Result<V> {
        let tab = self.get(t)?;
        Ok(V::Array(
            tab.idx
                .keys()
                .map(|cols| {
                    let label = self
                        .named(t)
                        .and_then(|names| names.iter().find(|(_, v)| *v == cols))
                        .map(|(k, _)| k);
                    json!({"name":label,"columns":cols.split(',').collect::<Vec<_>>()})
                })
                .collect(),
        ))
    }
    pub(crate) fn edit_schema(&mut self, e: &Edit) -> Result<()> {
        self.edit_with(e, None, None)
    }
    pub(crate) fn edit_with(
        &mut self,
        e: &Edit,
        ready: Option<crate::pages::Rows>,
        statement: Option<&crate::Statement>,
    ) -> Result<()> {
        let cat = Arc::make_mut(self.ddl.get_or_insert_with(Default::default));
        let bad = || invalid("invalid schema edit");
        match e {
            Edit::View(id, Some(view)) => {
                if self.tables.contains_key(id) || self.views.contains_key(id) {
                    return Err(Error::TableExists);
                }
                if self.views.len() >= 128 {
                    fail!("view capacity reached")
                }
                self.views.insert(id.clone(), Arc::new(view.clone()));
            }
            Edit::View(id, None) => {
                self.views
                    .remove(id)
                    .ok_or_else(|| invalid("unknown view"))?;
            }
            Edit::Sequence(id, start) => {
                cat.rules = true;
                cat.extended = true;
                cat.sequences.insert(id.clone(), *start);
            }
            Edit::Advance(id, next) => {
                *cat.sequences.get_mut(id).ok_or_else(bad)? = *next;
                return Ok(());
            }
            Edit::KeyMove => return Ok(()),
            Edit::Rules => {
                cat.rules = true;
                cat.extended = true;
            }
            Edit::Install(t, s, watermark) => {
                cat.rules = true;
                cat.extended = true;
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                tab.schema = (**s).clone();
                tab.identity = *watermark;
            }
            Edit::Extended => cat.extended = true,
            Edit::Bind(t, keys) => {
                cat.rules |= keys.iter().any(|k| k.update_cascade);
                cat.extended = true;
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?)
                    .schema
                    .foreign
                    .extend(keys.iter().cloned());
            }
            Edit::Defaults => return Ok(()),
            Edit::Migration(row) => {
                if row["version"] != cat.ledger.len() + 1 || row["commit_seq"] != self.seq + 1 {
                    return Err(Error::MigrationMismatch);
                }
                cat.ledger.push_back(Arc::new(row.clone()));
                return Ok(());
            }
            Edit::Name(t, n, c) => {
                cat.names
                    .entry(t.clone())
                    .or_default()
                    .insert(n.clone(), c.clone());
                return Ok(());
            }
            Edit::DropUnique(t, c) => {
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                if !tab.schema.unique.remove(c) {
                    return Err(bad());
                }
                let binding = cat.constraints.get_mut(t).and_then(|b| b.remove(c));
                let names = cat.names.entry(t.clone()).or_default();
                let owned = binding
                    .as_ref()
                    .map_or_else(|| !names.values().any(|cols| cols == c), |b| b.owns_index);
                if let Some(label) = binding.filter(|b| !b.shared_label).and_then(|b| b.label) {
                    names.remove(&label);
                }
                if owned
                    && !tab.schema.foreign.iter().any(|f| f.col == *c)
                    && !tab.schema.partial.iter().any(|p| p.columns == *c)
                {
                    tab.idx.remove(c).ok_or_else(bad)?;
                    tab.secondary_ranks.remove(c);
                    tab.composites.remove(c);
                    tab.statistics = None;
                }
            }
            Edit::Unique(t, c) | Edit::DeclareUnique(t, c, _) => {
                if let Edit::DeclareUnique(_, _, binding) = e {
                    if binding.shared_label {
                        if binding
                            .label
                            .as_ref()
                            .and_then(|n| cat.names.get(t)?.get(n))
                            != Some(c)
                        {
                            return Err(Error::Conflict);
                        }
                    } else if let Some(label) = &binding.label
                        && cat
                            .names
                            .entry(t.clone())
                            .or_default()
                            .insert(label.clone(), c.clone())
                            .is_some()
                    {
                        return Err(Error::IndexExists);
                    }
                    cat.constraints
                        .entry(t.clone())
                        .or_default()
                        .insert(c.clone(), binding.clone());
                }
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                if !tab.idx.contains_key(c)
                    || !tab.schema.valid_cols(c)
                    || !tab.schema.unique.insert(c.clone())
                {
                    return Err(bad());
                }
                cat.extended |= c.contains(',');
            }
            Edit::Unindex(t, c) => {
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?)
                    .composites
                    .remove(c);
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?)
                    .secondary_ranks
                    .remove(c);
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?).statistics = None;
                if let Some(names) = cat.names.get_mut(t) {
                    names.retain(|_, v| v != c);
                }
                Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?)
                    .idx
                    .remove(c)
                    .ok_or_else(bad)?;
            }
            Edit::Drop(t) => {
                self.tables.remove(t).ok_or_else(bad)?;
                cat.names.remove(t);
                cat.constraints.remove(t);
                self.events.retain(|v| v.table != *t);
                self.streams.trimmed.remove(t);
            }
            Edit::Rename(t, to) => {
                let tab = self.tables.remove(t).ok_or_else(bad)?;
                self.tables.insert(to.clone(), tab);
                if let Some(bindings) = cat.constraints.remove(t) {
                    cat.constraints.insert(to.clone(), bindings);
                }
                if let Some(names) = cat.names.remove(t) {
                    cat.names.insert(to.clone(), names);
                }
                for event in &mut self.events {
                    if event.table == *t {
                        Arc::make_mut(event).table = to.clone();
                    }
                }
                if let Some(last) = self.streams.trimmed.remove(t) {
                    self.streams.trimmed.insert(to.clone(), last);
                }
            }
            Edit::Truncate(t) => {
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                tab.statistics = None;
                tab.rows = Default::default();
                tab.rank = None;
                tab.secondary_ranks.clear();
                tab.composites.clear();
                for index in tab.idx.values_mut() {
                    *index = Default::default();
                }
                self.events.retain(|v| v.table != *t);
                self.streams.trimmed.remove(t);
            }
            Edit::BeginVersion(t, schema) => {
                cat.rules = true;
                cat.extended = true;
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                if tab.schema.rules.row_version.is_some() {
                    return Err(bad());
                }
                tab.schema = (**schema).clone();
                tab.schema.rules.backfilling = true;
                tab.rows.pending_version = tab.schema.rules.row_version.clone();
            }
            Edit::AddVersion(t, schema) => {
                cat.rules = true;
                cat.extended = true;
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                let col = schema.rules.row_version.as_ref().ok_or_else(bad)?;
                if tab.schema.rules.row_version.is_some() || tab.version_clock != 0 {
                    return Err(bad());
                }
                if let Some(rows) = ready {
                    tab.rows = rows;
                } else {
                    // Replay and publication enumerate the same logical lexical
                    // key order irrespective of page layout or checkpoint age.
                    let original = tab.rows.clone();
                    for (i, item) in original.iter().enumerate() {
                        if let Some(s) = statement {
                            s.check()?;
                        }
                        let (key, _, row) = item?;
                        let version = i64::try_from(i + 1).map_err(|_| bad())?;
                        let patch = Row::from([(col.clone(), json!(version))]);
                        let new = Arc::new(Record::patch(Some(&row), &patch));
                        tab.rows
                            .put(&key, true, Some(new), self.seq + 1, &self.pool)?;
                    }
                }
                tab.version_clock = i64::try_from(tab.rows.len()).map_err(|_| bad())?;
                tab.schema = (**schema).clone();
            }
            Edit::Column(t, schema, from, to) => {
                let tab = Arc::make_mut(self.tables.get_mut(t).ok_or_else(bad)?);
                tab.composites
                    .retain(|c, _| crate::rank::Composite::eligible(schema, c));
                tab.secondary_ranks
                    .retain(|c, _| schema.required.contains(c));
                let default = to.as_ref().and_then(|c| schema.defaults.get(c));
                if let Some(rows) = ready {
                    tab.rows = rows;
                } else if from.is_some() || default.is_some() {
                    let original = tab.rows.clone();
                    for entry in original.iter() {
                        let (key, _, row) = entry?;
                        if let Some(s) = statement {
                            s.check()?;
                        }
                        tab.rows.put(
                            &key,
                            true,
                            Some(schema.rewrite_row(&row, from.as_ref(), to.as_ref())),
                            self.seq + 1,
                            &self.pool,
                        )?;
                    }
                }
                tab.schema = (**schema).clone();
            }
        }
        cat.epoch = self.seq + 1;
        Ok(())
    }
}

impl Txn {
    pub(crate) fn bind_keys(&mut self, q: &V) -> Result<()> {
        let t = self.target(q)?;
        let keys: Vec<Foreign> = serde_json::from_value(q["foreign"].clone())?;
        let edit = self.foreign_edit(t, keys, false)?;
        self.put(Change::Ddl(edit))
    }
    fn foreign_edit(&mut self, t: String, keys: Vec<Foreign>, append: bool) -> Result<Edit> {
        let tab = self.s.get(&t)?;
        if tab.schema.collection
            || (!append && !tab.schema.foreign.is_empty())
            || keys.is_empty()
            || keys.len() + tab.schema.foreign.len() > 1024
            || self.s.tenant_column(&t).is_some()
        {
            fail!("invalid binding")
        }
        let mut combined = tab.schema.clone();
        combined.foreign.extend(keys.iter().cloned());
        combined.rules.validate(&combined, &self.s)?;
        for f in &keys {
            if f.name
                .as_ref()
                .is_some_and(|n| self.s.named(&t).is_some_and(|names| names.contains_key(n)))
            {
                return Err(Error::IndexExists);
            }
            let parent = self.s.get(&f.parent)?;
            if self.s.tenant_column(&f.parent).is_some() {
                return Err(Error::Denied);
            }
            tab.schema.check_reference(f, &parent.schema)?;
        }
        for r in tab.rows.values() {
            self.check_cancel()?;
            let r = r?;
            for f in &keys {
                if let Some(v) = tuple(&f.col, |c| r.get(c))
                    && self
                        .s
                        .get(&f.parent)?
                        .lookup(&f.target, &v)?
                        .next()
                        .transpose()?
                        .is_none()
                {
                    return Err(Error::ForeignKey);
                }
            }
        }
        for f in &keys {
            if !self.s.get(&t)?.idx.contains_key(&f.col) {
                self.put(Change::Index(t.clone(), f.col.clone()))?;
            }
        }
        // Older readers understand Bind but would ignore the update action.
        if keys.iter().any(|k| k.update_cascade) {
            self.put(Change::Ddl(Edit::Rules))?;
        }
        Ok(Edit::Bind(t, keys))
    }
    pub(crate) fn migrate(&mut self, q: &V) -> Result<V> {
        let version = q["version"]
            .as_u64()
            .filter(|v| (1..=4096).contains(v))
            .ok_or_else(|| invalid("migration version must be 1..4096"))?;
        let label = name(text(q, "name")?)?;
        let steps = q["statements"]
            .as_array()
            .filter(|a| (1..=128).contains(&a.len()))
            .ok_or_else(|| invalid("expected 1..128 DDL statements"))?;
        let encoded = serde_json::to_vec(steps)?;
        if encoded.len() > 1 << 20 {
            fail!("migration exceeds 1 MiB")
        }
        let checksum = crate::storage::digest(&encoded);
        let count = self.s.ddl.as_ref().map_or(0, |c| c.ledger.len());
        if let Some(row) = self
            .s
            .ddl
            .as_ref()
            .and_then(|c| c.ledger.get(version as usize - 1))
        {
            if row["checksum"] != checksum || row["name"] != label {
                return Err(Error::MigrationMismatch);
            }
            return Ok(json!({"applied":false,"migration":row}));
        }
        if version != count as u64 + 1 {
            return Err(Error::MigrationMismatch);
        }
        let start = Instant::now();
        for step in steps {
            self.check_cancel()?;
            let stmt = crate::sql::parse(
                step.as_str()
                    .ok_or_else(|| invalid("expected SQL string"))?,
                &V::Null,
            )?;
            if !matches!(
                text(&stmt, "op")?,
                "database"
                    | "create_sequence"
                    | "create_view"
                    | "drop_view"
                    | "create"
                    | "collection"
                    | "index"
                    | "drop_table"
                    | "drop_index"
                    | "add_column"
                    | "alter_column"
                    | "add_check"
                    | "add_unique"
                    | "drop_unique"
                    | "drop_constraint"
                    | "drop_foreign"
                    | "drop_check"
                    | "add_foreign"
                    | "drop_column"
                    | "rename_column"
                    | "rename_table"
                    | "truncate"
            ) {
                fail!("migration expects schema statements only")
            }
            let target = if matches!(stmt["op"].as_str(), Some("create_view" | "drop_view")) {
                &stmt["name"]
            } else {
                &stmt["table"]
            };
            if let Some(t) = target.as_str()
                && !t.contains('.')
            {
                return Err(Error::NoDatabaseSelected);
            }
            self.execute(&stmt)?;
        }
        let row = json!({"name":label,"version":version,"checksum":checksum,"applied_by":self.actor,"applied_at":now(),"duration_ms":start.elapsed().as_millis(),"commit_seq":self.s.seq+1});
        self.put(Change::Ddl(Edit::Migration(row.clone())))?;
        self.audit("migrate")?;
        Ok(json!({"applied":true,"migration":row}))
    }
    pub(crate) fn add_index(&mut self, t: &str, c: &str, q: &V, guard: bool) -> Result<V> {
        let tab = self.s.get(t)?;
        let label = q
            .get("index")
            .map(|_| name(text(q, "index")?))
            .transpose()?;
        if label.as_ref().is_some_and(|n| {
            tab.schema.rules.check_names.contains_key(n)
                || tab
                    .schema
                    .foreign
                    .iter()
                    .any(|f| f.name.as_ref() == Some(n))
        }) {
            return Err(Error::IndexExists);
        }
        if let Some(old) = label.as_ref().and_then(|n| self.s.named(t)?.get(n)) {
            if !guard {
                return Err(Error::IndexExists);
            }
            if old != c {
                return Err(Error::SchemaMismatch);
            }
            return Ok(json!(false));
        }
        if tab.idx.contains_key(c) {
            if guard {
                return Ok(json!(false));
            }
            return Err(Error::IndexExists);
        }
        if !tab.schema.collection && c.split(',').any(|k| !tab.schema.fields.contains_key(k)) {
            return Err(Error::ColumnNotFound);
        }
        self.put(Change::Index(t.into(), c.into()))?;
        self.audit("index")?;
        if let Some(n) = label {
            self.put(Change::Ddl(Edit::Name(t.into(), n, c.into())))?;
        }
        Ok(json!(true))
    }

    pub(crate) fn alter(&mut self, q: &V) -> Result<V> {
        self.alter_mode(q, false)
    }
    pub(crate) fn alter_mode(&mut self, q: &V, online: bool) -> Result<V> {
        let op = text(q, "op")?;
        let t = self.target(q)?;
        let guard = match q.get("if_exists") {
            None => false,
            Some(v) => v.as_bool().ok_or_else(|| invalid("invalid if_exists"))?,
        };
        let Some(tab) = self.s.tables.get(&t) else {
            if guard && op == "drop_table" {
                return Ok(json!(false));
            }
            return Err(Error::TableNotFound);
        };
        let mut schema = tab.schema.clone();
        let other_label = |n: &String| {
            schema.rules.check_names.contains_key(n)
                || schema.foreign.iter().any(|f| f.name.as_ref() == Some(n))
        };
        let op = if op == "drop_constraint" {
            let n = name(text(q, "index")?)?;
            if schema.rules.check_names.contains_key(&n) {
                "drop_check"
            } else if other_label(&n) {
                "drop_foreign"
            } else {
                "drop_unique"
            }
        } else {
            op
        };
        if schema.rules.backfilling && !online {
            fail!("version backfill pending")
        }
        let scoped = matches!(op, "drop_table" | "rename_table" | "truncate");
        if scoped
            && (self
                .s
                .tables
                .values()
                .any(|other| other.schema.foreign.iter().any(|f| f.parent == t))
                || self
                    .s
                    .users
                    .values()
                    .any(|u| u.rights.contains_key(&t) || u.deny.contains_key(&t))
                || self
                    .s
                    .streams
                    .cursors
                    .keys()
                    .any(|k| k.split(':').nth(1) == Some(&t))
                || self.s.plans.values().any(|p| p["table"] == t)
                || self.s.tenant_column(&t).is_some())
        {
            return Err(Error::DependencyExists);
        }
        let metadata = matches!(op, "alter_column" | "add_check");
        if !metadata
            && !matches!(
                op,
                "add_column"
                    | "drop_index"
                    | "add_unique"
                    | "drop_unique"
                    | "drop_constraint"
                    | "drop_foreign"
                    | "drop_check"
                    | "add_foreign"
            )
            && self.s.hooks.values().any(|h| h["table"] == t)
        {
            return Err(Error::DependencyExists);
        }
        if !metadata
            && self
                .changes
                .iter()
                .any(|c| matches!(c,Change::Write(table,_,_) if table==&t))
        {
            fail!("apply schema edits before row writes")
        }
        let edit = match op {
            "alter_column" | "add_check" => {
                if schema.collection {
                    fail!("expected a relational table")
                }
                let mut scan = None;
                let check = op == "add_check";
                if check {
                    if q.get("index").is_some() {
                        let n = name(text(q, "index")?)?;
                        if other_label(&n)
                            || self.s.named(&t).is_some_and(|names| names.contains_key(&n))
                        {
                            return Err(Error::IndexExists);
                        }
                        schema
                            .rules
                            .check_names
                            .insert(n, schema.rules.checks.len());
                    }
                    schema
                        .rules
                        .checks
                        .push(serde_json::from_value(q["check"].clone())?);
                } else {
                    let c = name(text(q, "column")?)?;
                    let old = schema.fields.get(&c).ok_or(Error::ColumnNotFound)?;
                    if includes(&schema.pk, &c) || self.s.tenant_column(&t) == Some(&c) {
                        return Err(Error::DependencyExists);
                    }
                    match text(q, "action")? {
                        "type" => {
                            let ty = text(q, "type")?;
                            if tab.idx.keys().any(|k| includes(k, &c))
                                || schema.partial.iter().any(|p| p.field == c)
                                || schema.rules.generate.contains_key(&c)
                            {
                                return Err(Error::DependencyExists);
                            }
                            // Only change domains with identical physical representation.
                            if !matches!(
                                (old.as_str(), ty),
                                ("int" | "bigint", "int" | "bigint")
                                    | ("text" | "varchar", "text" | "varchar")
                                    | ("decimal", "decimal")
                            ) {
                                fail!("unsupported column conversion")
                            }
                            schema.sizes.remove(&c);
                            if let Some(size) = q.get("size") {
                                let (w, s): (u32, u32) = serde_json::from_value(size.clone())?;
                                if w == 0
                                    || !matches!(ty, "decimal" | "varchar")
                                    || (ty == "varchar" && s != 0)
                                    || (ty == "decimal" && (w > 1000 || s > w))
                                {
                                    fail!("invalid precision")
                                }
                                schema.sizes.insert(c.clone(), (w, s));
                            }
                            schema.fields.insert(c.clone(), ty.into());
                            scan = Some(c);
                        }
                        "set_not_null" => {
                            schema.required.insert(c.clone());
                            scan = Some(c);
                        }
                        "drop_not_null" => {
                            if schema
                                .rules
                                .generate
                                .get(&c)
                                .is_some_and(|k| k == "identity")
                            {
                                return Err(Error::DependencyExists);
                            }
                            schema.required.remove(&c);
                        }
                        "set_default" | "drop_default" => {
                            if schema.rules.generate.contains_key(&c)
                                || schema.rules.literals.contains_key(&c)
                            {
                                return Err(Error::DependencyExists);
                            }
                            if q["action"] == "set_default" {
                                schema.defaults.insert(c, q["value"].clone());
                            } else {
                                schema.defaults.remove(&c);
                            }
                        }
                        _ => fail!("unknown column change"),
                    }
                }
                schema.validate_defaults()?;
                schema.rules.validate(&schema, &self.s)?;
                if check || scan.is_some() {
                    for row in tab.rows.values() {
                        self.check_cancel()?;
                        let row = row?;
                        schema.validate_edit_row(&self.dir, &row, scan.as_deref())?;
                    }
                }
                if check {
                    self.put(Change::Ddl(Edit::Rules))?;
                }
                Edit::Column(t.clone(), Box::new(schema), None, None)
            }
            "drop_table" => Edit::Drop(t.clone()),
            "truncate" => Edit::Truncate(t.clone()),
            "rename_table" => {
                let db = t.split_once('.').ok_or(Error::DatabaseNotFound)?.0;
                let to = format!("{}.{}", db, name(text(q, "to")?)?);
                if self.s.tables.contains_key(&to) || self.s.views.contains_key(&to) {
                    return Err(Error::TableExists);
                }
                Edit::Rename(t.clone(), to)
            }
            "add_foreign" => {
                let mut f: Foreign = serde_json::from_value(q["foreign"].clone())?;
                f.parent = table(t.split('.').next().unwrap_or_default(), &f.parent)?;
                self.foreign_edit(t.clone(), vec![f], true)?
            }
            "drop_check" | "drop_foreign" => {
                let label = q
                    .get("index")
                    .map(|_| name(text(q, "index")?))
                    .transpose()?;
                let mut found = None;
                if op == "drop_check" {
                    if let Some(label) = label {
                        found = schema.rules.check_names.get(&label).copied();
                    } else {
                        for (i, c) in schema.rules.checks.iter().enumerate() {
                            if serde_json::to_value(c)? == q["check"] && found.replace(i).is_some()
                            {
                                return Err(Error::SchemaMismatch);
                            }
                        }
                    }
                } else {
                    let parent = q
                        .get("parent")
                        .map(|_| table(t.split('.').next().unwrap_or_default(), text(q, "parent")?))
                        .transpose()?;
                    for (i, f) in schema.foreign.iter().enumerate() {
                        let matches = if let Some(n) = &label {
                            f.name.as_ref() == Some(n)
                        } else {
                            f.col == text(q, "column")?
                                && parent
                                    .as_ref()
                                    .is_none_or(|p| p == &f.parent && q["target"] == f.target)
                        };
                        if matches && found.replace(i).is_some() {
                            return Err(Error::SchemaMismatch);
                        }
                    }
                }
                let Some(i) = found else {
                    if guard {
                        return Ok(json!(false));
                    }
                    return Err(Error::IndexNotFound);
                };
                if op == "drop_check" {
                    schema.rules.checks.remove(i);
                    schema.rules.check_names.retain(|_, pos| {
                        if *pos == i {
                            return false;
                        }
                        if *pos > i {
                            *pos -= 1
                        }
                        true
                    });
                } else {
                    // Legacy metadata cannot distinguish user-created and implicit indexes.
                    schema.foreign.remove(i);
                }
                Edit::Column(t.clone(), Box::new(schema), None, None)
            }
            "drop_unique" => {
                let cols = if let Some(label) = q.get("index") {
                    let label = name(label.as_str().ok_or_else(|| invalid("constraint name"))?)?;
                    self.s
                        .named(&t)
                        .and_then(|m| m.get(&label))
                        .filter(|c| {
                            self.s
                                .ddl
                                .as_ref()
                                .and_then(|d| d.constraints.get(&t)?.get(*c))
                                .is_none_or(|b| b.label.as_ref() == Some(&label))
                        })
                        .cloned()
                } else {
                    Some(text(q, "column")?.to_ascii_lowercase())
                };
                let Some(cols) = cols.filter(|c| schema.unique.contains(c)) else {
                    if guard {
                        return Ok(json!(false));
                    }
                    return Err(Error::IndexNotFound);
                };
                if self.s.tables.values().any(|child| {
                    child
                        .schema
                        .foreign
                        .iter()
                        .any(|f| f.parent == t && f.target == cols)
                }) {
                    return Err(Error::DependencyExists);
                }
                Edit::DropUnique(t.clone(), cols)
            }
            "add_unique" => {
                let cols = text(q, "column")?.to_ascii_lowercase();
                if schema.collection || !schema.valid_cols(&cols) {
                    fail!("invalid unique columns")
                }
                let label = q
                    .get("index")
                    .map(|_| name(text(q, "index")?))
                    .transpose()?;
                let existing = label.as_ref().and_then(|n| self.s.named(&t)?.get(n));
                let shared_label = existing.is_some();
                if label.as_ref().is_some_and(other_label)
                    || schema.unique.contains(&cols)
                    || cols == schema.pk
                    || existing.is_some_and(|c| c != &cols)
                {
                    return Err(Error::IndexExists);
                }
                let owns_index = !tab.idx.contains_key(&cols);
                if owns_index {
                    self.put(Change::Index(t.clone(), cols.clone()))?;
                }
                // Posting lists are value-ordered. Only equal adjacent keys
                // need decoding, and SQL NULL does not participate in UNIQUE.
                let mut previous = None;
                for entry in self.s.get(&t)?.idx[&cols].index_values() {
                    self.check_cancel()?;
                    let key = entry?;
                    if previous.as_ref() == Some(&key) && key != "null" {
                        let null_tuple = cols.contains(',')
                            && serde_json::from_str::<Vec<V>>(&key)?.iter().any(V::is_null);
                        if !null_tuple {
                            return Err(Error::DuplicateKey);
                        }
                    }
                    previous = Some(key);
                }
                Edit::DeclareUnique(
                    t.clone(),
                    cols,
                    UniqueBinding {
                        label,
                        owns_index,
                        shared_label,
                    },
                )
            }
            "drop_index" => {
                let label = text(q, "index")?;
                let Some(cols) = self
                    .s
                    .named(&t)
                    .and_then(|names| names.get(label))
                    .cloned()
                    .or_else(|| tab.idx.contains_key(label).then(|| label.to_owned()))
                else {
                    if guard {
                        return Ok(json!(false));
                    }
                    return Err(Error::IndexNotFound);
                };
                if schema.partial.iter().any(|p| p.columns == cols)
                    || schema.unique.contains(&cols)
                    || schema.foreign.iter().any(|f| f.col == cols)
                {
                    return Err(Error::DependencyExists);
                }
                Edit::Unindex(t.clone(), cols)
            }
            "add_column" => {
                let mut add: Schema = serde_json::from_value(q["schema"].clone())?;
                let version = add.rules.row_version.take();
                if add.fields.len() != 1
                    || add.collection
                    || schema.collection
                    || !add.pk.is_empty()
                    || !add.foreign.is_empty()
                    || !add.unique.is_empty()
                    || !add.partial.is_empty()
                    || !add.rules.empty()
                {
                    fail!("expected one non-key column")
                }
                let (c, ty) = add.fields.first_key_value().ok_or(Error::ColumnNotFound)?;
                let c = name(c)?;
                if !add.fields.contains_key(&c)
                    || !matches!(
                        ty.as_str(),
                        "int"
                            | "bigint"
                            | "boolean"
                            | "bool"
                            | "decimal"
                            | "double"
                            | "uuid"
                            | "varchar"
                            | "text"
                            | "date"
                            | "datetime"
                            | "timestamp"
                            | "json"
                            | "binary"
                            | "blob"
                    )
                    || add.required.iter().any(|k| k != &c)
                    || add.sizes.iter().any(|(k, (w, s))| {
                        k != &c || *w == 0 || s > w || ty == "decimal" && *w > 1000
                    })
                {
                    fail!("invalid column definition")
                }
                let ty = ty.clone();
                if version.as_ref().is_some_and(|v| v != &c) {
                    fail!("invalid rowversion column")
                }
                add.validate_defaults()?;
                if let Some(old) = schema.fields.get(&c) {
                    if q["if_not_exists"] != true {
                        return Err(Error::ColumnExists);
                    }
                    if *old != ty
                        || schema.sizes.get(&c) != add.sizes.get(&c)
                        || schema.required.contains(&c) != add.required.contains(&c)
                        || schema.defaults.get(&c) != add.defaults.get(&c)
                        || (schema.rules.row_version.as_ref() == Some(&c)) != version.is_some()
                    {
                        return Err(Error::SchemaMismatch);
                    }
                    return Ok(json!(false));
                }
                if version.is_none()
                    && !add.required.is_empty()
                    && add.defaults.is_empty()
                    && tab.rows.len() > 0
                {
                    fail!("nonempty table requires a default for a required column")
                }
                schema.fields.insert(c.clone(), ty);
                schema.sizes.extend(add.sizes);
                schema.required.extend(add.required);
                schema.defaults.extend(add.defaults);
                if let Some(col) = version {
                    if schema.rules.row_version.replace(col).is_some() {
                        fail!("duplicate rowversion")
                    }
                    schema.rules.validate(&schema, &self.s)?;
                    if online {
                        Edit::BeginVersion(t.clone(), Box::new(schema))
                    } else {
                        Edit::AddVersion(t.clone(), Box::new(schema))
                    }
                } else {
                    Edit::Column(t.clone(), Box::new(schema), None, Some(c))
                }
            }
            "drop_column" | "rename_column" => {
                let c = name(text(q, "column")?)?;
                let Some(ty) = schema.fields.remove(&c) else {
                    if guard && op == "drop_column" {
                        return Ok(json!(false));
                    }
                    return Err(Error::ColumnNotFound);
                };
                if schema.rules.references(&c)
                    || includes(&schema.pk, &c)
                    || schema.partial.iter().any(|p| p.field == c)
                    || tab.idx.keys().any(|idx| idx.split(',').any(|k| k == c))
                {
                    return Err(Error::DependencyExists);
                }
                let to = if op == "rename_column" {
                    Some(name(text(q, "to")?)?)
                } else {
                    None
                };
                let size = schema.sizes.remove(&c);
                let required = schema.required.remove(&c);
                let default = schema.defaults.remove(&c);
                if let Some(n) = &to {
                    if schema.fields.insert(n.clone(), ty).is_some() {
                        return Err(Error::ColumnExists);
                    }
                    if let Some(v) = size {
                        schema.sizes.insert(n.clone(), v);
                    }
                    if required {
                        schema.required.insert(n.clone());
                    }
                    if let Some(v) = default {
                        schema.defaults.insert(n.clone(), v);
                    }
                }
                Edit::Column(t.clone(), Box::new(schema), Some(c), to)
            }
            _ => fail!("unknown schema operation"),
        };
        self.put(Change::Ddl(edit))?;
        if let Some(policy) = &self.s.policy {
            policy
                .validate(&self.s)
                .map_err(|_| Error::DependencyExists)?;
        }
        self.s
            .validate_definitions()
            .map_err(|_| Error::DependencyExists)?;
        self.put(Change::Audit(json!({"action":op,"table":t})))?;
        Ok(json!(true))
    }
}

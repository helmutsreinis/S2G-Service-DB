//! Revalidate a private write set at its new position in the commit order.
//! The caller holds the writer lock. No observer can see the replay scratch state.
use super::*;
use std::collections::BTreeSet;

fn unchanged(base: &State, current: &State, table: &str, k: &str) -> Result<Option<u64>> {
    let original = base.get(table)?.rows.version(k)?;
    if current.get(table)?.rows.version(k)? != original {
        return Err(Error::Conflict);
    }
    Ok(original)
}

// Rows absent from both roots can still have been inserted and deleted
// between them. Check the retained suffix once for all new keys. If the
// evidence has expired or would require a long scan under the lock, retry.
fn check_absences(current: &State, since: u64, keys: &BTreeSet<(&str, &str)>) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    for (name, _) in keys {
        if let Some(last) = current.streams.trimmed.get(*name)
            && crate::streams::position(last)?.0 > since
        {
            return Err(Error::Conflict);
        }
    }
    for (i, event) in current
        .events
        .iter()
        .rev()
        .take_while(|e| e.seq > since)
        .enumerate()
    {
        if i >= 65536
            || event.operation == "DELETE"
                && keys.contains(&(event.table.as_str(), key(&event.key)?.as_str()))
        {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

// The cascade already staged every required delete and nullification.
// Detect new children, including children in a table created after BEGIN.
// Never expand a previously authorized plan here.
fn check_inbound(current: &State, since: u64, table: &str, k: &str) -> Result<()> {
    let id = serde_json::from_str(k)?;
    for child in current.tables.values() {
        for fk in child.schema.foreign.iter().filter(|fk| fk.parent == table) {
            for other in child.lookup(&fk.col, &id)? {
                if child.rows.version(&other?)?.is_none_or(|seq| seq > since) {
                    return Err(Error::Conflict);
                }
            }
        }
    }
    Ok(())
}

fn changed_keys(current: &State, t: &str, since: u64, wide: bool) -> Result<BTreeSet<String>> {
    if current
        .streams
        .trimmed
        .get(t)
        .map(|id| crate::streams::position(id))
        .transpose()?
        .is_some_and(|p| p.0 > since)
    {
        return Err(Error::Conflict);
    }
    let mut keys = BTreeSet::new();
    for (i, e) in current
        .events
        .iter()
        .rev()
        .take_while(|e| e.seq > since)
        .enumerate()
    {
        if i >= if wide { 65536 } else { 8192 } {
            return Err(Error::Conflict);
        }
        if e.table == t {
            keys.insert(key(&e.key)?);
            if keys.len() > if wide { 16384 } else { 256 } {
                return Err(Error::Conflict);
            }
        }
    }
    Ok(keys)
}

// The wide pass runs outside the writer gate. Walk changed table keys
// without materializing a set or depending on unrelated stream retention.
// Across checkpoint generations fall back to the checked event suffix.
fn validation_keys(
    base: &State,
    current: &State,
    t: &str,
    wide: bool,
    mut visit: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    // Even a single writer group can evict the entire event suffix.
    // In the final pass retain the same key budget as the stream path.
    let expired = current
        .streams
        .trimmed
        .get(t)
        .map(|id| crate::streams::position(id))
        .transpose()?
        .is_some_and(|p| p.0 > base.seq);
    let mut remaining = 256usize;
    if (wide || expired)
        && Arc::ptr_eq(&base.blob_epoch, &current.blob_epoch)
        && base
            .get(t)?
            .rows
            .visit_changes(&current.get(t)?.rows, |k| {
                if !wide {
                    remaining = remaining.checked_sub(1).ok_or(Error::Conflict)?;
                }
                visit(k)
            })?
    {
        return Ok(());
    }
    for k in changed_keys(current, t, base.seq, wide)? {
        visit(&k)?;
    }
    Ok(())
}

pub(super) struct KeyValidation<'a> {
    table: &'a str,
    columns: &'a str,
    build: bool,
    pub(super) foreign: Option<&'a Foreign>,
}

impl Txn {
    // Preflight under the gate without reading payloads. If the combined
    // change set is too large, drain it outside the lock and try again.
    pub(super) fn small_key_delta(&self, current: &State) -> Result<bool> {
        let Some(plan) = self.key_validation() else {
            return Ok(false);
        };
        let mut remaining = 256usize;
        for t in std::iter::once(plan.table).chain(
            plan.foreign
                .map(|f| f.parent.as_str())
                .filter(|p| *p != plan.table),
        ) {
            match validation_keys(&self.base, current, t, false, |_| {
                remaining = remaining.checked_sub(1).ok_or(Error::Conflict)?;
                Ok(())
            }) {
                Err(Error::Conflict) => return Ok(false),
                result => result?,
            }
        }
        Ok(true)
    }
    pub(super) fn validation_table(&self) -> Option<&str> {
        use crate::ddl::Edit;
        if let Some(plan) = self.key_validation() {
            return Some(plan.table);
        }
        match self.changes.as_slice() {
            [
                Change::Ddl(Edit::Rules),
                Change::Ddl(Edit::Column(t, _, None, None)),
                Change::Audit(a),
                ..,
            ] if a["action"] == "add_check" => Some(t),
            [
                Change::Ddl(Edit::Column(t, _, None, None)),
                Change::Audit(a),
            ] if a["action"] == "alter_column" => Some(t),
            _ => None,
        }
    }

    pub(super) fn rewrites_rows(&self) -> bool {
        self.changes.iter().any(|change|matches!(change, Change::Ddl(crate::ddl::Edit::AddVersion(..))) || matches!(change,Change::Ddl(crate::ddl::Edit::Column(_,schema,from,to)) if from.is_some() || to.as_ref().is_some_and(|c|schema.defaults.contains_key(c))))
    }
    // Only a standalone key declaration or a one-statement migration
    // may move its validation snapshot. Explicit transactions remain pinned.
    pub(super) fn key_validation(&self) -> Option<KeyValidation<'_>> {
        use crate::ddl::Edit;
        if self.pinned() {
            return None;
        }
        let (index, tail) = match self.changes.as_slice() {
            [Change::Index(t, c), tail @ ..] => (Some((t, c)), tail),
            other => (None, other),
        };
        let (rules, tail) = match tail {
            [Change::Ddl(Edit::Rules), tail @ ..] => (true, tail),
            other => (false, other),
        };
        let [Change::Ddl(edit), Change::Audit(a), rest @ ..] = tail else {
            return None;
        };
        match rest {
            [] => {}
            [Change::Ddl(Edit::Migration(_)), Change::Audit(m)] if m["action"] == "migrate" => {}
            _ => return None,
        }
        let (table, columns, build, foreign) = match edit {
            Edit::DeclareUnique(t, c, b) if !rules && a["action"] == "add_unique" => {
                (t, c, b.owns_index, None)
            }
            Edit::Bind(t, keys) if a["action"] == "add_foreign" => {
                let [fk] = keys.as_slice() else { return None };
                if rules != fk.update_cascade {
                    return None;
                }
                (t, &fk.col, index.is_some(), Some(fk))
            }
            _ => return None,
        };
        if index != build.then_some((table, columns)) {
            return None;
        }
        Some(KeyValidation {
            table,
            columns,
            build,
            foreign,
        })
    }

    pub(super) fn catch_up_key(&mut self, current: Arc<State>, wide: bool) -> Result<()> {
        self.compatible(&current)?;
        let KeyValidation {
            table: t,
            columns: c,
            build,
            foreign,
        } = self.key_validation().ok_or(Error::Conflict)?;
        if let Some(fk) = foreign
            && fk
                .name
                .as_ref()
                .is_some_and(|n| current.named(t).is_some_and(|names| names.contains_key(n)))
        {
            return Err(Error::Conflict);
        }
        let live = current.get(t)?;
        let mut next = current.clone();
        let state = Arc::make_mut(&mut next);
        if build {
            if live.idx.contains_key(c) {
                return Err(Error::Conflict);
            }
            // Keep the private run and its directories. Patch both endpoints
            // of each modified membership before testing the final tuples.
            let mut work = self.s.get(t)?.clone();
            work.idx.retain(|cols, _| cols == c);
            let base = self.base.get(t)?;
            validation_keys(&self.base, &current, t, wide, |k| {
                self.check_cancel()?;
                work.update_indexes(
                    k,
                    base.rows.get(k)?.as_deref(),
                    live.rows.get(k)?.as_deref(),
                    None,
                    current.seq + 1,
                    &current.pool,
                )
            })?;
            let tab = Arc::make_mut(state.tables.get_mut(t).ok_or(Error::Conflict)?);
            tab.statistics = None;
            tab.idx.append(&mut work.idx);
            if let Some(rank) = work.secondary_ranks.remove(c) {
                tab.secondary_ranks.insert(c.into(), rank);
            }
            if let Some(rank) = work.composites.remove(c) {
                tab.composites.insert(c.into(), rank);
            }
        }
        let tab = state.get(t)?;
        validation_keys(&self.base, &current, t, wide, |k| {
            self.check_cancel()?;
            if let Some(row) = tab.rows.get(k)?
                && let Some(value) = tuple(c, |f| row.get(f))
            {
                if let Some(fk) = foreign {
                    if state
                        .get(&fk.parent)?
                        .lookup(&fk.target, &value)?
                        .next()
                        .transpose()?
                        .is_none()
                    {
                        return Err(Error::ForeignKey);
                    }
                    return Ok(());
                }
                for other in tab.lookup(c, &value)? {
                    if other? != k {
                        return Err(Error::DuplicateKey);
                    }
                }
            }
            Ok(())
        })?;
        // Unchanged children can become orphans when parents disappear or
        // change a referenced UNIQUE tuple. Check the old value against both
        // final indexes, allowing key reuse and child moves in the same gap.
        if let Some(fk) = foreign {
            let before = self.base.get(&fk.parent)?;
            let after = state.get(&fk.parent)?;
            validation_keys(&self.base, &current, &fk.parent, wide, |k| {
                self.check_cancel()?;
                if let Some(old) = before.rows.get(k)?
                    && let Some(value) = tuple(&fk.target, |col| old.get(col))
                    && after
                        .lookup(&fk.target, &value)?
                        .next()
                        .transpose()?
                        .is_none()
                    && tab.lookup(c, &value)?.next().transpose()?.is_some()
                {
                    return Err(Error::ForeignKey);
                }
                Ok(())
            })?;
        }
        for change in &mut self.changes {
            match change {
                Change::Index(..) => continue,
                Change::Audit(a) => a["seq"] = json!(current.seq + 1),
                Change::Ddl(crate::ddl::Edit::Migration(m)) => {
                    m["commit_seq"] = json!(current.seq + 1)
                }
                _ => {}
            }
            state.change(change)?;
        }
        if let Some(policy) = &state.policy {
            policy
                .validate(state)
                .map_err(|_| Error::DependencyExists)?;
        }
        state
            .validate_definitions()
            .map_err(|_| Error::DependencyExists)?;
        self.s = next;
        self.base = current;
        Ok(())
    }
    pub(super) fn prepare_schema(&mut self, db: &Database) -> Result<()> {
        if self.key_validation().is_some() {
            let current = db.snapshot();
            if current.seq != self.base.seq {
                self.catch_up_key(current, true)?;
            }
            return Ok(());
        }
        if self.pinned() || !matches!(self.changes.first(), Some(Change::Ddl(_))) {
            return Ok(());
        }
        self.check_cancel()?;
        let current = db.snapshot();
        if current.seq != self.base.seq {
            self.compatible(&current)?;
            self.catch_up_schema(current, true)?;
        }
        Ok(())
    }
    // Replay the catalog edit, but reuse the private row overlay. A checkpoint
    // switch invalidates the old physical base, so never resurrect it.
    fn catch_up_schema(&mut self, current: Arc<State>, wide: bool) -> Result<()> {
        use crate::ddl::Edit;
        if let [Change::Ddl(edit @ Edit::AddVersion(..)), Change::Audit(a)] =
            self.changes.as_mut_slice()
        {
            let Edit::AddVersion(t, _) = &*edit else {
                return Err(Error::Conflict);
            };
            if !Arc::ptr_eq(
                self.base.tables.get(t).ok_or(Error::Conflict)?,
                current.tables.get(t).ok_or(Error::Conflict)?,
            ) || !Arc::ptr_eq(&self.base.blob_epoch, &current.blob_epoch)
            {
                return Err(Error::Conflict);
            }
            let mut next = current.clone();
            let state = Arc::make_mut(&mut next);
            state.edit_with(
                edit,
                Some(self.s.get(t)?.rows.clone()),
                self.statement.as_ref(),
            )?;
            a["seq"] = json!(current.seq + 1);
            state.change(&Change::Audit(a.clone()))?;
            state
                .validate_definitions()
                .map_err(|_| Error::DependencyExists)?;
            if let Some(policy) = &state.policy {
                policy
                    .validate(state)
                    .map_err(|_| Error::DependencyExists)?;
            }
            self.base = current;
            self.s = next;
            return Ok(());
        }
        let (t, schema, from, added, audit) = match self.changes.as_mut_slice() {
            [
                Change::Ddl(Edit::Rules),
                Change::Ddl(Edit::Column(t, s, None, None)),
                Change::Audit(a),
                Change::Ddl(Edit::Migration(m)),
                Change::Audit(ma),
            ] if a["action"] == "add_check" && ma["action"] == "migrate" => {
                m["commit_seq"] = json!(current.seq + 1);
                ma["seq"] = json!(current.seq + 1);
                (t, s, None, None, a)
            }
            [
                Change::Ddl(Edit::Rules),
                Change::Ddl(Edit::Column(t, s, None, None)),
                Change::Audit(a),
            ] if a["action"] == "add_check" => (t, s, None, None, a),
            [
                Change::Ddl(Edit::Column(t, s, None, None)),
                Change::Audit(a),
            ] if a["action"] == "alter_column" => (t, s, None, None, a),
            [
                Change::Ddl(Edit::Column(t, s, None, Some(c))),
                Change::Audit(a),
            ] if a["action"] == "add_column"
                && (!s.required.contains(c) || s.defaults.contains_key(c)) =>
            {
                (t, s, None, Some(&*c), a)
            }
            [
                Change::Ddl(Edit::Column(t, s, Some(c), to)),
                Change::Audit(a),
            ] if matches!(a["action"].as_str(), Some("rename_column" | "drop_column"))
                && !current.hooks.values().any(|h| h["table"] == *t) =>
            {
                (t, s, Some(&*c), to.as_ref(), a)
            }
            _ => return Err(Error::Conflict),
        };
        let tab = current.get(t)?;
        // Unnamed indexes can change without a catalog epoch bump.
        if !self.base.get(t)?.idx.keys().eq(tab.idx.keys()) {
            return Err(Error::Conflict);
        }
        let mut prepared = None;
        if from.is_some() || added.is_some_and(|c| schema.defaults.contains_key(c)) {
            if !Arc::ptr_eq(&current.blob_epoch, &self.base.blob_epoch) {
                return Err(Error::Conflict);
            }
            let mut rows = self.s.get(t)?.rows.clone();
            for key in changed_keys(&current, t, self.base.seq, wide)? {
                if let Some(s) = &self.statement {
                    s.check()?;
                }
                let old = rows.contains_key(&key)?;
                let new = tab
                    .rows
                    .get(&key)?
                    .map(|r| schema.rewrite_row(&r, from, added));
                rows.put(&key, old, new, current.seq + 1, &current.pool)?;
            }
            prepared = Some(rows);
        } else if added.is_none() {
            let old = &tab.schema;
            let column = schema.fields.keys().find(|c| {
                old.fields.get(*c) != schema.fields.get(*c)
                    || old.sizes.get(*c) != schema.sizes.get(*c)
                    || (!old.required.contains(*c) && schema.required.contains(*c))
            });
            if column.is_some() || audit["action"] == "add_check" {
                validation_keys(&self.base, &current, t, wide, |k| {
                    if let Some(s) = &self.statement {
                        s.check()?
                    }
                    if let Some(row) = tab.rows.get(k)? {
                        schema.validate_edit_row(&self.dir, &row, column.map(String::as_str))?;
                    }
                    Ok(())
                })?;
            }
        }
        audit["seq"] = json!(current.seq + 1);
        let mut next = current.clone();
        let state = Arc::make_mut(&mut next);
        for change in &self.changes {
            if let Change::Ddl(edit @ Edit::Column(..)) = change {
                state.edit_with(edit, prepared.take(), self.statement.as_ref())?;
            } else {
                state.change(change)?;
            }
        }
        if let Some(policy) = &state.policy {
            policy
                .validate(state)
                .map_err(|_| Error::DependencyExists)?;
        }
        state
            .validate_definitions()
            .map_err(|_| Error::DependencyExists)?;
        self.base = current;
        self.s = next;
        Ok(())
    }

    // Only standalone, autocommit builds can advance to a new snapshot.
    // Membership changes use the two endpoints, even for repeated updates.
    fn catch_up_index(&mut self, current: Arc<State>) -> Result<()> {
        let [Change::Index(t, c), Change::Audit(a), tail @ ..] = self.changes.as_mut_slice() else {
            return Err(Error::Conflict);
        };
        match tail {
            [] => (),
            [Change::Ddl(crate::ddl::Edit::Name(table, n, col))]
                if table == t
                    && col == c
                    && current.named(t).is_none_or(|names| !names.contains_key(n)) => {}
            _ => return Err(Error::Conflict),
        }
        let tab = current.get(t)?;
        if a["action"] != "index" || tab.idx.contains_key(c) {
            return Err(Error::Conflict);
        }
        let keys = changed_keys(&current, t, self.base.seq, false)?;
        let mut idx = self.s.get(t)?.idx.get(c).ok_or(Error::Conflict)?.clone();
        let base = self.base.get(t)?;
        for k in keys {
            if let Some(s) = &self.statement {
                s.check()?;
            }
            let old = base.rows.get(&k)?.and_then(|r| index_key(&r, c));
            let new = tab.rows.get(&k)?.and_then(|r| index_key(&r, c));
            if old != new {
                if let Some(v) = old {
                    idx.member(&v, &k, false, current.seq + 1, &current.pool)?;
                }
                if let Some(v) = new {
                    idx.member(&v, &k, true, current.seq + 1, &current.pool)?;
                }
            }
        }
        a["seq"] = json!(current.seq + 1);
        // The original immutable run predates this WAL position. Recovery
        // must rebuild from the authoritative rows, including the suffix.
        a["build"]["run"] = V::Null;
        a["build"]["entries"] = json!(idx.len());
        let mut next = current.clone();
        let state = Arc::make_mut(&mut next);
        state.create_index(t, c, Some(idx))?;
        for change in &self.changes[1..] {
            state.change(change)?;
        }
        self.base = current;
        self.s = next;
        Ok(())
    }

    fn compatible(&self, current: &State) -> Result<()> {
        if self.conflict_read
            || self.base.schema_epoch() != current.schema_epoch()
            || self.base.revision() != current.revision()
            || !Arc::ptr_eq(&self.base.users, &current.users)
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }
    pub(super) fn rebase(&mut self, current: Arc<State>) -> Result<()> {
        self.compatible(&current)?;
        if let [change @ (Change::Job(..) | Change::JobMode(..) | Change::VersionBatch(..))] =
            self.changes.as_slice()
        {
            self.base = current.clone();
            self.s = current;
            Arc::make_mut(&mut self.s).change(change)?;
            return Ok(());
        }
        if self.key_validation().is_some() {
            return self.catch_up_key(current, false);
        }
        if !self.pinned() && matches!(self.changes.first(), Some(Change::Index(..))) {
            return self.catch_up_index(current);
        }
        if !self.pinned() && matches!(self.changes.first(), Some(Change::Ddl(_))) {
            return self.catch_up_schema(current, false);
        }
        let mut next = current.clone();
        let mut inserted = BTreeSet::new();
        // Recompute the byte charge too. A delete audit can gain digits
        // when the commit moves across a sequence-number boundary.
        if let Some(pin) = &self.pin {
            pin.restore(0);
        }
        // Only a touched table and its FK neighbours can invalidate its
        // generated values or referential checks. Include new inbound edges.
        let same = |name: &str| {
            self.base
                .tables
                .get(name)
                .zip(current.tables.get(name))
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        };
        let mut verified = BTreeSet::new();
        for change in &mut self.changes {
            if let Some(s) = &self.statement {
                s.check()?;
            }
            if let Change::Audit(entry) = change {
                entry["seq"] = json!(current.seq + 1);
            }
            match &*change {
                Change::Write(table, k, patch) => {
                    let before = unchanged(&self.base, &current, table, k)?;
                    let tab = next.get(table)?;
                    // Reconstruct the candidate against the evolving commit
                    // snapshot, including earlier changes in this transaction.
                    if before.is_some()
                        && let Some(values) = patch
                        && values.keys().all(|c| {
                            !includes(&tab.schema.pk, c)
                                && !tab.schema.foreign.iter().any(|fk| includes(&fk.col, c))
                                && !tab.schema.rules.generate.contains_key(c)
                        })
                    {
                        let touched = |cols: &str| cols.split(',').any(|c| values.contains_key(c));
                        let unique = tab.schema.unique.iter().any(|c| touched(c))
                            || tab
                                .schema
                                .partial
                                .iter()
                                .any(|u| touched(&u.columns) || touched(&u.field));
                        if unique {
                            let old = tab.rows.get(k)?.ok_or(Error::Conflict)?;
                            if tab.duplicate(
                                k,
                                |c| values.get(c).or_else(|| old.get(c)),
                                touched,
                            )? {
                                return Err(Error::Conflict);
                            }
                            // The old key may have acquired a referencing child
                            // since staging. Never silently extend a cascade.
                            if current.tables.iter().any(|(name, child)| {
                                !same(name)
                                    && child
                                        .schema
                                        .foreign
                                        .iter()
                                        .any(|f| f.parent == *table && touched(&f.target))
                            }) {
                                return Err(Error::Conflict);
                            }
                        }
                        if let Some(pin) = &self.pin {
                            pin.charge(change)?;
                        }
                        Arc::make_mut(&mut next).change(change)?;
                        continue;
                    }
                    if !tab.schema.rules.empty() {
                        if verified.insert(table.as_str())
                            && (!same(table)
                                || tab.schema.foreign.iter().any(|f| !same(&f.parent))
                                || current.tables.iter().any(|(name, child)| {
                                    !same(name)
                                        && child.schema.foreign.iter().any(|f| f.parent == *table)
                                }))
                        {
                            return Err(Error::Conflict);
                        }
                        if let Some(pin) = &self.pin {
                            pin.charge(change)?;
                        }
                        Arc::make_mut(&mut next).change(change)?;
                        continue;
                    }
                    if current.extended()
                        && (!tab.schema.partial.is_empty()
                            || tab.schema.unique.iter().any(|c| c.contains(','))
                            || tab.schema.foreign.iter().any(|f| {
                                f.col.contains(',')
                                    || next.get(&f.parent).is_ok_and(|p| p.schema.pk != f.target)
                            })
                            || (!tab.schema.unique.is_empty()
                                && next.tables.values().any(|child| {
                                    child
                                        .schema
                                        .foreign
                                        .iter()
                                        .any(|f| f.parent == *table && f.target != tab.schema.pk)
                                })))
                    {
                        return Err(Error::Conflict);
                    }
                    if let Some(values) = patch {
                        if before.is_none() {
                            inserted.insert((table.as_str(), k.as_str()));
                        }
                        // Look at the evolving private state: an earlier change
                        // can free a unique key or create the required parent.
                        for col in &tab.schema.unique {
                            if let Some(value) = values.get(col).filter(|v| !v.is_null()) {
                                for other in tab.lookup(col, value)? {
                                    if other? != *k {
                                        return Err(Error::Conflict);
                                    }
                                }
                            }
                        }
                        for fk in &tab.schema.foreign {
                            if let Some(value) = values.get(&fk.col).filter(|v| !v.is_null()) {
                                let target = key(value)?;
                                if fk.parent == *table && target == *k {
                                    continue;
                                }
                                unchanged(&self.base, &current, &fk.parent, &target)?;
                                if !next.get(&fk.parent)?.rows.contains_key(&target)? {
                                    return Err(Error::Conflict);
                                }
                            }
                        }
                    } else {
                        check_inbound(&current, self.base.seq, table, k)?;
                    }
                }
                Change::Audit(entry) if entry["action"] == "delete" => {}
                _ => return Err(Error::Conflict),
            }
            if let Some(pin) = &self.pin {
                pin.charge(change)?;
            }
            Arc::make_mut(&mut next).change(change)?;
        }
        check_absences(&current, self.base.seq, &inserted)?;
        self.base = current;
        self.s = next;
        Ok(())
    }
}

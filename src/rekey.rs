//! Plan changes against the old indexes. Check the completed private root
//! before publication, including references between rows in the same move.
use crate::{Error, Result, ddl::Edit, engine::Txn, fail, model::*};
use serde_json::{Value as V, json};
use std::collections::{BTreeMap, VecDeque};

impl Txn {
    pub(crate) fn rekey(&mut self, table: String, key0: String, patch: Row) -> Result<V> {
        if self.agent {
            return Err(Error::Denied);
        }
        let root = (table, key0);
        let mut queue = VecDeque::from([root.clone()]);
        let mut changes = BTreeMap::from([(root.clone(), patch)]);
        let mut budget = crate::commit::JsonBudget(16 << 20);
        let mut edges = 0usize;
        while let Some((t, k)) = queue.pop_front() {
            self.check_cancel()?;
            let access = self.access(&t, READ | UPDATE)?;
            access.full()?;
            if self.s.tenant_column(&t).is_some() {
                return Err(Error::Denied);
            }
            let tab = self.s.get(&t)?;
            let old = tab.rows.get(&k)?.ok_or(Error::Conflict)?;
            let delta = changes[&(t.clone(), k.clone())].clone();
            let get = |c: &str| delta.get(c).or_else(|| old.get(c));
            for (name, child) in &self.s.tables {
                for fk in child.schema.foreign.iter().filter(|f| f.parent == t) {
                    let Some(before) = tuple(&fk.target, |c| old.get(c)) else {
                        continue;
                    };
                    if tuple(&fk.target, get).as_ref() == Some(&before) {
                        continue;
                    }
                    for item in child.lookup(&fk.col, &before)? {
                        self.check_cancel()?;
                        edges += 1;
                        if edges > 50000 {
                            fail!("cascade update budget exceeded")
                        }
                        self.access(name, READ | UPDATE)?.full()?;
                        if !fk.update_cascade {
                            return Err(Error::ForeignKey);
                        }
                        let id = (name.clone(), item?);
                        let next = changes.entry(id.clone()).or_default();
                        let mut dirty = false;
                        for (c, target) in fk.col.split(',').zip(fk.target.split(',')) {
                            let value = get(target).ok_or(Error::ForeignKey)?;
                            if let Some(existing) = next.get(c) {
                                if existing != value {
                                    return Err(Error::ForeignKey);
                                }
                            } else {
                                serde_json::to_writer(&mut budget, value)
                                    .map_err(|_| invalid("cascade update byte budget"))?;
                                next.insert(c.into(), value.clone());
                                dirty = true;
                            }
                        }
                        if dirty {
                            queue.push_back(id)
                        }
                    }
                }
            }
        }
        // The marker forces a retry on any intervening commit (including phantoms).
        self.put(Change::Ddl(Edit::KeyMove))?;
        let mut verify = Vec::new();
        let mut id = V::Null;
        for ((t, k), mut patch) in changes {
            self.check_cancel()?;
            let tab = self.s.get(&t)?;
            let old = tab.rows.get(&k)?.ok_or(Error::Conflict)?;
            for (c, v) in &mut patch {
                if v.is_null() {
                    if tab.schema.required.contains(c) {
                        return Err(Error::NotNull);
                    }
                } else {
                    // Values have already been externalized by the root write.
                    if v.get("$pulse").is_some() {
                        let mut raw = expand(&self.dir, v)?;
                        tab.schema.validate_cell(c, &mut raw)?;
                    } else {
                        tab.schema.validate_cell(c, v)?;
                    }
                }
            }
            let get = |c: &str| patch.get(c).or_else(|| old.get(c));
            tab.schema.rules.check(&self.dir, get)?;
            let value = tuple(&tab.schema.pk, get).ok_or(Error::NotNull)?;
            let dest = key(&value)?;
            if t == root.0 && k == root.1 {
                id = value
            }
            if dest != k {
                if tab.rows.contains_key(&dest)? {
                    return Err(Error::DuplicateKey);
                }
                for (c, v) in old.iter() {
                    patch.entry(c.into()).or_insert_with(|| v.clone());
                }
                serde_json::to_writer(&mut budget, &patch)
                    .map_err(|_| invalid("cascade update byte budget"))?;
                self.impact_move(&t, &k, &dest);
                self.put(Change::Write(t.clone(), k, None))?;
            }
            self.put(Change::Write(t.clone(), dest.clone(), Some(patch)))?;
            verify.push((t, dest));
        }
        for (t, k) in &verify {
            self.check_cancel()?;
            let tab = self.s.get(t)?;
            let r = tab.rows.get(k)?.ok_or(Error::Conflict)?;
            if tab.duplicate(k, |c| r.get(c), |_| true)? {
                return Err(Error::DuplicateKey);
            }
            for f in &tab.schema.foreign {
                if self.s.tenant_column(&f.parent).is_some() {
                    return Err(Error::Denied);
                }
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
        Ok(json!({"id":id,"updated":verify.len()}))
    }
}

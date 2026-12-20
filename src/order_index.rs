//! PC14 key order is lexical JSON, not SQL order. Sort a bounded directory
//! of distinct values, then seek their posting lists in the requested order.
//! A negative cache entry avoids rescanning a high-cardinality index per pull.
use super::*;

const KEYS: usize = 2048;
#[derive(Clone)]
pub(crate) struct Directory {
    table: String,
    column: String,
    desc: bool,
    values: Option<Arc<Vec<V>>>,
}
pub(super) struct OrderedIndex {
    pub column: String,
    values: Arc<Vec<V>>,
    pub covering: bool,
    pub compact: bool,
}
impl Txn {
    // Lexical JSON key order differs from signed numeric order. Partition a
    // bounded vector of integers and fetch records only for the requested page.
    pub(super) fn integer_page<'a>(
        &self,
        tab: &'a Table,
        offset: usize,
        limit: usize,
        desc: bool,
    ) -> Result<Records<'a>> {
        if offset >= tab.rows.len() || limit == 0 {
            return Ok(Box::new(std::iter::empty()));
        }
        if let Some(rank) = &tab.rank {
            let page = rank.page(&tab.rows, offset, limit, desc, || self.check_cancel())?;
            return Ok(Box::new(page.into_iter().map(move |id| {
                tab.rows
                    .get(&id.to_string())?
                    .ok_or_else(|| invalid("missing primary row"))
            })));
        }
        if tab.rows.len() > 65536 {
            // Within one sign and digit width lexical order is numeric
            // (reversed for negatives). Count ranks without retaining keys.
            use crate::rank::bucket;
            let mut ranks = [0usize; 38];
            for key in tab.rows.primary_keys() {
                self.check_cancel()?;
                ranks[bucket(&key?)?] += 1;
            }
            let mut base = 0;
            for (i, cursor) in ranks.iter_mut().enumerate() {
                let count = *cursor;
                *cursor = if i < 19 { base + count } else { base };
                base += count;
            }
            if base != tab.rows.len() {
                fail!("primary key count mismatch")
            }
            let count = limit.min(base - offset);
            let mut page = vec![0i64; count];
            let mut remaining = count;
            for entry in tab.rows.primary_keys() {
                self.check_cancel()?;
                let key = entry?;
                let i = bucket(&key)?;
                let rank = if i < 19 {
                    ranks[i] -= 1;
                    ranks[i]
                } else {
                    ranks[i] += 1;
                    ranks[i] - 1
                };
                let rank = if desc { base - 1 - rank } else { rank };
                if (offset..offset + count).contains(&rank) {
                    page[rank - offset] = key.parse().map_err(|_| invalid("integer key"))?;
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            if remaining != 0 {
                fail!("incomplete integer page")
            }
            return Ok(Box::new(page.into_iter().map(move |id| {
                tab.rows
                    .get(&id.to_string())?
                    .ok_or_else(|| invalid("missing primary row"))
            })));
        }
        let mut keys = Vec::with_capacity(tab.rows.len());
        for entry in tab.rows.primary_keys() {
            self.check_cancel()?;
            keys.push(entry?.parse::<i64>().map_err(|_| invalid("integer key"))?);
        }
        let compare = |a: &i64, b: &i64| if desc { b.cmp(a) } else { a.cmp(b) };
        let start = offset.min(keys.len());
        let end = start.saturating_add(limit).min(keys.len());
        if end > start {
            if end < keys.len() {
                keys.select_nth_unstable_by(end, compare);
            }
            if start != 0 {
                keys[..end].select_nth_unstable_by(start, compare);
            }
            keys[start..end].sort_unstable_by(compare);
        }
        self.check_cancel()?;
        Ok(Box::new(
            keys.into_iter()
                .skip(start)
                .take(end - start)
                .map(move |id| {
                    tab.rows
                        .get(&id.to_string())?
                        .ok_or_else(|| invalid("missing primary row"))
                }),
        ))
    }

    pub(super) fn ordered_index(
        &self,
        table: &str,
        column: String,
        desc: bool,
        needed: Option<&[String]>,
    ) -> Result<Option<OrderedIndex>> {
        let tab = self.s.get(table)?;
        let primary = column == tab.schema.pk;
        let ty = tab.schema.fields.get(&column);
        if domain(ty).is_none() || tab.schema.collection {
            return Ok(None);
        }
        let index = if primary {
            &tab.rows
        } else if let Some(idx) = tab.idx.get(&column) {
            idx
        } else {
            return Ok(None);
        };
        if index.len() != tab.rows.len() {
            return Ok(None);
        }
        let cached = if let Some(pin) = &self.pin {
            pin.order
                .lock()
                .map_err(|_| crate::Error::Unknown)?
                .as_ref()
                .filter(|d| d.table == table && d.column == column && d.desc == desc)
                .cloned()
        } else {
            None
        };
        let values = if let Some(d) = cached {
            d.values
        } else {
            let entries: Box<dyn Iterator<Item = Result<String>> + '_> = if primary {
                Box::new(index.primary_keys())
            } else {
                Box::new(index.index_values())
            };
            let mut keys = vec![];
            let mut previous = String::new();
            let mut bytes = 0;
            let mut usable = true;
            for k in entries {
                self.check_cancel()?;
                let k = k?;
                if k == previous {
                    continue;
                }
                bytes += k.len();
                if keys.len() == KEYS || bytes > 256 * 1024 {
                    usable = false;
                    break;
                }
                let value: V = serde_json::from_str(&k)?;
                if !value.is_null() && !exact(ty, &value) {
                    usable = false;
                    break;
                }
                keys.push(value);
                previous = k;
            }
            let values = usable.then(|| {
                keys.sort_by(|a, b| if desc { cmp(b, a) } else { cmp(a, b) });
                Arc::new(keys)
            });
            if let Some(pin) = &self.pin {
                *pin.order.lock().map_err(|_| crate::Error::Unknown)? = Some(Directory {
                    table: table.into(),
                    column: column.clone(),
                    desc,
                    values: values.clone(),
                });
            }
            values
        };
        let compact = values.is_none();
        let covering = (!primary || compact)
            && needed
                .is_some_and(|fields| fields.iter().all(|f| f == &column || f == &tab.schema.pk));
        Ok(Some(OrderedIndex {
            column,
            values: values.unwrap_or_default(),
            covering,
            compact,
        }))
    }
}
impl OrderedIndex {
    // Primary and secondary entries both carry a serialized primary key.
    // Reconstruct just enough of each record to rank it and identify it.
    fn entries<'a>(self, tab: &'a Table) -> Result<Records<'a>> {
        let col = self.column;
        if col == tab.schema.pk {
            return Ok(Box::new(tab.rows.primary_keys().map(move |pk| {
                covered_record(tab, &Record::from(Row::new()), &pk?)
            })));
        }
        let index = tab
            .idx
            .get(&col)
            .ok_or_else(|| invalid("missing sort index"))?;
        Ok(Box::new(index.primary_keys().map(move |entry| {
            let entry = entry?;
            let (value, pk) = entry
                .split_once('\0')
                .ok_or_else(|| invalid("missing index separator"))?;
            let template = Record::from(Row::from([(col.clone(), serde_json::from_str(value)?)]));
            covered_record(tab, &template, pk)
        })))
    }
    pub fn open<'a>(self, tab: &'a Table, after: Option<String>) -> Result<Records<'a>> {
        if self.compact {
            return self.entries(tab);
        }
        let col = self.column;
        let primary = col == tab.schema.pk;
        let start = if let Some(pk) = &after {
            let row = tab
                .rows
                .get(pk)?
                .ok_or_else(|| invalid("missing sort cursor"))?;
            let value = row.get(&col).ok_or_else(|| invalid("missing sort field"))?;
            self.values
                .iter()
                .position(|v| v == value)
                .ok_or_else(|| invalid("sort key"))?
                + usize::from(primary)
        } else {
            0
        };
        let values = self.values;
        let positions = start..values.len();
        if primary {
            return Ok(Box::new(positions.map(move |i| {
                tab.rows
                    .get(&key(&values[i])?)?
                    .ok_or_else(|| invalid("missing primary row"))
            })));
        }
        let index = tab.idx.get(&col).ok_or_else(|| invalid("index"))?;
        Ok(Box::new(positions.flat_map(move |i| {
            let resume = if i == start { after.as_deref() } else { None };
            let keys = index.members_after(values[i].to_string(), resume);
            let template = self
                .covering
                .then(|| Record::from(Row::from([(col.clone(), values[i].clone())])));
            keys.map(move |k| {
                let pk = k?;
                if let Some(row) = &template {
                    return covered_record(tab, row, &pk);
                }
                tab.rows
                    .get(&pk)?
                    .ok_or_else(|| invalid("missing index row"))
            })
        })))
    }
}

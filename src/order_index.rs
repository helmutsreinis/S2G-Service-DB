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
}
impl Txn {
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
        if index.len() != tab.rows.len() || primary && index.len() > KEYS {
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
        let covering = !primary
            && needed
                .is_some_and(|fields| fields.iter().all(|f| f == &column || f == &tab.schema.pk));
        Ok(values.map(|values| OrderedIndex {
            column,
            values,
            covering,
        }))
    }
}
impl OrderedIndex {
    pub fn open<'a>(self, tab: &'a Table, after: Option<String>) -> Result<Records<'a>> {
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

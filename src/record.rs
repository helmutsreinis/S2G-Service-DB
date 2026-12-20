//! Small, sorted, exactly sized resident rows. A patch shares every unchanged
//! cell with readers that still hold the previous row version. The wire and
//! segment representation remains an object in sorted field order.
use crate::model::Row;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::sync::Arc;

#[derive(PartialEq)]
struct Cell {
    key: Box<str>,
    value: Value,
}
type Field = Arc<Cell>;

#[derive(PartialEq, Deserialize)]
#[serde(from = "Row")]
pub(crate) struct Record(Box<[Field]>);

impl From<Row> for Record {
    fn from(row: Row) -> Self {
        Self(
            row.into_iter()
                .map(|(key, value)| {
                    Arc::new(Cell {
                        key: key.into_boxed_str(),
                        value,
                    })
                })
                .collect(),
        )
    }
}
impl Serialize for Record {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self.iter())
    }
}
impl Record {
    pub fn patch(old: Option<&Self>, delta: &Row) -> Self {
        let Some(old) = old else {
            return delta.clone().into();
        };
        // Both inputs are sorted. Merge in linear time, with replacement
        // taking precedence over the existing entry on equal names.
        // Most patches replace existing columns. Reserve the exact old width
        // to avoid shrinking the allocation again when boxing the result.
        let mut fields = Vec::with_capacity(old.0.len());
        let mut prior = old.0.iter().peekable();
        for (key, value) in delta {
            while prior.peek().is_some_and(|c| c.key.as_ref() < key.as_str()) {
                if let Some(cell) = prior.next() {
                    fields.push(cell.clone());
                }
            }
            if prior.peek().is_some_and(|c| c.key.as_ref() == key.as_str()) {
                prior.next();
            }
            fields.push(Arc::new(Cell {
                key: key.as_str().into(),
                value: value.clone(),
            }));
        }
        fields.extend(prior.cloned());
        Self(fields.into_boxed_slice())
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0
            .binary_search_by(|c| c.key.as_ref().cmp(key))
            .ok()
            .map(|i| &self.0[i].value)
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> {
        self.0.iter().map(|cell| (cell.key.as_ref(), &cell.value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_objects_roundtrip_and_patches_share_cells() {
        let object = json!({"status":"old","id":4,"payload":"a".repeat(8192)});
        let row: Record = serde_json::from_value(object.clone()).unwrap();
        let delta =
            serde_json::from_value(json!({"a":1,"status":"new","id":5,"other":true,"z":null}))
                .unwrap();
        let changed = Record::patch(Some(&row), &delta);
        let mut expected: Row = serde_json::from_value(object.clone()).unwrap();
        expected.extend(delta);
        assert_eq!(
            serde_json::to_vec(&row).unwrap(),
            serde_json::to_vec(&object).unwrap()
        );
        assert_eq!(
            serde_json::to_vec(&changed).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        assert!(std::ptr::eq(
            row.get("payload").unwrap(),
            changed.get("payload").unwrap()
        ));
    }
}

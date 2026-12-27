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

#[derive(Deserialize)]
#[serde(from = "Row")]
pub(crate) struct Record(Box<[Field]>, Option<Arc<crate::budget::Lease>>);
impl PartialEq for Record {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

// Exclude the Value slot already counted by the enclosing container.
pub(crate) fn owned(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.capacity() * size_of::<Value>() + a.iter().map(owned).sum::<usize>(),
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| size_of::<(String, Value)>() + 32 + k.capacity() + owned(v))
            .sum(),
        Value::String(s) => s.capacity(),
        Value::Number(n) => n.as_str().len(),
        _ => 0,
    }
}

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
            None,
        )
    }
}
impl Serialize for Record {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self.iter())
    }
}
impl Record {
    pub fn decoded(
        mut self,
        budget: Option<&Arc<crate::budget::Budget>>,
    ) -> crate::Result<Arc<Self>> {
        if let Some(b) = budget.filter(|b| b.ceiling() != u64::MAX) {
            let bytes = size_of::<Self>()
                + 16
                + self
                    .iter()
                    .map(|(k, v)| size_of::<Field>() + size_of::<Cell>() + 16 + k.len() + owned(v))
                    .sum::<usize>();
            self.1 = Some(Arc::new(b.decoded(bytes)?));
        }
        Ok(Arc::new(self))
    }
    // Compact JSON has one colon and two quotes per key, plus commas
    // and braces. Defer escaping and nested values to serde_json.
    pub fn simple_size(&self) -> Option<usize> {
        let plain =
            |s: &str| (!s.bytes().any(|b| b < 32 || b == b'"' || b == b'\\')).then_some(s.len());
        let mut bytes = 2 + self.0.len().saturating_sub(1);
        for (k, v) in self.iter() {
            bytes += plain(k)?
                + 3
                + match v {
                    Value::Number(n) => n.as_str().len(),
                    Value::Null | Value::Bool(true) => 4,
                    Value::Bool(false) => 5,
                    Value::String(s) => plain(s)? + 2,
                    _ => return None,
                };
        }
        Some(bytes)
    }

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
        Self(fields.into_boxed_slice(), old.1.clone())
    }
    // A projection may see sparse records or different schema versions.
    // Always verify the cached slot before using it.
    pub fn get_with_hint(&self, key: &str, slot: &mut usize) -> Option<&Value> {
        if let Some(cell) = self.0.get(*slot)
            && cell.key.as_ref() == key
        {
            return Some(&cell.value);
        }
        *slot = self.0.binary_search_by(|c| c.key.as_ref().cmp(key)).ok()?;
        Some(&self.0[*slot].value)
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
    fn field_hint_never_aliases_a_different_column() {
        let mut slot = usize::MAX;
        for obj in [
            json!({"a":1,"b":2}),
            json!({"a":1,"c":3}),
            json!({"b":4}),
            json!({"a":1,"b":null,"c":5}),
            json!({}),
        ] {
            let r: Record = serde_json::from_value(obj).unwrap();
            assert_eq!(r.get_with_hint("b", &mut slot), r.get("b"));
        }
    }

    #[test]
    fn exact_simple_size_or_fallback() {
        for obj in [
            json!({}),
            json!({"n":-12,"a":null,"b":true,"c":false,"文字":"Ā😀"}),
            json!({"v":u64::MAX,"x":1.25}),
        ] {
            let r: Record = serde_json::from_value(obj).unwrap();
            assert_eq!(r.simple_size(), Some(serde_json::to_vec(&r).unwrap().len()));
        }
        for obj in [
            json!({"n":[]}),
            json!({"k":"a\nb"}),
            json!({"a\"":1}),
            json!({"a":"\\"}),
        ] {
            let r: Record = serde_json::from_value(obj).unwrap();
            assert!(r.simple_size().is_none());
        }
    }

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

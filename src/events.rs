use crate::{Result, engine::Txn, fail, model::*};
use serde_json::{Value as V, json};

pub fn validate_hook(h: &V, tab: &Table) -> Result<()> {
    if h.as_object().is_none_or(|o| {
        o.keys().any(|k| {
            !matches!(
                k.as_str(),
                "op" | "name"
                    | "table"
                    | "destination"
                    | "contains"
                    | "below"
                    | "fields"
                    | "enabled"
                    | "owner"
            )
        })
    }) {
        fail!("unsupported legacy webhook field")
    }
    if text(h, "destination")? != "fixture" {
        fail!("unapproved destination")
    }
    if (!h["contains"].is_null() && !h["contains"].is_string())
        || (!h["fields"].is_null() && !h["fields"].is_array())
    {
        fail!("invalid hook fields")
    }
    if let Some(c) = h["contains"].as_str()
        && (c.is_empty() || !tab.schema.fields.contains_key("name"))
    {
        fail!("invalid name filter")
    }
    if !h["below"].is_null()
        && (dec(&h["below"]).is_none() || !tab.schema.fields.contains_key("purchaseprice"))
    {
        fail!("invalid price filter")
    }
    if let Some(fields) = h["fields"].as_array() {
        for c in fields {
            if !tab
                .schema
                .fields
                .contains_key(c.as_str().unwrap_or_default())
            {
                fail!("invalid projection")
            }
        }
    }
    Ok(())
}
pub fn matches(h: &V, row: &Row) -> bool {
    if let Some(c) = h["contains"].as_str()
        && !row
            .get("name")
            .and_then(V::as_str)
            .is_some_and(|s| s.to_lowercase().contains(&c.to_lowercase()))
    {
        return false;
    }
    if let Some(max) = dec(&h["below"])
        && !row
            .get("purchaseprice")
            .and_then(dec)
            .is_some_and(|p| p < max)
    {
        return false;
    }
    true
}
impl Txn {
    pub fn events(&mut self, policy: &crate::WebhookRegistry) -> Result<()> {
        let mut touched: Vec<_> = self
            .changes
            .iter()
            .filter_map(|c| match c {
                Change::Write(t, k, _) => Some((t.clone(), k.clone())),
                _ => None,
            })
            .collect();
        touched.sort_unstable();
        touched.dedup();
        let mut counts = std::collections::BTreeMap::new();
        for (i, (t, k)) in touched.into_iter().enumerate() {
            self.check_cancel()?;
            let old = self
                .base
                .tables
                .get(&t)
                .map(|a| a.rows.get(&k))
                .transpose()?
                .flatten();
            let tab = self.s.get(&t)?;
            let new = tab.rows.get(&k)?;
            if old == new {
                continue;
            }
            let op = match (&old, &new) {
                (None, _) => "INSERT",
                (_, None) => "DELETE",
                _ => "UPDATE",
            };
            let id = format!("{}-{i}", self.s.seq + 1);
            let tenant = if let Some(col) = self.s.tenant_column(&t) {
                if let (Some(a), Some(b)) = (&old, &new)
                    && a.get(col) != b.get(col)
                {
                    return Err(crate::Error::Denied);
                }
                Some(std::sync::Arc::from(crate::security::tenant_value(
                    new.as_ref().or(old.as_ref()).and_then(|row| row.get(col)),
                )?))
            } else {
                None
            };
            let event = std::sync::Arc::new(RowEvent {
                tenant,
                id: id.clone(),
                seq: self.s.seq + 1,
                operation: op.into(),
                table: t.clone(),
                key: serde_json::from_str(&k)?,
            });
            if self.s.policy.is_some() {
                *counts
                    .entry((t.clone(), event.tenant.clone(), op))
                    .or_insert(0_u64) += 1;
            }
            if self.s.hooks.is_empty() {
                self.put(Change::Event(event))?;
                continue;
            }
            self.put(Change::Event(event.clone()))?;
            let hooks = self.s.hooks.clone();
            let mut filtered = Row::new();
            for (n, h) in &hooks {
                self.check_cancel()?;
                if h["enabled"] != true || h["table"] != t {
                    continue;
                }
                if h["destination"] == "managed" {
                    self.managed_event(n, h, &event, policy, old.as_deref(), new.as_deref())?;
                    continue;
                }
                if event.tenant.is_some() || op != "INSERT" {
                    continue;
                }
                let Some(row) = &new else { continue };
                for (col, predicate) in [("name", "contains"), ("purchaseprice", "below")] {
                    if !h[predicate].is_null()
                        && !filtered.contains_key(col)
                        && let Some(v) = row.get(col)
                    {
                        filtered.insert(col.into(), expand(&self.dir, v)?);
                    }
                }
                if !matches(h, &filtered) {
                    continue;
                }
                let delivery = format!("{n}-{id}");
                let mut body = serde_json::to_value(&event)?;
                body["deliveryId"] = json!(delivery);
                body["webhookId"] = json!(n);
                body["current"] = self.project(row, &h["fields"])?;
                self.put(Change::Delivery(
                    delivery,
                    json!({"body":body,"hook":n,"status":"pending","attempts":0,"due":0}),
                ))?;
            }
        }
        for ((table, tenant, op), count) in counts {
            self.put(Change::Audit(json!({"action":op.to_ascii_lowercase(),"table":table,"tenant":tenant,"rows":count})))?;
        }
        Ok(())
    }
}

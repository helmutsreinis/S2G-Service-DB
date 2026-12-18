use crate::{Result, engine::Txn, fail, model::*};
use serde_json::{Value as V, json};
use std::collections::BTreeSet;
#[cfg(feature = "network")]
fn signature(key: &[u8], stamp: &str, id: &str, body: &[u8]) -> Result<hmac::Hmac<sha2::Sha256>> {
    use hmac::Mac;
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(key).map_err(|_| invalid("signing"))?;
    mac.update(format!("v1.{stamp}.{id}.").as_bytes());
    mac.update(body);
    Ok(mac)
}
#[cfg(feature = "network")]
pub fn verify_signature(key: &[u8], stamp: &str, id: &str, body: &[u8], sig: &str) -> bool {
    use hmac::Mac;
    stamp.parse::<u64>().is_ok_and(|t| t.abs_diff(now()) <= 300)
        && signature(key, stamp, id, body).is_ok_and(|m| {
            m.verify_slice(&hex::decode(sig).unwrap_or_default())
                .is_ok()
        })
}
#[cfg(feature = "network")]
pub async fn dispatch_fixture(
    db: crate::Database,
    addr: std::net::SocketAddr,
    key: String,
) -> Result<()> {
    use hmac::Mac;
    use std::time::Duration;
    if !addr.ip().is_loopback() || key.len() < 32 {
        fail!("invalid fixture")
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| invalid("receiver client"))?;
    loop {
        let s = db.snapshot();
        let next = s
            .queue
            .iter()
            .find(|(_, d)| {
                let hook = d["hook"].as_str().and_then(|n| s.hooks.get(n));
                d["status"] == "pending"
                    && d["due"].as_u64().unwrap_or_default() <= now()
                    && hook.is_some_and(|h| {
                        h["enabled"] == true
                            && h["destination"] == "fixture"
                            && h["owner"]
                                .as_str()
                                .and_then(|u| s.users.get(u))
                                .is_some_and(|u| u.active && u.admin)
                    })
            })
            .map(|(id, d)| (id.clone(), (**d).clone()));
        drop(s);
        let Some((id, mut d)) = next else {
            tokio::time::sleep(Duration::from_millis(40)).await;
            continue;
        };
        let bytes = serde_json::to_vec(&d["body"])?;
        let stamp = now().to_string();
        let sig = hex::encode(
            signature(key.as_bytes(), &stamp, &id, &bytes)?
                .finalize()
                .into_bytes(),
        );
        let attempt = d["attempts"].as_u64().unwrap_or_default() + 1;
        let code = client
            .post(format!("http://{addr}/events"))
            .header("content-type", "application/json")
            .header("X-PulseDB-Timestamp", stamp)
            .header("X-PulseDB-Signature", sig)
            .header("X-PulseDB-Delivery-Attempt", attempt)
            .header("Idempotency-Key", &id)
            .header("X-PulseDB-Event-Id", text(&d["body"], "eventId")?)
            .header("X-PulseDB-Webhook-Id", text(&d, "hook")?)
            .body(bytes)
            .send()
            .await
            .map(|r| r.status().as_u16())
            .unwrap_or_default();
        d["attempts"] = json!(attempt);
        d["code"] = json!(code);
        d["status"] = json!(if (200..300).contains(&code) {
            "delivered"
        } else if attempt >= 8 || !(matches!(code, 0 | 408 | 429 | 500..=599)) {
            "dead_letter"
        } else {
            "pending"
        });
        d["due"] =
            json!(now() + [5, 30, 120, 600, 1800, 7200, 43200, 43200][(attempt - 1) as usize]);
        loop {
            let mut tx = db.begin("admin".into(), String::new(), false);
            tx.put(Change::Delivery(id.clone(), d.clone()))?;
            match db.publish(tx) {
                Ok(_) => break,
                Err(crate::Error::Conflict) => continue,
                Err(e) => return Err(e),
            }
        }
    }
}
pub fn validate_hook(h: &V, tab: &Table) -> Result<()> {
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
    pub fn events(&mut self) -> Result<()> {
        let touched: BTreeSet<_> = self
            .changes
            .iter()
            .filter_map(|c| match c {
                Change::Write(t, k, _) => Some((t.clone(), k.clone())),
                _ => None,
            })
            .collect();
        for (i, (t, k)) in touched.into_iter().enumerate() {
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
            let op = match (old, &new) {
                (None, _) => "INSERT",
                (_, None) => "DELETE",
                _ => "UPDATE",
            };
            let id = format!("{}-{i}", self.s.seq + 1);
            let event = std::sync::Arc::new(RowEvent {
                id: id.clone(),
                seq: self.s.seq + 1,
                operation: op.into(),
                table: t.clone(),
                key: serde_json::from_str(&k)?,
            });
            self.put(Change::Event(event.clone()))?;
            if op != "INSERT" {
                continue;
            }
            let Some(row) = new else { continue };
            let hooks = self.s.hooks.clone();
            let mut filtered = Row::new();
            for (n, h) in &hooks {
                if h["enabled"] != true || h["table"] != t {
                    continue;
                }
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
                body["current"] = self.project(&row, &h["fields"])?;
                self.put(Change::Delivery(
                    delivery,
                    json!({"body":body,"hook":n,"status":"pending","attempts":0,"due":0}),
                ))?;
            }
        }
        Ok(())
    }
}

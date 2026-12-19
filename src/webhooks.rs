//! The operator owns the destination registry. Only public metadata and
//! opaque credential names cross the command boundary or enter the WAL.
use crate::{Error, Result, commit::JsonBudget, engine::Txn, fail, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) mod limits;
use limits::DeliveryPolicy;

#[cfg(feature = "network")]
mod sender;
#[cfg(feature = "network")]
pub use sender::{dispatch, dispatch_fixture, verify_signature};

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    principal: String,
    tenant: String,
}
impl Binding {
    #[cfg(feature = "network")]
    fn validate(&self) -> Result<()> {
        if name(&self.principal)? != self.principal {
            fail!("use a canonical service account name")
        }
        crate::security::tenant_value(Some(&json!(self.tenant)))?;
        Ok(())
    }
    fn access<'a>(&self, state: &'a State, table: &str) -> Result<crate::security::Access<'a>> {
        if !state.is_service(&self.principal) || state.tenant(&self.principal) != Some(&self.tenant)
        {
            return Err(Error::Denied);
        }
        let access = state.access(&self.principal, table, READ)?;
        if access.scope.is_none() || !access.readable(&state.get(table)?.schema.pk) {
            return Err(Error::Denied);
        }
        Ok(access)
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    scope: String,
    #[serde(default)]
    mutual_tls: bool,
    url: String,
    auth: String,
    secret_ref: String,
    #[serde(default)]
    api_header: String,
    methods: Vec<String>,
    #[serde(default)]
    headers: Vec<String>,
    #[serde(default)]
    query: Vec<String>,
    tables: Vec<String>,
}
#[derive(Default)]
pub struct Registry {
    #[cfg(feature = "network")]
    runtime: sender::Runtime,
    approved: Vec<Endpoint>,
    fixture_binding: Option<Binding>,
    #[cfg(feature = "network")]
    secrets: BTreeMap<String, String>,
    #[cfg(feature = "network")]
    fixture: Option<std::net::SocketAddr>,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Batch {
    max_events: usize,
    max_bytes: usize,
    flush_ms: u64,
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Order {
    #[default]
    Unordered,
    Hook,
    Key,
    Transaction,
}
impl Order {
    fn unordered(&self) -> bool {
        *self == Self::Unordered
    }
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "Order::unordered")]
    order: Order,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<Batch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_in_flight: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mutual_tls: bool,
    url: String,
    method: String,
    auth: String,
    secret_ref: String,
    #[serde(default)]
    api_header: String,
    headers: BTreeMap<String, String>,
    query: BTreeMap<String, String>,
    timeout_ms: u64,
    max_attempts: u64,
    delay_s: u64,
}
impl Default for Request {
    fn default() -> Self {
        Self {
            binding: None,
            batch: None,
            order: Order::default(),
            max_in_flight: None,
            mutual_tls: false,
            url: "fixture".into(),
            method: "POST".into(),
            auth: "hmac".into(),
            secret_ref: "fixture".into(),
            api_header: String::new(),
            headers: Default::default(),
            query: Default::default(),
            timeout_ms: 5000,
            max_attempts: 8,
            delay_s: 5,
        }
    }
}
fn custom_header(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.starts_with("x-")
        && k.len() > 2
        && k.len() <= 64
        && k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && ![
            "x-pulsedb-",
            "x-forwarded",
            "x-real-ip",
            "x-original",
            "x-rewrite",
            "x-http",
            "x-method",
            "x-host",
            "x-proxy",
            "x-accel",
            "x-client-ip",
        ]
        .iter()
        .any(|s| k.starts_with(s))
}
fn sensitive(k: &str) -> bool {
    let k = k.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "token",
        "auth",
        "key",
        "secret",
        "password",
        "passwd",
        "cookie",
        "credential",
        "signature",
        "session",
        "bearer",
    ]
    .iter()
    .any(|v| k.contains(v))
}
fn method(m: &str) -> bool {
    matches!(m, "POST" | "PUT" | "PATCH" | "DELETE")
}
impl Registry {
    fn check(&self, r: &Request, table: &str) -> Result<()> {
        if r.max_in_flight.is_some_and(|n| !(1..=16).contains(&n)) {
            fail!("Choose between 1 and 16 concurrent requests")
        }
        if let Some(b) = &r.batch
            && (!(2..=500).contains(&b.max_events)
                || !(1024..=4194304).contains(&b.max_bytes)
                || !(1..=60000).contains(&b.flush_ms))
        {
            fail!("Batches require 2–500 events, 1024–4194304 bytes and 1–60000 ms")
        }
        if !method(&r.method)
            || !(100..=30000).contains(&r.timeout_ms)
            || !(1..=8).contains(&r.max_attempts)
            || !(1..=3600).contains(&r.delay_s)
        {
            fail!(
                "Check method, timeout (100–30000 ms), attempts (1–8) and initial delay (1–3600 s)"
            )
        }
        let mut keys = BTreeSet::new();
        for (pairs, header) in [(&r.headers, true), (&r.query, false)] {
            if pairs.len() > 16 {
                fail!("At most 16 headers and 16 query parameters")
            }
            keys.clear();
            for (k, v) in pairs {
                if !keys.insert(k.to_lowercase())
                    || sensitive(k)
                    || k.is_empty()
                    || k.len() > 64
                    || v.len() > 512
                    || v.chars().any(char::is_control)
                    || v.contains("{{")
                    || v.to_lowercase().starts_with("bearer ")
                    || v.to_lowercase().starts_with("basic ")
                    || (header
                        && (!custom_header(k)
                            || k.eq_ignore_ascii_case(&r.api_header)
                            || !v.is_ascii()
                            || v.trim() != v))
                    || (!header
                        && (!k
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                            || k.eq_ignore_ascii_case("_method")))
                {
                    fail!(
                        "Use unique non-secret parameter names, safe X- headers and plain values. Credentials require an approved reference"
                    )
                }
            }
        }
        if r.url == "fixture"
            && r.binding == self.fixture_binding
            && !r.mutual_tls
            && r.auth == "hmac"
            && r.secret_ref == "fixture"
            && r.api_header.is_empty()
        {
            return Ok(());
        }
        if self.approved.iter().any(|e| {
            e.url == r.url
                && e.binding == r.binding
                && e.mutual_tls == r.mutual_tls
                && e.auth == r.auth
                && e.secret_ref == r.secret_ref
                && e.api_header == r.api_header
                && e.methods.contains(&r.method)
                && e.tables.iter().any(|t| t == table)
                && r.headers
                    .keys()
                    .all(|k| e.headers.iter().any(|h| h.eq_ignore_ascii_case(k)))
                && r.query.keys().all(|k| e.query.contains(k))
        }) {
            Ok(())
        } else {
            fail!(
                "Destination, table, method, authentication or parameter names are outside server policy"
            )
        }
    }
    fn address(&self) -> Option<String> {
        #[cfg(feature = "network")]
        if let Some(addr) = self.fixture {
            return Some(format!("http://{addr}/events"));
        }
        None
    }
    fn available(&self, r: &Request, t: &str) -> bool {
        self.check(r, t).is_ok() && (r.url != "fixture" || self.address().is_some())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    source: String,
    field: String,
    #[serde(default)]
    path: String,
    op: String,
    value: V,
    #[serde(default)]
    ignore_case: bool,
}
impl Rule {
    fn test(&self, old: &V, new: &V) -> bool {
        let row = if self.source == "OLD" { old } else { new };
        let Some(v) = row.get(&self.field).and_then(|v| v.pointer(&self.path)) else {
            return false;
        };
        if self.op == "is_null" {
            return v.is_null();
        }
        if v.is_null() {
            return false;
        }
        if matches!(self.op.as_str(), "lt" | "lte" | "gt" | "gte") {
            let (Some(a), Some(b)) = (dec(v), dec(&self.value)) else {
                return false;
            };
            return match self.op.as_str() {
                "lt" => a < b,
                "lte" => a <= b,
                "gt" => a > b,
                _ => a >= b,
            };
        }
        if let (Some(a), Some(b)) = (v.as_str(), self.value.as_str()) {
            let (left, right);
            let (a, b) = if self.ignore_case {
                left = a.to_lowercase();
                right = b.to_lowercase();
                (left.as_str(), right.as_str())
            } else {
                (a, b)
            };
            return match self.op.as_str() {
                "eq" => a == b,
                "ne" => a != b,
                "contains" => a.contains(b),
                "prefix" => a.starts_with(b),
                "suffix" => a.ends_with(b),
                _ => false,
            };
        }
        match self.op.as_str() {
            "eq" => v == &self.value,
            "ne" => v != &self.value,
            _ => false,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    table: String,
    events: Vec<String>,
    fields: Vec<String>,
    // A disjunction of conjunctions. Empty groups are rejected.
    groups: Vec<Vec<Rule>>,
    template: V,
    request: Request,
}
fn limit(value: &V, size: usize) -> Result<()> {
    serde_json::to_writer(JsonBudget(size), value)
        .map_err(|_| invalid("Webhook configuration or payload exceeds size limit"))
}
fn parse<T: serde::de::DeserializeOwned>(v: &V) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| invalid("Check webhook fields and types"))
}
impl Config {
    fn checked(v: &V, s: &State, policy: &Registry) -> Result<Self> {
        limit(v, 16384)?;
        let c: Self = parse(v)?;
        c.access(s)?;
        policy.check(&c.request, &c.table)?;
        let schema = &s.get(&c.table)?.schema;
        if c.events.is_empty()
            || c.events.len() > 3
            || c.events
                .iter()
                .any(|e| !matches!(e.as_str(), "INSERT" | "UPDATE" | "DELETE"))
            || c.events.iter().collect::<BTreeSet<_>>().len() != c.events.len()
            || c.fields.is_empty()
            || c.fields.len() > 64
            || c.fields.iter().any(|f| {
                if schema.collection {
                    name(f).is_err()
                } else {
                    !schema.fields.contains_key(f)
                }
            })
            || c.fields.iter().collect::<BTreeSet<_>>().len() != c.fields.len()
        {
            fail!("Select events and one or more distinct table fields")
        }
        if c.groups.iter().any(Vec::is_empty) || c.groups.iter().map(Vec::len).sum::<usize>() > 16 {
            fail!("Use up to 16 filters and no empty groups")
        }
        for r in c.groups.iter().flatten() {
            if !matches!(r.source.as_str(), "OLD" | "NEW")
                || (if schema.collection {
                    name(&r.field).is_err()
                } else {
                    !schema.fields.contains_key(&r.field)
                })
                || !(r.path.is_empty() || r.path.starts_with('/'))
                || r.path.len() > 256
                || !matches!(
                    r.op.as_str(),
                    "eq" | "ne"
                        | "contains"
                        | "prefix"
                        | "suffix"
                        | "lt"
                        | "lte"
                        | "gt"
                        | "gte"
                        | "is_null"
                )
                || r.value.is_object()
                || r.value.is_array()
                || (r.value.is_null() && r.op != "is_null")
                || (matches!(r.op.as_str(), "lt" | "lte" | "gt" | "gte") && dec(&r.value).is_none())
                || (matches!(r.op.as_str(), "contains" | "prefix" | "suffix")
                    && r.value.as_str().is_none_or(str::is_empty))
            {
                fail!(
                    "Invalid filter. Use an existing column, optional JSON pointer and a compatible value"
                )
            }
        }
        if !c.template.is_null() {
            if !c.template.is_object() {
                fail!("Use a JSON object for the payload template")
            }
            c.render(&V::Null, &V::Null)?;
        }
        Ok(c)
    }
    fn dependencies(&self) -> Vec<String> {
        let mut cols = self.fields.clone();
        for r in self.groups.iter().flatten() {
            if !cols.contains(&r.field) {
                cols.push(r.field.clone())
            }
        }
        cols
    }
    fn access<'a>(&self, s: &'a State) -> Result<crate::security::Access<'a>> {
        match (&self.request.binding, s.tenant_column(&self.table)) {
            (None, None) => Ok(Default::default()),
            (Some(binding), Some(_)) => {
                let access = binding.access(s, &self.table)?;
                for col in self
                    .fields
                    .iter()
                    .chain(self.groups.iter().flatten().map(|r| &r.field))
                {
                    // Field lookup normalizes identifiers. Accept only the
                    // canonical top-level name, also for document fields.
                    if name(col)? != *col || !access.readable(col) {
                        return Err(Error::Denied);
                    }
                }
                Ok(access)
            }
            _ => Err(Error::Denied),
        }
    }
    fn capture(&self, item: &mut V, owner: &V) {
        if self.request.binding.is_some() {
            item["required_fields"] = json!(self.dependencies());
            item["owner"] = owner.clone();
        }
    }
    fn render(&self, old: &V, new: &V) -> Result<V> {
        fn replace(
            v: &mut V,
            c: &Config,
            old: &V,
            new: &V,
            depth: usize,
            budget: &mut usize,
        ) -> Result<()> {
            if depth > 12 {
                fail!("Payload template is nested too deeply")
            }
            match v {
                V::Array(a) => {
                    for item in a {
                        replace(item, c, old, new, depth + 1, budget)?
                    }
                }
                V::Object(o) => {
                    for item in o.values_mut() {
                        replace(item, c, old, new, depth + 1, budget)?
                    }
                }
                V::String(s) if s.contains("{{") || s.contains("}}") => {
                    let (side, col) = s
                        .strip_prefix("{{")
                        .and_then(|s| s.strip_suffix("}}"))
                        .and_then(|s| s.split_once('.'))
                        .ok_or_else(|| {
                            invalid("Use a complete {{NEW.field}} or {{OLD.field}} value")
                        })?;
                    if !c.fields.iter().any(|f| f == col) {
                        fail!("Template refers to an unselected field")
                    }
                    let data = match side {
                        "NEW" => &new[col],
                        "OLD" => &old[col],
                        _ => fail!("Use NEW or OLD"),
                    };
                    let mut b = JsonBudget(*budget);
                    serde_json::to_writer(&mut b, data)
                        .map_err(|_| invalid("Payload exceeds 256 KiB"))?;
                    *budget = b.0;
                    *v = data.clone();
                }
                _ => {}
            }
            Ok(())
        }
        let mut v = self.template.clone();
        let mut budget = 256 << 10;
        replace(&mut v, self, old, new, 0, &mut budget)?;
        Ok(v)
    }
    fn matches(&self, old: &V, new: &V) -> bool {
        self.groups.is_empty()
            || self
                .groups
                .iter()
                .any(|g| g.iter().all(|r| r.test(old, new)))
    }
    fn payload(&self, mut event: V, old: &V, new: &V) -> Result<V> {
        if self.template.is_null() {
            let project = |row: &V| {
                if row.is_null() {
                    V::Null
                } else {
                    V::Object(
                        self.fields
                            .iter()
                            .map(|f| (f.clone(), row[f].clone()))
                            .collect(),
                    )
                }
            };
            event["previous"] = project(old);
            event["current"] = project(new);
            event["version"] = json!(1);
        } else {
            event = self.render(old, new)?
        }
        limit(&event, 256 << 10)?;
        Ok(event)
    }
}

fn revision(h: &V) -> u64 {
    h["revision"].as_u64().unwrap_or_default()
}
fn administrator(s: &State, who: &V) -> bool {
    who.as_str()
        .and_then(|u| s.users.get(u))
        .is_some_and(|u| u.active && u.admin && !u.ai)
}
// Historical authority is frozen with the route. An edit cannot launder
// a queued payload through a different principal or a narrower field list.
fn allowed(s: &State, h: &V, d: &V, r: &Request) -> bool {
    if h["enabled"] != true || h["removed"] == true || !administrator(s, &h["owner"]) {
        return false;
    }
    let Some(table) = d["table"].as_str().or(h["table"].as_str()) else {
        return false;
    };
    match (&r.binding, s.tenant_column(table)) {
        (None, None) => s.tables.contains_key(table) && d.get("required_fields").is_none(),
        (Some(b), Some(_)) => {
            administrator(s, &d["owner"])
                && b.access(s, table).is_ok_and(|a| {
                    d["required_fields"].as_array().is_some_and(|fields| {
                        !fields.is_empty()
                            && fields
                                .iter()
                                .all(|f| f.as_str().is_some_and(|col| a.readable(col)))
                    })
                })
        }
        _ => false,
    }
}
fn request_of(d: &V) -> Result<Request> {
    if d.get("route").is_none() {
        Ok(Request::default())
    } else {
        parse(&d["route"])
    }
}
fn clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn member(id: &str, event: &V, body: &V) -> V {
    json!({"deliveryId":id,"eventId":event,"body":body})
}
fn batch_body(events: Vec<V>) -> V {
    json!({"version":1,"events":events})
}
fn wire_preview(r: &Request, id: &str, event: &V, body: &V) -> Result<V> {
    if let Some(b) = &r.batch {
        let out = batch_body(vec![member(id, event, body)]);
        limit(&out, b.max_bytes)
            .map_err(|_| invalid("A single event exceeds the batch byte limit"))?;
        Ok(out)
    } else {
        Ok(body.clone())
    }
}
fn queued(hook: &str, rev: u64, table: &str, route: &Request, event: &V, body: V) -> Result<V> {
    if route.batch.is_some() {
        wire_preview(route, text(event, "deliveryId")?, &event["eventId"], &body)?;
    }
    let mut item = json!({"hook":hook,"revision":rev,"table":table,"route":route,"body":body,"queued_ms":clock_ms(),
        "operation":event["operation"],"eventId":event["eventId"],"queued_at":now(),
        "status":"pending","attempts":0,"due":0});
    if event["test"] != true {
        match route.order {
            Order::Hook => item["lane"] = json!("hook"),
            Order::Key => {
                item["lane"] = json!(crate::storage::digest(&serde_json::to_vec(&(
                    table,
                    &event["key"]
                ))?))
            }
            Order::Transaction => {
                item["lane"] = json!(event["seq"].as_u64().ok_or(Error::Unknown)?.to_string())
            }
            Order::Unordered => {}
        }
    }
    Ok(item)
}
fn audit(tx: &mut Txn, op: &str, k: &str, rev: u64, id: Option<&str>) -> Result<()> {
    let mut entry = json!({"action":op,"hook":k,"revision":rev,"delivery":id});
    let binding = if let Some(id) = id {
        tx.s.queue.get(id).map(|d| &d["route"]["binding"])
    } else if op == "drop_hook" {
        tx.base
            .hooks
            .get(k)
            .map(|h| &h["config"]["request"]["binding"])
    } else if op == "save_hook" {
        tx.s.hooks
            .get(k)
            .map(|h| &h["config"]["request"]["binding"])
    } else {
        None
    };
    if let Some(binding) = binding.filter(|b| !b.is_null()) {
        entry["tenant"] = binding["tenant"].clone();
        entry["service"] = binding["principal"].clone();
    }
    tx.put(Change::Audit(entry))
}
impl Txn {
    pub fn managed_event(
        &mut self,
        hook: &str,
        h: &V,
        event: &RowEvent,
        policy: &Registry,
        old: Option<&Record>,
        new: Option<&Record>,
    ) -> Result<()> {
        if !h["config"]["events"]
            .as_array()
            .is_some_and(|a| a.iter().any(|e| e == &event.operation))
        {
            return Ok(());
        }
        if h["config"]["request"]["binding"]["tenant"].as_str() != event.tenant.as_deref() {
            return Ok(());
        }
        let c: Config = parse(&h["config"])?;
        if event.tenant.is_some()
            && (!administrator(&self.s, &h["owner"])
                || c.table != event.table
                || c.access(&self.s).is_err()
                || policy.check(&c.request, &c.table).is_err())
        {
            return Ok(());
        }
        let cols = json!(c.dependencies());
        let read = |row: Option<&Record>| {
            row.map(|r| self.project(r, &cols))
                .transpose()
                .map(Option::unwrap_or_default)
        };
        let (old, new) = (read(old)?, read(new)?);
        if !c.matches(&old, &new) {
            return Ok(());
        }
        let id = format!("{hook}-{}", event.id);
        let mut meta = json!(event);
        // The routing label is internal. It enters a payload only as an
        // explicitly selected and readable column.
        meta.as_object_mut().ok_or(Error::Unknown)?.remove("tenant");
        meta["deliveryId"] = json!(id);
        meta["webhookId"] = json!(hook);
        meta["webhookRevision"] = h["revision"].clone();
        let body = c.payload(meta.clone(), &old, &new)?;
        let mut d = queued(hook, revision(h), &event.table, &c.request, &meta, body)?;
        c.capture(&mut d, &h["owner"]);
        self.put(Change::Delivery(id, d))
    }
    pub fn web_admin(&mut self, q: &V, policy: &Registry) -> Result<V> {
        if self.agent || !self.user().admin || self.user().ai {
            return Err(Error::Denied);
        }
        let op = text(q, "op")?;
        if op == "set_delivery_policy" {
            let mut next: DeliveryPolicy = parse(&q["limits"])?;
            let current = self
                .s
                .delivery_policy
                .as_deref()
                .cloned()
                .unwrap_or_default();
            if q["confirm"] != true || next.revision != current.revision {
                fail!("Confirm the current delivery policy revision")
            }
            next.validate()?;
            for host in next.hosts.keys() {
                if host != "fixture"
                    && !current.hosts.contains_key(host)
                    && !policy.approved.iter().any(|e| {
                        [&e.url, &e.token_url].into_iter().any(|url| {
                            url.strip_prefix("https://")
                                .and_then(|v| v.split(['/', ':']).next())
                                == Some(host.as_str())
                        })
                    })
                {
                    fail!("Choose an approved host")
                }
            }
            next.revision += 1;
            self.put(Change::DeliveryPolicy(next.clone()))?;
            audit(self, op, "queue", next.revision, None)?;
            return Ok(self.s.outbox_report());
        }
        if op == "webhook_workspace" {
            #[cfg(feature = "network")]
            let workers = policy.runtime.report(&self.s);
            #[cfg(not(feature = "network"))]
            let workers = V::Null;
            if q["workers_only"] == true {
                return Ok(json!({"workers":workers,"queue":self.s.outbox_report()}));
            }
            let mut list = Vec::new();
            for (k, h) in &self.s.hooks {
                if h["removed"] == true {
                    continue;
                }
                let r = if h.get("config").is_some() {
                    parse(&h["config"]["request"])?
                } else {
                    Request::default()
                };
                let permitted = h
                    .get("config")
                    .is_none_or(|v| parse::<Config>(v).is_ok_and(|c| c.access(&self.s).is_ok()))
                    && administrator(&self.s, &h["owner"]);
                list.push(
                    json!({"id":k,"hook":h,"authorized":permitted,"available":permitted && policy.available(&r,text(h,"table")?)}),
                );
            }
            return Ok(
                json!({"hooks":list,"endpoints":policy.approved,"fixture":policy.address(),"fixture_binding":policy.fixture_binding,"protected_tables":self.s.policy.as_ref().map(|p| &p.tables),"workers":workers,"queue":self.s.outbox_report()}),
            );
        }
        if op == "delivery_history" {
            let mut counts = BTreeMap::<String, usize>::new();
            let mut records = Vec::new();
            let mut total = 0;
            let skip = q["offset"].as_u64().unwrap_or(0);
            let search = q["search"].as_str().unwrap_or("").to_ascii_lowercase();
            for (id, d) in &self.s.queue {
                if !search.is_empty() && !id.contains(&search) {
                    continue;
                }
                let r = request_of(d)?;
                let status = if d["status"] == "pending"
                    && !self.s.hooks.get(text(d, "hook")?).is_some_and(|h| {
                        allowed(&self.s, h, d, &r)
                            && policy.available(&r, d["table"].as_str().unwrap_or_default())
                    }) {
                    "suspended"
                } else {
                    text(d, "status")?
                };
                *counts.entry(status.into()).or_default() += 1;
                if q["status"]
                    .as_str()
                    .is_some_and(|v| !v.is_empty() && v != status)
                {
                    continue;
                }
                total += 1;
                if total <= skip || records.len() >= 50 {
                    continue;
                }
                records.push(json!({"id":id,"hook":d["hook"],"revision":revision(d),"status":status,
                    "binding":r.binding,"attempts":d["attempts"],"code":d["code"],"due":d["due"],"test":d["test"],"batch":d["batch"],
                    "queued_at":d["queued_at"],"order":r.order,"method":r.method,"url":r.url,"max_attempts":r.max_attempts,
                    "operation":d["operation"],"response":d["response"],"history":d["history"],"replays":d["replays"]}));
            }
            return Ok(json!({"counts":counts,"records":records,"total":total}));
        }
        if op == "replay_hook" {
            let id = text(q, "delivery")?;
            let mut d = self
                .s
                .queue
                .get(id)
                .map(|d| (**d).clone())
                .ok_or_else(|| invalid("Delivery not found"))?;
            let k = text(&d, "hook")?.to_owned();
            let h = self.s.hooks.get(&k).ok_or(Error::Denied)?;
            let r = request_of(&d)?;
            if d["status"] != "dead_letter"
                || q["confirm"] != true
                || q["replays"].as_u64() != Some(d["replays"].as_u64().unwrap_or_default())
                || !allowed(&self.s, h, &d, &r)
                || !policy.available(&r, d["table"].as_str().unwrap_or_default())
            {
                fail!("Only a confirmed, authorized dead letter can be replayed")
            }
            d["replays"] = json!(d["replays"].as_u64().unwrap_or(0) + 1);
            d.as_object_mut().ok_or(Error::Unknown)?.remove("batch");
            // A confirmed manual replay is a separate operator action.
            d.as_object_mut().ok_or(Error::Unknown)?.remove("lane");
            d["queued_ms"] = json!(clock_ms());
            d["status"] = json!("pending");
            d["attempts"] = json!(0);
            d["due"] = json!(0);
            d["code"] = V::Null;
            d["response"] = V::Null;
            audit(self, op, &k, revision(&d), Some(id))?;
            self.put(Change::Delivery(id.into(), d))?;
            return Ok(json!(true));
        }
        let k = name(text(q, "name")?)?;
        let existing = self.s.hooks.get(&k).cloned();
        let prior = existing.clone().unwrap_or_default();
        if q["revision"].as_u64() != Some(revision(&prior)) || prior["removed"] == true {
            fail!("Hook changed or retired. Refresh and retry")
        }
        if op == "drop_hook" {
            if existing.is_none()
                || q["confirm"] != true
                || self.s.queue.values().any(|d| {
                    d["hook"] == k
                        && matches!(d["status"].as_str(), Some("pending" | "dead_letter"))
                })
            {
                fail!("Confirm retirement and resolve pending deliveries and dead letters first")
            }
            self.put(Change::ManagedHook(
                k.clone(),
                json!({"removed":true,"enabled":false,"revision":revision(&prior)+1}),
            ))?;
            audit(self, op, &k, revision(&prior), None)?;
            return Ok(json!(true));
        }
        let c = Config::checked(&q["config"], &self.s, policy)?;
        let rev = revision(&prior);
        if op == "save_hook" {
            if (existing.is_some() && q["replace"] != true)
                || (existing.is_none() && q["replace"] == true)
            {
                fail!("Use replace: true with the current revision for an existing webhook only")
            }
            if existing.is_none() && self.s.hooks.len() >= 1024 {
                fail!("Webhook catalog limit")
            }
            let old_order = prior["config"]["request"]
                .get("order")
                .map(parse::<Order>)
                .transpose()?
                .unwrap_or_default();
            if old_order != c.request.order && self.s.pending_hooks.iter().any(|id| id.hook == k) {
                fail!("Drain pending work before changing delivery order")
            }
            if !c.request.order.unordered() && self.s.delivery_policy.is_none() {
                self.put(Change::DeliveryPolicy(Default::default()))?;
            }
            let h = json!({"name":k,"table":c.table,"owner":self.actor,"enabled":prior["enabled"].as_bool().unwrap_or(true),
                "revision":rev+1,"destination":"managed","config":c});
            if c.request.binding.is_some() {
                self.put(Change::TenantHook(k.clone(), h.clone()))?;
            } else if !c.request.order.unordered()
                || c.request.batch.is_some()
                || c.request.max_in_flight.is_some()
                || matches!(c.request.auth.as_str(), "mtls" | "oauth2")
            {
                self.put(Change::WorkerHook(k.clone(), h.clone()))?;
            } else {
                self.put(Change::ManagedHook(k.clone(), h.clone()))?;
            }
            audit(self, op, &k, rev + 1, None)?;
            return Ok(h);
        }
        // Preview reads one real row. No network activity. Test must match the
        // saved revision and the exact payload the administrator reviewed.
        let tab = self.s.get(&c.table)?;
        let access = c.access(&self.s)?;
        if access.scope.is_some() && !q["previous"].is_null() {
            fail!("tenant previews require a stored sample")
        }
        let row = if q["id"].is_null() {
            let mut found = None;
            for row in tab.rows.values() {
                self.check_cancel()?;
                let row = row?;
                if access.visible(&row) {
                    found = Some(row);
                    break;
                }
            }
            found
        } else {
            tab.rows.get(&key(&q["id"])?)?
        }
        .filter(|row| access.visible(row))
        .ok_or_else(|| invalid("No sample row. Insert a row or choose another primary key"))?;
        let event = text(q, "event")?;
        if !c.events.iter().any(|e| e == event) {
            fail!("Choose a subscribed event")
        }
        let mut cols = c.dependencies();
        cols.extend(tab.schema.pk.split(',').map(String::from));
        let row = self.project(&row, &json!(cols))?;
        let old = if event == "INSERT" {
            V::Null
        } else if event == "UPDATE" && q["previous"].is_object() {
            q["previous"].clone()
        } else {
            row.clone()
        };
        let new = if event == "DELETE" {
            V::Null
        } else {
            row.clone()
        };
        let sample = name(text(q, "sample")?)?;
        if sample.len() < 16 {
            fail!("Use a unique sample identifier")
        }
        let id = format!("{k}-test-{sample}");
        let meta = json!({"test":true,"eventId":format!("test-{sample}"),"deliveryId":id,"webhookId":k,"webhookRevision":rev,"table":c.table,"operation":event,"key":crate::model::tuple(&tab.schema.pk,|c|row.get(c))});
        let body = c.payload(meta.clone(), &old, &new)?;
        let matches = c.matches(&old, &new);
        let available = policy.available(&c.request, &c.table);
        let wire = wire_preview(&c.request, &id, &meta["eventId"], &body)?;
        let preview = json!({"matches":matches,"body":wire,"key":meta["key"],"available":available,"delivery":id});
        if op == "preview_hook" {
            return Ok(preview);
        }
        if op != "test_hook"
            || !matches
            || !available
            || q["confirm"] != true
            || q["preview"] != preview
            || prior["enabled"] != true
            || !administrator(&self.s, &prior["owner"])
            || prior["config"] != json!(c)
            || self.s.queue.contains_key(&id)
        {
            fail!("Save and preview a matching, enabled hook before confirming a new test")
        }
        let mut d = queued(&k, rev, &c.table, &c.request, &meta, body)?;
        c.capture(&mut d, &prior["owner"]);
        d["test"] = json!(true);
        self.put(Change::Delivery(id.clone(), d))?;
        audit(self, op, &k, rev, Some(&id))?;
        Ok(json!({"delivery":id}))
    }
}

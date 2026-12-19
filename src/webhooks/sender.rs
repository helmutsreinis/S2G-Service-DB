use super::*;
use crate::Database;
use reqwest::{Url, header::HeaderValue};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

fn signature(key: &[u8], stamp: &str, id: &str, body: &[u8]) -> Result<hmac::Hmac<sha2::Sha256>> {
    use hmac::Mac;
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(key).map_err(|_| invalid("signing"))?;
    mac.update(format!("v1.{stamp}.{id}.").as_bytes());
    mac.update(body);
    Ok(mac)
}
pub fn verify_signature(key: &[u8], stamp: &str, id: &str, body: &[u8], sig: &str) -> bool {
    use hmac::Mac;
    stamp.parse::<u64>().is_ok_and(|t| t.abs_diff(now()) <= 300)
        && signature(key, stamp, id, body).is_ok_and(|m| {
            m.verify_slice(&hex::decode(sig).unwrap_or_default())
                .is_ok()
        })
}

fn target(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| invalid("invalid HTTPS endpoint"))?;
    if raw.len() > 1024
        || url.as_str() != raw
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || !url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
        || url.path().contains("//")
    {
        fail!("expected a canonical HTTPS URL without userinfo, encoding, query or fragment")
    }
    let domain = url.domain().ok_or_else(|| invalid("expected a DNS name"))?;
    if domain.len() > 253
        || !domain.contains('.')
        || domain.split('.').any(|p| {
            p.is_empty()
                || p.len() > 63
                || p.starts_with('-')
                || p.ends_with('-')
                || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || [".localhost", ".internal", ".local", ".home.arpa", ".onion"]
            .iter()
            .any(|tail| domain.ends_with(tail))
    {
        fail!("invalid public host")
    }
    Ok(url)
}
// Conservative subset of public unicast. Never fall back to resolving a
// different address if even one result is special use.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !matches!(
                    (a, b),
                    (100, 64..=127) | (169, 254) | (172, 16..=31) | (192, 168) | (198, 18..=19)
                )
                && !matches!(
                    (a, b, c),
                    (192, 0, 0 | 2)
                        | (192, 31, 196)
                        | (192, 52, 193)
                        | (192, 88, 99)
                        | (192, 175, 48)
                        | (198, 51, 100)
                        | (203, 0, 113)
                )
                && v.octets() != [168, 63, 129, 16]
        }
        IpAddr::V6(v) => {
            let [a, b, c, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && !(a == 0x3fff && b < 0x1000)
                && (a, b, c) != (0x2620, 0x4f, 0x8000)
        }
    }
}
impl Registry {
    pub fn from_env() -> Result<Self> {
        let mut policy = Self::default();
        if let Some(a) = std::env::var_os("PULSE_FIXTURE_ADDR") {
            let addr = a
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| invalid("invalid fixture address"))?;
            let key =
                std::env::var("PULSE_HOOK_KEY").map_err(|_| invalid("missing fixture key"))?;
            policy = Self::local(addr, key)?;
        }
        if let Some(raw) = std::env::var_os("PULSE_HOOK_ENDPOINTS") {
            policy.load(
                raw.to_str()
                    .ok_or_else(|| invalid("invalid endpoint policy"))?,
                |k| std::env::var(format!("PULSE_HOOK_SECRET_{k}")).ok(),
            )?;
        }
        Ok(policy)
    }
    fn local(addr: SocketAddr, key: String) -> Result<Self> {
        if !addr.ip().is_loopback() || addr.port() == 0 || key.len() < 32 {
            fail!("invalid fixture configuration")
        }
        let mut policy = Self {
            fixture: Some(addr),
            ..Default::default()
        };
        policy.secrets.insert("fixture".into(), key);
        Ok(policy)
    }
    fn load(&mut self, raw: &str, secret: impl Fn(&str) -> Option<String>) -> Result<()> {
        if raw.len() > 65536 {
            fail!("endpoint policy too large")
        }
        let entries: Vec<Endpoint> =
            serde_json::from_str(raw).map_err(|_| invalid("invalid endpoint policy"))?;
        if entries.len() > 64 {
            fail!("at most 64 approved endpoints")
        }
        for e in &entries {
            target(&e.url)?;
            let k = &e.secret_ref;
            if k.is_empty()
                || k.len() > 48
                || !k
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                || e.tables.is_empty()
                || e.tables
                    .iter()
                    .any(|t| table("", t).as_ref().ok() != Some(t))
                || e.methods.is_empty()
                || e.methods.iter().any(|m| !method(m))
                || !matches!(e.auth.as_str(), "hmac" | "basic" | "bearer" | "api_key")
                || (if e.auth == "api_key" {
                    !custom_header(&e.api_header)
                } else {
                    !e.api_header.is_empty()
                })
                || e.headers.iter().any(|h| !custom_header(h) || sensitive(h))
                || e.query.iter().any(|k| sensitive(k))
            {
                fail!("invalid approved route, methods, parameters or credential reference")
            }
            let v = secret(k).ok_or_else(|| invalid("missing endpoint credential"))?;
            if v.is_empty()
                || v.len() > 4096
                || v.trim() != v
                || !v.is_ascii()
                || HeaderValue::from_str(&v).is_err()
                || (e.auth == "hmac" && v.len() < 32)
                || (e.auth == "basic"
                    && v.split_once(':')
                        .is_none_or(|(u, p)| u.is_empty() || p.is_empty()))
                || self.secrets.insert(k.clone(), v).is_some()
            {
                fail!("use a distinct valid credential reference per endpoint")
            }
        }
        self.approved = entries;
        Ok(())
    }
    pub fn has_fixture(&self) -> bool {
        self.fixture.is_some()
    }
    pub fn endpoint_count(&self) -> usize {
        self.approved.len()
    }
}
fn auth(
    builder: reqwest::RequestBuilder,
    r: &Request,
    secret: &str,
    stamp: &str,
    id: &str,
    body: &[u8],
) -> Result<reqwest::RequestBuilder> {
    use hmac::Mac;
    Ok(match r.auth.as_str() {
        "hmac" => builder.header(
            "X-PulseDB-Signature",
            hex::encode(
                signature(secret.as_bytes(), stamp, id, body)?
                    .finalize()
                    .into_bytes(),
            ),
        ),
        "bearer" => builder.bearer_auth(secret),
        "basic" => {
            let (user, pass) = secret.split_once(':').ok_or(Error::Denied)?;
            builder.basic_auth(user, Some(pass))
        }
        "api_key" => {
            let mut value = HeaderValue::from_str(secret).map_err(|_| Error::Denied)?;
            value.set_sensitive(true);
            builder.header(&r.api_header, value)
        }
        _ => return Err(Error::Denied),
    })
}
struct Outcome {
    code: u16,
    kind: &'static str,
    bytes: usize,
    truncated: bool,
}
impl Outcome {
    fn error(kind: &'static str) -> Self {
        Self {
            code: 0,
            kind,
            bytes: 0,
            truncated: false,
        }
    }
}
async fn attempt(
    db: &Database,
    p: &Registry,
    r: &Request,
    id: &str,
    d: &V,
) -> Result<Option<Outcome>> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .http1_only()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_millis(r.timeout_ms));
    let mut url = if r.url == "fixture" {
        Url::parse(&p.address().ok_or(Error::Denied)?).map_err(|_| Error::Denied)?
    } else {
        let url = target(&r.url)?;
        let host = url.domain().ok_or(Error::Denied)?;
        let addrs =
            tokio::net::lookup_host((host, url.port_or_known_default().ok_or(Error::Denied)?))
                .await?
                .take(33)
                .collect::<Vec<_>>();
        if addrs.is_empty() || addrs.len() > 32 || addrs.iter().any(|a| !public(a.ip())) {
            return Ok(Some(Outcome::error("blocked address")));
        }
        builder = builder.https_only(true).resolve_to_addrs(host, &addrs);
        url
    };
    if !r.query.is_empty() {
        url.query_pairs_mut().extend_pairs(&r.query);
    }
    let client = builder.build().map_err(|_| invalid("client unavailable"))?;
    let bytes = serde_json::to_vec(&d["body"])?;
    let stamp = now().to_string();
    let mut req = client
        .request(
            reqwest::Method::from_bytes(r.method.as_bytes()).map_err(|_| Error::Denied)?,
            url,
        )
        .header("Content-Type", "application/json")
        .header("X-PulseDB-Timestamp", &stamp)
        .header(
            "X-PulseDB-Delivery-Attempt",
            d["attempts"].as_u64().unwrap_or(0) + 1,
        )
        .header("Idempotency-Key", id)
        .header(
            "X-PulseDB-Event-Id",
            d["eventId"]
                .as_str()
                .or(d["body"]["eventId"].as_str())
                .ok_or(Error::Denied)?,
        )
        .header("X-PulseDB-Webhook-Id", text(d, "hook")?);
    if d["test"] == true {
        req = req.header("X-PulseDB-Test", "true")
    }
    for (key, value) in &r.headers {
        req = req.header(key, value)
    }
    let req = auth(
        req,
        r,
        p.secrets.get(&r.secret_ref).ok_or(Error::Denied)?,
        &stamp,
        id,
        &bytes,
    )?
    .body(bytes);
    // Last authorization point after DNS, immediately before dispatch.
    {
        let s = db.snapshot();
        if !eligible(&s, p, d) || s.queue.get(id).is_none_or(|v| **v != *d) {
            return Ok(None);
        }
    }
    let mut resp = req.send().await.map_err(|_| invalid("transport"))?;
    let mut out = Outcome {
        code: resp.status().as_u16(),
        kind: "HTTP",
        bytes: 0,
        truncated: false,
    };
    // Keep only bounded metadata. An endpoint could echo credentials in any
    // response body, reason phrase or header.
    while let Ok(Some(chunk)) = resp.chunk().await {
        out.bytes += chunk.len();
        if out.bytes > 16384 {
            out.bytes = 16384;
            out.truncated = true;
            break;
        }
    }
    Ok(Some(out))
}
fn eligible(s: &State, p: &Registry, d: &V) -> bool {
    if d["status"] != "pending" || d["due"].as_u64().unwrap_or_default() > now() {
        return false;
    }
    let Some(h) = d["hook"].as_str().and_then(|k| s.hooks.get(k)) else {
        return false;
    };
    allowed(s, h, d)
        && request_of(d).is_ok_and(|r| p.available(&r, d["table"].as_str().unwrap_or_default()))
}
pub async fn dispatch_fixture(db: Database, addr: SocketAddr, key: String) -> Result<()> {
    worker(db, Arc::new(Registry::local(addr, key)?)).await
}
pub async fn dispatch(db: Database) -> Result<()> {
    let p = db.webhook_registry();
    worker(db, p).await
}
async fn worker(db: Database, p: Arc<Registry>) -> Result<()> {
    let mut last = String::new();
    loop {
        let next = {
            let s = db.snapshot();
            let pick = |after: bool| {
                s.queue
                    .iter()
                    .find(|(k, d)| (*k > &last) == after && eligible(&s, &p, d))
            };
            pick(true)
                .or_else(|| pick(false))
                .map(|(id, d)| (id.clone(), d.clone()))
        };
        let Some((id, item)) = next else {
            tokio::time::sleep(Duration::from_millis(75)).await;
            continue;
        };
        last.clone_from(&id);
        let mut d = (*item).clone();
        let r = request_of(&d)?;
        let start = Instant::now();
        let out = match tokio::time::timeout(
            Duration::from_millis(r.timeout_ms),
            attempt(&db, &p, &r, &id, &d),
        )
        .await
        {
            Ok(Ok(Some(out))) => out,
            Ok(Ok(None)) => continue,
            Ok(Err(_)) => Outcome::error("transport error"),
            Err(_) => Outcome::error("timeout"),
        };
        let code = out.code;
        let n = d["attempts"].as_u64().unwrap_or(0) + 1;
        d["attempts"] = json!(n);
        d["code"] = json!(code);
        let response = json!({"at":now(),"code":code,"kind":out.kind,"ms":start.elapsed().as_millis(),"bytes":out.bytes,"truncated":out.truncated,"attempt":n});
        let mut history = d["history"].take().as_array().cloned().unwrap_or_default();
        history.push(response.clone());
        if history.len() > 8 {
            history.remove(0);
        }
        d["history"] = V::Array(history);
        d["response"] = response;
        let retry = matches!(code, 0 | 408 | 429 | 500..=599)
            && n < r.max_attempts
            && out.kind != "blocked address";
        d["status"] = json!(if (200..300).contains(&code) {
            "delivered"
        } else if retry {
            "pending"
        } else {
            "dead_letter"
        });
        let delay = if d.get("route").is_none() {
            [5, 30, 120, 600, 1800, 7200, 43200, 43200][(n - 1).min(7) as usize]
        } else {
            (r.delay_s << ((n - 1).min(7))).min(43200)
        };
        d["due"] = json!(if retry { now() + delay } else { 0 });
        loop {
            let mut tx = db.begin("admin".into(), String::new(), false);
            if tx.s.queue.get(&id) != Some(&item) {
                break;
            }
            tx.put(Change::Delivery(id.clone(), d.clone()))?;
            match db.publish(tx) {
                Ok(_) => break,
                Err(Error::Conflict) => tokio::task::yield_now().await,
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_public_https_only() {
        for raw in [
            "http://hooks.example.com/a",
            "https://user@hooks.example.com/a",
            "https://hooks.example.com/a?ok=1",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://hooks.local/a",
            "https://hooks.example.com/a/../b",
            "https://hooks.example.com/a%2Fb",
        ] {
            assert!(target(raw).is_err(), "{raw}")
        }
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.2.3.4",
            "100.64.1.1",
            "192.0.2.1",
            "192.168.10.1",
            "172.20.1.1",
            "169.254.169.254",
            "168.63.129.16",
            "198.18.0.1",
            "224.1.1.1",
            "::1",
            "fc00::1",
            "fe80::a",
            "::ffff:127.0.0.1",
            "64:ff9b::1",
            "2002::1",
            "2001:db8::1",
            "3fff::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}")
        }
        assert!(public("1.1.1.1".parse().unwrap()));
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
    }
    #[test]
    fn routes_bind_credentials_to_table_method_and_exact_url() -> Result<()> {
        crate::net::provider();
        let url = "https://hooks.example.com/orders";
        for (scheme, value, header) in [
            ("basic", "example:synthetic", ""),
            ("bearer", "synthetic", ""),
            ("api_key", "synthetic", "X-Api-Key"),
            ("hmac", "only-a-synthetic-signing-key-for-tests", ""),
        ] {
            let mut p = Registry::default();
            let entries = json!([{"url":url,"auth":scheme,"secret_ref":"DEMO","api_header":header,"tables":["d.t"],"methods":["POST"],"headers":["X-Dept"],"query":["lang"]}]);
            p.load(&entries.to_string(), |_| Some(value.into()))?;
            let mut r = Request {
                url: url.into(),
                auth: scheme.into(),
                secret_ref: "DEMO".into(),
                api_header: header.into(),
                ..Default::default()
            };
            p.check(&r, "d.t")?;
            assert!(p.check(&r, "d.unrelated").is_err());
            let req = auth(
                reqwest::Client::new().post(url),
                &r,
                value,
                "900",
                "d",
                b"data",
            )?
            .build()
            .unwrap();
            let k = match scheme {
                "hmac" => "X-PulseDB-Signature",
                "api_key" => header,
                _ => "Authorization",
            };
            assert!(req.headers().contains_key(k));
            assert!(!serde_json::to_string(&p.approved)?.contains(value));
            r.headers.insert("X-Custom".into(), "data".into());
            assert!(p.check(&r, "d.t").is_err());
            r.headers.clear();
            r.method = "DELETE".into();
            assert!(p.check(&r, "d.t").is_err());
            r.method = "POST".into();
            r.url.push_str("/another");
            assert!(p.check(&r, "d.t").is_err());
        }
        Ok(())
    }
    #[tokio::test]
    async fn test_preview_redelivery_and_metadata() -> Result<()> {
        use axum::{
            Router,
            body::Bytes,
            http::{HeaderMap, StatusCode, Uri},
            routing::patch,
        };
        use tokio::{
            net::TcpListener,
            sync::mpsc,
            time::{sleep, timeout},
        };
        crate::net::provider();
        let socket = TcpListener::bind("127.0.0.1:0").await?;
        let key = "synthetic-receiver-for-local-test-001";
        let policy = Registry::local(socket.local_addr()?, key.into())?;
        let (tx, mut rx) = mpsc::channel(10);
        let fixture = Router::new().route(
            "/events",
            patch(move |uri: Uri, h: HeaderMap, b: Bytes| {
                let tx = tx.clone();
                async move {
                    assert!(verify_signature(
                        key.as_bytes(),
                        h["x-pulsedb-timestamp"].to_str().unwrap(),
                        h["idempotency-key"].to_str().unwrap(),
                        &b,
                        h["x-pulsedb-signature"].to_str().unwrap()
                    ));
                    assert_eq!(uri.query(), Some("tag=red+%26+blue"));
                    assert_eq!(h["X-Team"], "east");
                    assert_eq!(h["X-PulseDB-Test"], "true");
                    tx.send((h["idempotency-key"].clone(), b)).await.unwrap();
                    (StatusCode::BAD_REQUEST, "private-echo".repeat(2200))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(socket, fixture).await.unwrap() });
        let tmp = tempfile::tempdir()?;
        let db = Database::create(tmp.path().join("store"), key)?.with_webhooks(policy)?;
        let mut a = db.login("admin", key)?;
        a.sql("create database d", V::Null)?;
        a.sql("create table d.t (id int primary key)", V::Null)?;
        a.sql("insert into d.t (id) values(1)", V::Null)?;
        a.run(json!({"op":"retain_history","max_audit":20,"max_receipts":2,"max_delivered":2,"max_dead_letters":2,"max_plans":2,"max_events":2,"max_terminal_bytes":65536,"accept_expiry":true,"expire_dead_letters":true,"expire_slow":true}))?;
        let mut r = Request {
            method: "PATCH".into(),
            ..Default::default()
        };
        r.query.insert("tag".into(), "red & blue".into());
        r.headers.insert("X-Team".into(), "east".into());
        let c = json!({"table":"d.t","events":["INSERT"],"groups":[],"fields":["id"],"template":{"key":"{{NEW.id}}"},"request":r});
        a.run(json!({"op":"save_hook","name":"orders","revision":0,"config":c}))?;
        let task = tokio::spawn(dispatch(db.clone()));
        let mut q = json!({"op":"preview_hook","sample":"1234567890abcdef","event":"INSERT","name":"orders","revision":1,"config":c});
        let preview = a.run(q.clone())?;
        assert_eq!(preview["body"], json!({"key":1}));
        assert_eq!(a.run(json!({"op":"deliveries"}))?, json!({}));
        q["op"] = json!("test_hook");
        q["preview"] = preview.clone();
        q["confirm"] = json!(true);
        q["preview"]["body"]["key"] = json!(2);
        assert!(a.run(q.clone()).is_err());
        q["preview"] = preview.clone();
        a.run(q.clone())?;
        assert!(a.run(q).is_err());
        for attempt in 0..2 {
            let (id, body) = timeout(Duration::from_secs(8), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(id, preview["delivery"].as_str().unwrap());
            assert_eq!(&body[..], br#"{"key":1}"#);
            let d = timeout(Duration::from_secs(5), async {
                loop {
                    let report = a.run(json!({"op":"delivery_history"})).unwrap();
                    if report["counts"]["dead_letter"] == 1 {
                        break report["records"][0].clone();
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(d["code"], 400);
            assert_eq!(d["response"]["truncated"], true);
            assert!(!d.to_string().contains("private-echo"));
            let replay = json!({"op":"replay_hook","delivery":d["id"],"confirm":true,"replays":0});
            if attempt == 0 {
                a.run(replay)?;
            } else {
                assert!(a.run(replay).is_err());
            }
        }
        assert!(!a.run(json!({"op":"audit"}))?.to_string().contains(key));
        task.abort();
        server.abort();
        Ok(())
    }
}

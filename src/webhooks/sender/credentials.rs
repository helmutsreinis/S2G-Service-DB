//! Credentials live outside the catalog. Only the operator provisions both
//! endpoints of a client-credentials exchange and the associated TLS identity.
use super::*;
use tokio::sync::Mutex;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientSecret {
    client_id: String,
    client_secret: String,
    #[serde(default)]
    client_pem: Option<String>,
}
struct Cached {
    bearer: String,
    expires: Instant,
}
pub(super) struct OAuth {
    client: ClientSecret,
    token: Mutex<Option<Cached>>,
}
#[derive(Deserialize)]
struct Granted {
    access_token: String,
    token_type: String,
    expires_in: Option<u64>,
}

fn identity(raw: &str) -> Result<reqwest::Identity> {
    let id = reqwest::Identity::from_pem(raw.as_bytes())
        .map_err(|_| invalid("invalid mTLS identity"))?;
    crate::net::provider();
    reqwest::Client::builder()
        .no_proxy()
        .identity(id.clone())
        .build()
        .map_err(|_| invalid("invalid mTLS certificate and key pair"))?;
    Ok(id)
}
impl Runtime {
    pub(super) fn configure(&mut self, e: &Endpoint, v: &str) -> Result<()> {
        if v.is_empty() || v.len() > 65536 {
            fail!("invalid endpoint credential length")
        }
        if e.auth == "oauth2" {
            target(&e.token_url)?;
            if e.scope.len() > 512
                || !e
                    .scope
                    .bytes()
                    .all(|b| matches!(b,0x20..=0x21|0x23..=0x5b|0x5d..=0x7e))
            {
                fail!("invalid OAuth scope")
            }
            let mut client: ClientSecret =
                serde_json::from_str(v).map_err(|_| invalid("invalid OAuth credential object"))?;
            if client.client_id.is_empty()
                || client.client_secret.is_empty()
                || client.client_id.len() > 1024
                || client.client_secret.len() > 4096
                || e.mutual_tls != client.client_pem.is_some()
            {
                fail!("invalid OAuth credentials or client identity")
            }
            if let Some(pem) = client.client_pem.take() {
                self.identities
                    .insert(e.secret_ref.clone(), identity(&pem)?);
            }
            self.oauth.insert(
                e.secret_ref.clone(),
                OAuth {
                    client,
                    token: Mutex::new(None),
                },
            );
        } else {
            if !e.token_url.is_empty() || !e.scope.is_empty() || e.mutual_tls {
                fail!("OAuth options require oauth2")
            }
            if e.auth == "mtls" {
                self.identities.insert(e.secret_ref.clone(), identity(v)?);
            } else if v.len() > 4096
                || v.trim() != v
                || !v.is_ascii()
                || HeaderValue::from_str(v).is_err()
                || (e.auth == "hmac" && v.len() < 32)
                || (e.auth == "basic"
                    && v.split_once(':')
                        .is_none_or(|(u, p)| u.is_empty() || p.is_empty()))
            {
                fail!("invalid endpoint credential")
            }
        }
        Ok(())
    }
}
struct Pooled {
    addresses: Vec<SocketAddr>,
    client: reqwest::Client,
}
#[derive(Default)]
pub(super) struct Clients {
    by_endpoint: std::sync::Mutex<BTreeMap<(String, String), Pooled>>,
    hits: AtomicUsize,
    built: AtomicUsize,
}
impl Clients {
    pub(super) fn report(&self) -> V {
        json!({"hits":self.hits.load(Ordering::Relaxed),"built":self.built.load(Ordering::Relaxed)})
    }
}
pub(super) async fn client(
    policy: &Registry,
    r: &Request,
    raw: &str,
) -> Result<(reqwest::Client, Url)> {
    let mut addresses = Vec::new();
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .http1_only()
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(policy.runtime.per_host.min(policy.runtime.workers))
        .pool_idle_timeout(Duration::from_secs(30));
    let url = if raw == "fixture" {
        Url::parse(&policy.address().ok_or(Error::Denied)?).map_err(|_| Error::Denied)?
    } else {
        let url = target(raw)?;
        let host = url.domain().ok_or(Error::Denied)?;
        let port = url.port_or_known_default().ok_or(Error::Denied)?;
        #[cfg(test)]
        let local = policy
            .runtime
            .test_tls
            .as_ref()
            .filter(|(addr, _)| host == "receiver.example.invalid" && port == addr.port());
        #[cfg(test)]
        let testing = local.is_some();
        #[cfg(not(test))]
        let testing = false;
        if !testing {
            let addrs = tokio::net::lookup_host((host, port))
                .await?
                .take(33)
                .collect::<Vec<_>>();
            if addrs.is_empty() || addrs.len() > 32 || addrs.iter().any(|a| !public(a.ip())) {
                return Err(Error::Denied);
            }
            addresses = addrs;
            addresses.sort_unstable();
            addresses.dedup();
            builder = builder.resolve_to_addrs(host, &addresses);
        }
        #[cfg(test)]
        if let Some((addr, ca)) = local {
            addresses.push(*addr);
            builder = builder.resolve(host, *addr).tls_certs_only([ca.clone()]);
        }
        builder = builder.https_only(true);
        if r.auth == "mtls" || r.mutual_tls {
            let id = policy
                .runtime
                .identities
                .get(&r.secret_ref)
                .ok_or(Error::Denied)?;
            builder = builder.identity(id.clone());
        }
        url
    };
    // Revalidate the full current DNS answer before every pool lookup. A
    // different address set or credential reference cannot use an old socket.
    let pools = &policy.runtime.clients;
    let cache_key = (raw.to_owned(), r.secret_ref.clone());
    let mut entries = pools.by_endpoint.lock().map_err(|_| Error::Unknown)?;
    if let Some(entry) = entries.get(&cache_key)
        && entry.addresses == addresses
    {
        pools.hits.fetch_add(1, Ordering::Relaxed);
        return Ok((entry.client.clone(), url));
    }
    let client = builder.build().map_err(|_| invalid("client unavailable"))?;
    pools.built.fetch_add(1, Ordering::Relaxed);
    entries.insert(
        cache_key,
        Pooled {
            addresses,
            client: client.clone(),
        },
    );
    Ok((client, url))
}
fn encode(v: &str) -> String {
    form_urlencoded::byte_serialize(v.as_bytes()).collect()
}
pub(super) fn cached(p: &Registry, r: &Request) -> bool {
    p.runtime
        .oauth
        .get(&r.secret_ref)
        .and_then(|o| o.token.try_lock().ok())
        .is_some_and(|slot| slot.as_ref().is_some_and(|t| t.expires > Instant::now()))
}
pub(super) async fn bearer(db: &Database, p: &Registry, r: &Request) -> Result<Option<String>> {
    let oauth = p.runtime.oauth.get(&r.secret_ref).ok_or(Error::Denied)?;
    // Single flight per profile. No lock is held for the business request.
    let mut slot = oauth.token.lock().await;
    if let Some(c) = slot.as_ref()
        && c.expires > Instant::now()
    {
        return Ok(Some(c.bearer.clone()));
    }
    *slot = None;
    let profile = p
        .approved
        .iter()
        .find(|e| e.secret_ref == r.secret_ref && e.auth == "oauth2")
        .ok_or(Error::Denied)?;
    let key = format!("issuer:{}", traffic::host(&profile.token_url)?);
    let Some(permit) = p.runtime.traffic.enter(&db.snapshot(), key)? else {
        return Ok(None);
    };
    let (http, url) = client(p, r, &profile.token_url).await?;
    let body = {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("grant_type", "client_credentials");
        if !profile.scope.is_empty() {
            form.append_pair("scope", &profile.scope);
        }
        form.finish()
    };
    let issued = Instant::now();
    let mut resp = http
        .post(url)
        .basic_auth(
            encode(&oauth.client.client_id),
            Some(encode(&oauth.client.client_secret)),
        )
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| invalid("token transport"))?;
    if resp.status() != reqwest::StatusCode::OK {
        let retry = resp
            .headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok())
            .map(|s| backoff(s, std::time::SystemTime::now()))
            .unwrap_or_default();
        permit.complete(resp.status().as_u16(), retry);
        fail!("token exchange failed")
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| invalid("token response"))? {
        if bytes.len() + chunk.len() > 16384 {
            fail!("token response too large")
        }
        bytes.extend_from_slice(&chunk);
    }
    let grant: Granted =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid token response"))?;
    if !grant.token_type.eq_ignore_ascii_case("bearer")
        || grant.access_token.is_empty()
        || grant.access_token.len() > 8192
        || !grant
            .access_token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~+/=".contains(&c))
        || grant.expires_in == Some(0)
    {
        fail!("unsupported token response")
    }
    if let Some(seconds) = grant.expires_in {
        let ttl = seconds.min(3600);
        let expires = issued + Duration::from_secs(ttl.saturating_sub((ttl / 10).clamp(1, 30)));
        if expires > Instant::now() {
            *slot = Some(Cached {
                bearer: grant.access_token.clone(),
                expires,
            });
        }
    }
    permit.complete(200, 0);
    Ok(Some(grant.access_token))
}
pub(super) async fn invalidate(p: &Registry, r: &Request, used: &str) {
    if let Some(oauth) = p.runtime.oauth.get(&r.secret_ref) {
        let mut slot = oauth.token.lock().await;
        if slot.as_ref().is_some_and(|t| t.bearer == used) {
            *slot = None
        }
    }
}

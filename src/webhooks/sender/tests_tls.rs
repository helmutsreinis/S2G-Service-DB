//! Ephemeral CA, mandatory peer verification and a synthetic token issuer.
//! No public network, platform root changes or process environment mutation.
use super::*;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{RootCertStore, ServerConfig, server::WebPkiClientVerifier},
};

#[tokio::test]
async fn oauth_single_flight_and_mandatory_mutual_tls() -> Result<()> {
    crate::net::provider();
    let host = "receiver.example.invalid";
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let root = ca.self_signed(&key).unwrap();
    let issuer = Issuer::new(ca, key);
    let leaf = |name: &str, usage| {
        let mut p = CertificateParams::new(vec![name.into()]).unwrap();
        p.distinguished_name.push(DnType::CommonName, name);
        p.extended_key_usages.push(usage);
        let key = KeyPair::generate().unwrap();
        (p.signed_by(&key, &issuer).unwrap(), key)
    };
    let (server, sk) = leaf(host, ExtendedKeyUsagePurpose::ServerAuth);
    let (client, ck) = leaf(
        "client.example.invalid",
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let pem = client.pem() + &ck.serialize_pem();
    let mut roots = RootCertStore::empty();
    roots.add(root.der().clone()).unwrap();
    let provider = Arc::new(crate::net::crypto());
    let cfg = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .unwrap(),
        )
        .with_single_cert(
            vec![server.der().clone()],
            tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(sk.serialize_der()).into(),
        )
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(cfg));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("https://{host}:{}", addr.port());
    let mut p = Registry::default();
    p.runtime.test_tls = Some((addr, reqwest::Certificate::from_der(root.der()).unwrap()));
    let routes = json!([
        {"url":format!("{base}/events"),"token_url":format!("{base}/token"),"auth":"oauth2","mutual_tls":true,"secret_ref":"COMBINED","scope":"orders.read orders.write","tables":["d.t"],"methods":["POST"]},
        {"url":format!("{base}/direct"),"auth":"mtls","secret_ref":"CERT","tables":["d.t"],"methods":["POST"]}
    ]);
    p.load(&routes.to_string(), |k| {
        Some(if k == "CERT" {
            pem.clone()
        } else {
            json!({"client_id":"test:a","client_secret":"demo+ space","client_pem":pem}).to_string()
        })
    })?;
    let mut r = Request {
        url: format!("{base}/events"),
        auth: "oauth2".into(),
        secret_ref: "COMBINED".into(),
        ..Default::default()
    };
    assert!(p.check(&r, "d.t").is_err());
    r.mutual_tls = true;
    p.check(&r, "d.t")?;
    let direct = Request {
        url: format!("{base}/direct"),
        auth: "mtls".into(),
        secret_ref: "CERT".into(),
        ..Default::default()
    };
    p.check(&direct, "d.t")?;
    let service = tokio::spawn(async move {
        for stage in ["token", "reject", "token", "accept", "direct"] {
            let mut reader = BufReader::new(
                tls.accept(listener.accept().await.unwrap().0)
                    .await
                    .unwrap(),
            );
            assert_eq!(
                reader.get_ref().get_ref().1.peer_certificates().unwrap()[0],
                *client.der()
            );
            let mut first = String::new();
            reader.read_line(&mut first).await.unwrap();
            let mut headers = BTreeMap::new();
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (k, v) = line.trim().split_once(": ").unwrap();
                headers.insert(k.to_lowercase(), v.to_owned());
            }
            let mut body = vec![0; headers["content-length"].parse().unwrap()];
            reader.read_exact(&mut body).await.unwrap();
            let (code, reply) = if stage == "token" {
                assert!(first.starts_with("POST /token "));
                assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
                // Form-encoded client ID and password in Basic authentication.
                assert_eq!(
                    headers["authorization"],
                    "Basic dGVzdCUzQWE6ZGVtbyUyQitzcGFjZQ=="
                );
                assert_eq!(
                    body,
                    b"grant_type=client_credentials&scope=orders.read+orders.write"
                );
                (
                    "200 OK",
                    r#"{"access_token":"synthetic-grant","token_type":"Bearer","expires_in":120}"#,
                )
            } else {
                if stage == "direct" {
                    assert!(first.starts_with("POST /direct "));
                    assert!(!headers.contains_key("authorization"));
                } else {
                    assert!(first.starts_with("POST /events "));
                    assert_eq!(headers["authorization"], "Bearer synthetic-grant");
                }
                (
                    if stage == "reject" {
                        "401 Unauthorized"
                    } else {
                        "200 OK"
                    },
                    "synthetic-grant",
                )
            };
            let response = format!(
                "HTTP/1.1 {code}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            );
            reader
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
            reader.get_mut().shutdown().await.unwrap();
        }
    });
    let tmp = tempfile::tempdir()?;
    let pw = "synthetic-tls-user-for-local-tests";
    let db = Database::create(tmp.path().join("store"), pw)?.with_webhooks(p)?;
    let p = db.webhook_registry();
    let mut a = db.login("admin", pw)?;
    a.sql("create database d", V::Null)?;
    a.sql("create table d.t (id int primary key)", V::Null)?;
    for (name, route) in [("auth", &r), ("direct", &direct)] {
        a.run(json!({"op":"save_hook","name":name,"revision":0,"config":{"table":"d.t","events":["INSERT"],"groups":[],"fields":["id"],"template":null,"request":route}}))?;
    }
    a.sql("insert into d.t (id) values(1)", V::Null)?;
    let (one, two) = tokio::join!(
        credentials::bearer(&db, &p, &r),
        credentials::bearer(&db, &p, &r)
    );
    assert_eq!(one?, two?);
    let snapshot = db.snapshot();
    for (hook, route, code) in [
        ("auth", &r, 401),
        ("auth", &r, 200),
        ("direct", &direct, 200),
    ] {
        let (id, d) = snapshot
            .queue
            .iter()
            .find(|(_, d)| d["hook"] == hook)
            .unwrap();
        let job = Job {
            hook: hook.into(),
            hosts: BTreeSet::from([host.into()]),
            route: route.clone(),
            items: vec![(id.clone(), d.clone())],
        };
        let result = tokio::time::timeout(Duration::from_secs(8), attempt(&db, &p, &job))
            .await
            .unwrap()?
            .unwrap();
        assert_eq!(result.code, code);
    }
    service.await.unwrap();
    // Two token calls and two receiver calls reuse their own clients.
    // The certificate-only profile on the same host gets a separate pool.
    assert_eq!(p.runtime.clients.report(), json!({"built":3,"hits":2}));
    for op in [
        "webhook_workspace",
        "delivery_history",
        "audit",
        "deliveries",
    ] {
        let view = a.run(json!({"op":op}))?.to_string();
        for secret in ["demo+ space", "synthetic-grant", "PRIVATE KEY", "test:a"] {
            assert!(!view.contains(secret))
        }
    }
    Ok(())
}
#[test]
fn rejects_insecure_or_incomplete_credential_profiles() {
    let valid = json!({"url":"https://receiver.example.com/events","auth":"oauth2","token_url":"https://issuer.example.com/token","secret_ref":"TEST","tables":["d.t"],"methods":["POST"]});
    let secret = json!({"client_id":"example","client_secret":"synthetic"}).to_string();
    for (key, value) in [
        ("token_url", json!("http://issuer.example.com/token")),
        ("token_url", json!("https://127.0.0.1/token")),
        ("token_url", json!("https://issuer.example.com/token?k=v")),
        ("mutual_tls", json!(true)),
        ("scope", json!("bad\nscope")),
        ("auth", json!("bearer")),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        assert!(
            Registry::default()
                .load(&json!([bad]).to_string(), |_| Some(secret.clone()))
                .is_err()
        );
    }
    assert!(
        Registry::default()
            .load(&json!([valid]).to_string(), |_| Some("invalid".into()))
            .is_err()
    );
}

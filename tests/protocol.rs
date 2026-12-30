#![cfg(feature = "network")]
use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
use pulsedb::{
    Database, demo,
    net::{Client, provider},
};
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value as V, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    process::Command,
    time::timeout,
};

type R<T> = Result<T, Box<dyn std::error::Error>>;
fn binary() -> std::path::PathBuf {
    std::env::var_os("PULSE_TEST_SERVER")
        .map(Into::into)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_pulsedb").into())
}
fn server() -> Command {
    let mut c = Command::new(binary());
    c.env_clear().env("PATH", "");
    for key in [
        "SystemRoot",
        "TMP",
        "TEMP",
        "TMPDIR",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            c.env(key, value);
        }
    }
    c
}
const PW: &str = "only-for-local-tests";
const KEY: &str = "local-synthetic-key-for-test-receiver-000";
fn args(t: &str, v: V) -> CallToolRequestParams {
    CallToolRequestParams::new(t.to_owned()).with_arguments(v.as_object().unwrap().clone())
}
fn body(r: &rmcp::model::CallToolResult) -> V {
    let value: V = serde_json::from_str(&r.content[0].raw.as_text().unwrap().text).unwrap();
    assert_eq!(r.is_error.unwrap_or(false), value.get("error").is_some());
    value
}
#[tokio::test]
async fn stable_native_identity_survives_restart_and_rejects_mismatched_keys() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    drop(Database::create(&dir, PW)?);
    let cert_path = tmp.path().join("identity.der");
    let key_path = tmp.path().join("private.der");
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
    let pinned = identity.cert.der().to_vec();
    std::fs::write(&cert_path, &pinned)?;
    std::fs::write(&key_path, identity.signing_key.serialize_der())?;
    let launch = || {
        server()
            .arg("serve")
            .arg(&dir)
            .env("PULSE_TLS_CERT_DER", &cert_path)
            .env("PULSE_TLS_KEY_DER", &key_path)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()
    };
    for _ in 0..2 {
        let mut child = launch()?;
        let line = timeout(
            Duration::from_secs(30),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?;
        let ready: V = serde_json::from_str(&line)?;
        assert_eq!(std::fs::read(dir.join("server.der"))?, pinned);
        let mut client = Client::connect(
            ready["native"].as_str().unwrap().parse()?,
            pinned.clone(),
            "admin",
            PW,
        )
        .await?;
        client.run(json!({"op":"list"})).await?;
        client
            .sql("create database if not exists pages", V::Null)
            .await?;
        client
            .sql(
                "create table if not exists pages.x(id int primary key)",
                V::Null,
            )
            .await?;
        client
            .sql("upsert into pages.x(id) values(1),(2),(3)", V::Null)
            .await?;
        let mut reads = pulsedb::net::ReadChannel::connect(
            ready["native"].as_str().unwrap().parse()?,
            pinned.clone(),
            "admin",
            PW,
        )
        .await?;
        let replies = reads
            .run(vec![
                json!({"op":"select","table":"pages.x"}),
                json!({"op":"delete","table":"pages.x"}),
                json!({"op":"describe","table":"pages.x"}),
            ])
            .await?;
        assert_eq!(replies[0]["ok"].as_array().unwrap().len(), 3);
        assert!(replies[1]["error"].is_string());
        assert!(replies[2].get("ok").is_some());
        drop(reads);
        let pool = pulsedb::net::Pool::new(
            ready["native"].as_str().unwrap().parse()?,
            pinned.clone(),
            "admin",
            PW,
            1,
        )?;
        assert!(pool.sql("begin", V::Null).await.is_err());
        let mut pages = pool.stream("select id from pages.x", V::Null, 2).await?;
        assert_eq!(pages.next_page().await?.unwrap().len(), 2);
        assert!(
            timeout(
                Duration::from_millis(30),
                pool.sql("select id from pages.x", V::Null)
            )
            .await
            .is_err()
        );
        assert_eq!(pages.next_page().await?.unwrap().len(), 1);
        assert!(pages.next_page().await?.is_none());
        let mut pages = pool.stream("select id from pages.x", V::Null, 1).await?;
        pages.next_page().await?;
        pages.finish().await?;
        assert_eq!(
            pool.sql("select id from pages.x", V::Null)
                .await?
                .as_array()
                .unwrap()
                .len(),
            3
        );
        child.kill().await?;
    }
    let wrong = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
    std::fs::write(&key_path, wrong.signing_key.serialize_der())?;
    assert!(
        !timeout(Duration::from_secs(15), launch()?.wait())
            .await??
            .success()
    );
    assert_eq!(std::fs::read(dir.join("server.der"))?, pinned);
    Ok(())
}
fn fixture(path: &Path) -> R<()> {
    let db = Database::create(path, PW)?;
    let mut admin = db.login("admin", PW)?;
    demo::seed(&mut admin)?;
    for (user, level, ai) in [("reader", "r", false), ("agent", "rw", true)] {
        admin.run(json!({"op":"user","user":user,"ai":ai,"password":PW}))?;
        admin.run(json!({"op":"grant","user":user,"level":level,"scope":"retail.*"}))?;
    }
    admin.sql("grant rw on retail.products to 'reader'", V::Null)?;
    Ok(())
}
#[tokio::test]
async fn stdio() -> R<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let mut cmd = server();
    cmd.arg("stdio")
        .arg(dir)
        .env("PULSE_USER", "reader")
        .env("PULSE_PASSWORD", PW)
        .kill_on_drop(true);
    let client = timeout(
        Duration::from_secs(30),
        ().serve(TokioChildProcess::new(cmd)?),
    )
    .await??;
    let tools = client.list_all_tools().await?;
    assert!(tools.len() >= 8);
    let result = body(
        &client
            .call_tool(args(
                "get_record",
                json!({"table":"retail.products","id":42}),
            ))
            .await?,
    );
    assert_eq!(result["ok"]["name"], "Atlas");
    let denial = body(
        &client
            .call_tool(args(
                "preview_delete",
                json!({"table":"retail.customers","id":1}),
            ))
            .await?,
    );
    assert_eq!(denial["error"], "DENIED");
    println!(
        "stdio tools={} product={} denial={}",
        tools.len(),
        result,
        denial
    );
    client.cancel().await?;
    Ok(())
}
#[tokio::test]
async fn retail_server() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let receiver = listener.local_addr()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let receiver_app = Router::new().route(
        "/events",
        post(move |h: HeaderMap, b: Bytes| async move {
            assert!(pulsedb::verify_signature(
                KEY.as_bytes(),
                h["x-pulsedb-timestamp"].to_str().unwrap(),
                h["idempotency-key"].to_str().unwrap(),
                &b,
                h["x-pulsedb-signature"].to_str().unwrap()
            ));
            tx.send(serde_json::from_slice::<V>(&b).unwrap())
                .await
                .unwrap();
            "accepted"
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, receiver_app).await.unwrap() });
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .env("PULSE_FIXTURE_ADDR", receiver.to_string())
        .env("PULSE_HOOK_KEY", KEY)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let ready = timeout(
        Duration::from_secs(20),
        BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next_line(),
    )
    .await??
    .ok_or("no readiness")?;
    let ready: V = serde_json::from_str(&ready)?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut admin = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut reader = Client::connect(addr, cert, "reader", PW).await?;
    let cli = binary().with_file_name(format!("pulsedb-cli{}", std::env::consts::EXE_SUFFIX));
    let cli_out = Command::new(cli)
        .current_dir(tmp.path())
        .env("PATH", "")
        .env("PULSE_USER", "reader")
        .env("PULSE_PASSWORD", PW)
        .args([addr.to_string().as_str()])
        .arg(dir.join("server.der"))
        .arg("SELECT Name FROM retail.products WHERE id=42")
        .output()
        .await?;
    assert!(cli_out.status.success(), "CLI failed {:?}", cli_out.stderr);
    assert_eq!(
        serde_json::from_slice::<V>(&cli_out.stdout)?,
        json!([{"name":"Atlas"}])
    );
    reader
        .sql(
            "UPDATE retail.products SET sellprice=19.99 WHERE id=42",
            V::Null,
        )
        .await?;
    assert!(
        reader
            .sql("UPDATE retail.customers SET name='x' WHERE id=1", V::Null)
            .await
            .is_err()
    );
    admin.sql(demo::HOOK, V::Null).await?;
    admin.sql("begin", V::Null).await?;
    let insert =
        "INSERT INTO Retail.Products (Id,Name,PurchasePrice) VALUES (@id,'Samsung Monitor',@p)";
    admin.sql(insert, json!({"p":149.99,"id":80})).await?;
    admin.sql("rollback", V::Null).await?;
    admin.sql(insert, json!({"p":200,"id":81})).await?;
    admin.sql(insert, json!({"p":149.99,"id":82})).await?;
    let delivery = timeout(Duration::from_secs(10), rx.recv())
        .await?
        .ok_or("no webhook")?;
    assert_eq!(delivery["current"]["id"], 82);
    timeout(Duration::from_secs(5), async {
        loop {
            let d = admin.run(json!({"op":"deliveries"})).await.unwrap();
            let m = d.as_object().unwrap();
            assert_eq!(m.len(), 1);
            if m.values().next().unwrap()["status"] == "delivered" {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(rx.try_recv().is_err());
    let http = format!("http://{}", ready["http"].as_str().unwrap());
    let web = reqwest::Client::builder().no_proxy().build()?;
    #[cfg(feature = "ui")]
    assert!(
        web.get(&http)
            .send()
            .await?
            .text()
            .await?
            .contains("PulseDB")
    );
    let auth: V = web
        .post(format!("{http}/login"))
        .json(&json!({"user":"agent","password":PW}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let token = auth["token"].as_str().unwrap();
    let conf =
        StreamableHttpClientTransportConfig::with_uri(format!("{http}/mcp")).auth_header(token);
    let client = timeout(
        Duration::from_secs(10),
        ().serve(StreamableHttpClientTransport::from_config(conf)),
    )
    .await??;
    assert!(Database::open(&dir).is_err());
    let root = json!({"table":"retail.customers","id":1});
    let counts = json!({
        "retail.customers": 1, "retail.customeraddresses": 1, "retail.orders": 2,
        "retail.payments": 2, "retail.orderitems": 3
    });
    for (tool, q) in [
        ("list_tables", json!({})),
        ("describe_table", json!({"table":"retail.orders"})),
        ("get_record", json!({"table":"retail.products","id":42})),
        ("get_record_tree", root.clone()),
    ] {
        let result = body(&client.call_tool(args(tool, q)).await?);
        assert!(result.get("ok").is_some(), "{result}");
        if tool == "get_record_tree" {
            assert_eq!(result["ok"]["counts"], counts);
        }
        println!("{tool} {result}");
    }
    let read = body(
        &client
            .call_tool(args(
                "execute_readonly_sql",
                json!({
                    "sql":"select attachment from retail.orders where id=@id","params":{"id":11}
                }),
            ))
            .await?,
    );
    assert_eq!(read["ok"][0]["attachment"], "AP8=");
    let rejected = body(
        &client
            .call_tool(args(
                "execute_readonly_sql",
                json!({
                    "sql":"delete from retail.customers where id=1"
                }),
            ))
            .await?,
    );
    assert!(rejected.get("error").is_some());
    // Stateless tool requests share the authenticated login. No literal, bound
    // parameter, selected value or rejected statement may reach the inspector.
    let feed = admin.run(json!({"op":"sessions","orbit":true})).await?;
    let logins = feed["sessions"].as_array().unwrap();
    assert_eq!(logins.len(), 1);
    assert_eq!(logins[0]["user"], "agent");
    let session = &logins[0]["id"];
    let orbit = json!({"op":"sessions","orbit":true,"session":session});
    let history = admin.run(orbit.clone()).await?;
    assert_eq!(history["events"][0]["state"], "failed");
    assert_eq!(history["events"][0]["sql"], V::Null);
    assert_eq!(history["events"][1]["rows"], 1);
    assert!(!history.to_string().contains("AP8="));
    assert!(!history.to_string().contains("@id"));
    let statement = "select count(*) as n, count(c.id) as hits from retail.orders o left join retail.customers c on o.customerid = c.id where o.status <> 'secret-string' and c.id is not null";
    let activity = body(
        &client
            .call_tool(args("execute_readonly_sql", json!({"sql":statement})))
            .await?,
    );
    assert!(activity.get("ok").is_some(), "{activity}");
    let history = admin.run(orbit.clone()).await?;
    let select = &history["events"][0];
    assert!(!history.to_string().contains("secret-string"));
    assert!(select["sql"].as_str().unwrap().ends_with("is not null"));
    assert_eq!(select["total"], activity["ok"][0]["n"]);
    assert_eq!(select["sources"][1]["matches"], activity["ok"][0]["hits"]);
    assert_eq!(select["sources"][1]["on"], json!(["o.customerid", "c.id"]));
    assert_eq!(select["sources"][1]["left"], true);
    let mut same = orbit;
    same["revision"] = history["revision"].clone();
    assert!(admin.run(same).await?.get("events").is_none());
    let preview = body(
        &client
            .call_tool(args("preview_delete", root.clone()))
            .await?,
    );
    assert_eq!(preview["ok"]["counts"], counts);
    let plan = body(&client.call_tool(args("submit_delete", root)).await?);
    assert_eq!(plan["ok"]["fingerprint"], preview["ok"]["fingerprint"]);
    let id = plan["ok"]["plan"].as_str().ok_or("plan")?;
    admin.run(json!({"op":"approve","plan":id})).await?;
    let result = body(
        &client
            .call_tool(args("execute_approved_delete", json!({"plan":id})))
            .await?,
    );
    assert_eq!(result["ok"]["deleted"], 9);
    assert_eq!(result["ok"]["counts"], counts);
    client.cancel().await?;
    child.kill().await?;
    task.abort();
    let db = Database::open(&dir)?;
    let mut s = db.login("reader", PW)?;
    assert_eq!(
        s.sql("select * from retail.customers", V::Null)?[0]["id"],
        2
    );
    assert_eq!(
        s.sql("select * from retail.products where id=42", V::Null)?[0]["sellprice"],
        json!(19.99)
    );
    assert!(
        s.sql("delete from retail.customers where id=2", V::Null)
            .is_err()
    );
    let mut a = db.login("admin", PW)?;
    assert_eq!(
        a.run(json!({"op":"hooks"}))?["affordablesamsung"]["enabled"],
        true
    );
    assert_eq!(
        a.run(json!({"op":"deliveries"}))?[delivery["deliveryId"].as_str().unwrap()]["status"],
        "delivered"
    );
    assert_eq!(a.integrity()?["rows"], 9);
    assert_eq!(db.stats()?["pending"], 0);
    for (table, deleted, surviving) in [
        ("customers", vec![1], vec![2]),
        ("orders", vec![11, 12], vec![13]),
        ("orderitems", vec![101, 102, 103], vec![104]),
        ("payments", vec![301, 302], vec![]),
        ("customeraddresses", vec![401], vec![]),
    ] {
        let table = format!("retail.{table}");
        let mut keys = s
            .sql(&format!("select id from {table}"), V::Null)?
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, surviving);
        let events = s.run(json!({"op":"changes","table":table}))?;
        let mut deleted_keys = events
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["operation"] == "DELETE")
            .map(|e| e["key"].as_i64().unwrap())
            .collect::<Vec<_>>();
        deleted_keys.sort();
        assert_eq!(deleted_keys, deleted);
    }
    println!("recovered {} deleted=9 signed_deliveries=1", db.stats()?);
    Ok(())
}
#[tokio::test]
async fn retry_survives_restart() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    {
        let db = Database::open(&dir)?;
        let mut admin = db.login("admin", PW)?;
        admin.sql(demo::HOOK, V::Null)?;
        admin.sql(
            "INSERT INTO retail.products(id,name,purchaseprice) VALUES (99,'Samsung Test',99.98)",
            V::Null,
        )?;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let receiver = listener.local_addr()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let receiver_app = Router::new().route(
        "/events",
        post(move |h: HeaderMap, b: Bytes| async move {
            let stamp = h["x-pulsedb-timestamp"].to_str().unwrap();
            let id = h["idempotency-key"].to_str().unwrap();
            let sig = h["x-pulsedb-signature"].to_str().unwrap();
            let attempt = h["x-pulsedb-delivery-attempt"].to_str().unwrap();
            assert!(pulsedb::verify_signature(
                KEY.as_bytes(),
                stamp,
                id,
                &b,
                sig
            ));
            assert!(!pulsedb::verify_signature(
                KEY.as_bytes(),
                stamp,
                id,
                b"altered",
                sig
            ));
            tx.send((id.to_string(), b)).await.unwrap();
            if attempt == "1" {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            } else {
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, receiver_app).await.unwrap() });
    let mut first = None;
    for attempt in 1..=2 {
        let mut child = server()
            .current_dir(tmp.path())
            .arg("serve")
            .arg(&dir)
            .env("PULSE_FIXTURE_ADDR", receiver.to_string())
            .env("PULSE_HOOK_KEY", KEY)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let line = timeout(
            Duration::from_secs(30),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?;
        let ready: V = serde_json::from_str(&line)?;
        let mut client = Client::connect(
            ready["native"].as_str().unwrap().parse()?,
            std::fs::read(dir.join("server.der"))?,
            "admin",
            PW,
        )
        .await?;
        let msg = timeout(Duration::from_secs(15), rx.recv())
            .await?
            .ok_or("no webhook")?;
        if let Some(prev) = &first {
            assert_eq!(prev, &msg)
        } else {
            first = Some(msg.clone())
        }
        timeout(Duration::from_secs(10), async {
            loop {
                let d = client.run(json!({"op":"deliveries"})).await.unwrap();
                let status = &d[&msg.0];
                if status["attempts"] == attempt {
                    assert_eq!(
                        status["status"],
                        if attempt == 1 { "pending" } else { "delivered" }
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        child.kill().await?;
    }
    task.abort();
    assert_eq!(Database::open(&dir)?.stats()?["pending"], 0);
    Ok(())
}
#[tokio::test]
async fn server_adaptive_group_size_respects_explicit_limits_and_fixed_waits() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    drop(Database::create(&dir, PW)?);
    for (adaptive, wait, limit, expected) in [
        ("0", "0", None, 32),
        ("1", "0", None, if cfg!(windows) { 64 } else { 32 }),
        ("1", "100", None, 32),
        ("1", "0", Some("8"), 8),
    ] {
        let mut cmd = server();
        if let Some(max) = limit {
            cmd.env("PULSE_GROUP_MAX", max);
        }
        let mut child = cmd
            .arg("serve")
            .arg(&dir)
            .env("PULSE_GROUP_ADAPTIVE", adaptive)
            .env("PULSE_GROUP_WAIT_US", wait)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let line = timeout(
            Duration::from_secs(30),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?;
        let ready: V = serde_json::from_str(&line)?;
        let addr = ready["native"].as_str().unwrap().parse()?;
        let cert = std::fs::read(dir.join("server.der"))?;
        let mut admin = Client::connect(addr, cert, "admin", PW).await?;
        let stats = admin.run(json!({"op":"write_stats"})).await?;
        assert_eq!(stats["options"]["max_group"], expected);
        child.kill().await?;
    }
    Ok(())
}

#[tokio::test]
async fn wire_storage_limits_and_cleanup_rights() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let db = Database::create(&dir, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.t (id int primary key)", V::Null)?;
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    drop((s, db));
    for (variable, key) in [
        ("PULSE_TEMP_BYTES", "temp"),
        ("PULSE_METADATA_BYTES", "metadata"),
    ] {
        let mut child = server()
            .arg("serve")
            .arg(&dir)
            .env(variable, "0")
            .env("PULSE_DIRTY_BYTES", "0")
            .env("PULSE_MAINTENANCE_DIR", tmp.path())
            .env("PULSE_MAINTENANCE_WAIT_MS", "0")
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let line = timeout(
            Duration::from_secs(30),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?;
        let ready: V = serde_json::from_str(&line)?;
        let addr = ready["native"].as_str().unwrap().parse()?;
        let cert = std::fs::read(dir.join("server.der"))?;
        let mut admin = Client::connect(addr, cert.clone(), "admin", PW).await?;
        let mut reader = Client::connect(addr, cert, "reader", PW).await?;
        assert!(matches!(
            reader.run(json!({"op":"reclaim","apply":true})).await,
            Err(pulsedb::Error::Denied)
        ));
        let held = std::fs::File::options()
            .read(true)
            .write(true)
            .open(tmp.path().join("pulse-maintenance.lock"))?;
        held.try_lock()?;
        for op in ["reclaim", "checkpoint"] {
            assert!(matches!(
                admin.run(json!({"op":op})).await,
                Err(pulsedb::Error::MaintenanceBusy)
            ));
        }
        // A concurrent server spawn can briefly inherit the open file
        // description on Unix. Explicitly unlock before the zero-wait probe.
        held.unlock()?;
        drop(held);
        assert_eq!(admin.run(json!({"op":"reclaim"})).await?["applied"], false);
        let result = admin
            .run(json!({"op":"insert","table":"d.t","row":{"id":1}}))
            .await;
        assert!(matches!(
            (key, result),
            ("temp", Err(pulsedb::Error::TempLimit))
                | ("metadata", Err(pulsedb::Error::MetadataLimit))
        ));
        let stats = admin.run(json!({"op":"write_stats"})).await?;
        assert_eq!(stats["pages"][key]["limit_bytes"], 0);
        assert_eq!(stats["maintenance"]["timeouts"], 2);
        assert_eq!(stats["maintenance"]["attempts"], 3);
        assert_eq!(stats["pages"][key]["rejected"], 1);
        child.kill().await?;
    }
    assert_eq!(Database::open(dir)?.stats()?["rows"], 0);
    Ok(())
}
#[tokio::test]
async fn scoped_procedure_revocation_and_login_limits() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .env("PULSE_GROUP_MAX", "8")
        .env("PULSE_GROUP_BYTES", "65536")
        .env("PULSE_GROUP_WAIT_US", "0")
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = timeout(
        Duration::from_secs(30),
        BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next_line(),
    )
    .await??
    .ok_or("no readiness")?;
    let ready: V = serde_json::from_str(&line)?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut admin = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut reader = Client::connect(addr, cert.clone(), "reader", PW).await?;
    let http = format!("http://{}", ready["http"].as_str().unwrap());
    let web = reqwest::Client::builder().no_proxy().build()?;
    let authenticate = |pw: &str| {
        web.post(format!("{http}/login"))
            .json(&json!({"user":"reader","password":pw}))
    };
    let auth: V = authenticate(PW)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let request = || {
        web.post(format!("{http}/api"))
            .bearer_auth(auth["token"].as_str().unwrap())
            .json(&json!({"op":"call","name":"retail.fetch","args":[42]}))
    };
    admin.sql("create procedure retail.fetch(@k) as begin select id,name from retail.products where id=@k; end",V::Null).await?;
    assert_eq!(
        request().send().await?.json::<V>().await?["error"],
        "DENIED"
    );
    admin
        .sql("grant execute on procedure retail.fetch to reader", V::Null)
        .await?;
    assert_eq!(
        reader
            .sql("call retail.fetch(@key)", json!({"key":42}))
            .await?[0]["name"],
        "Atlas"
    );
    assert_eq!(
        request().send().await?.json::<V>().await?["ok"][0]["id"],
        42
    );
    let mut sizing = pulsedb::WritePipeline::default();
    let mut items =
        vec![json!({"op":"update","table":"retail.products","id":42,"row":{"name":"Atlas"}}); 6];
    items[1]["table"] = json!("retail.customers");
    let result = reader.write_ready(&mut sizing, &items).await?;
    assert_eq!(result.len(), 4);
    assert_eq!(result[1]["error"], "DENIED");
    assert_eq!(sizing.limit(), 2);
    admin
        .sql("alter user reader revoke sessions", V::Null)
        .await?;
    assert_eq!(
        request().send().await?.json::<V>().await?["error"],
        "DENIED"
    );
    assert!(matches!(
        reader.sql("call retail.fetch(42)", V::Null).await,
        Err(pulsedb::Error::Denied)
    ));
    assert_eq!(authenticate(&"x".repeat(5000)).send().await?.status(), 413);
    let marker = "synthetic-wrong-password";
    for _ in 0..4 {
        let response = authenticate(marker).send().await?;
        assert_eq!(response.status(), 401);
        assert!(!response.text().await?.contains(marker));
    }
    assert!(matches!(
        Client::connect(addr, cert.clone(), "READER", marker).await,
        Err(pulsedb::Error::Denied)
    ));
    assert_eq!(authenticate(PW).send().await?.status(), 401);
    assert!(matches!(
        Client::connect(addr, cert, "reader", PW).await,
        Err(pulsedb::Error::Denied)
    ));
    let audit = admin.run(json!({"op":"audit"})).await?;
    assert!(!audit.to_string().contains(marker));
    assert!(!audit.to_string().contains(PW));
    child.kill().await?;
    let db = Database::open(&dir)?;
    assert_eq!(
        db.login("reader", PW)?
            .sql("call retail.fetch(42)", V::Null)?[0]["id"],
        42
    );
    Ok(())
}
#[tokio::test]
async fn wire_reports_writes_and_expired_consumers() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .env("PULSE_GROUP_MAX", "8")
        .env("PULSE_GROUP_BYTES", "65536")
        .env("PULSE_GROUP_WAIT_US", "0")
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = timeout(
        Duration::from_secs(30),
        BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next_line(),
    )
    .await??
    .ok_or("no readiness")?;
    let ready: V = serde_json::from_str(&line)?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut admin = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut reader = Client::connect(addr, cert, "reader", PW).await?;
    let stats = json!({"op":"write_stats"});
    assert!(matches!(
        reader.run(stats.clone()).await,
        Err(pulsedb::Error::Denied)
    ));
    let poll = json!({"op":"changes","table":"retail.products","consumer":"catalog"});
    let first = reader.run(poll.clone()).await?;
    let event = &first[0]["eventId"];
    reader.run(json!({"op":"ack_changes","table":"retail.products","consumer":"catalog","cursor":event})).await?;
    admin
        .run(json!({"op":"retain_changes","max_events":1,"expire_slow":true}))
        .await?;
    for id in 50..53 {
        reader
            .run(json!({"op":"insert","table":"retail.products","row":{"id":id}}))
            .await?;
    }
    assert!(matches!(
        reader.run(poll).await,
        Err(pulsedb::Error::CursorExpired)
    ));
    let profile = admin.run(stats).await?;
    assert_eq!(profile["options"]["max_group"], 8);
    assert_eq!(profile["writes"]["frames"], 4);
    assert_eq!(profile["writes"]["groups"], 4);
    assert_eq!(profile["writes"]["waits"], 0);
    assert_eq!(profile["peak_queue"], 1);
    assert_eq!(profile["queue_depth"], 0);
    assert_eq!(profile["halted"], false);
    let pipeline = json!({"op":"write_pipeline","commands":[
        {"op":"insert","table":"retail.products","row":{"id":54}},
        {"op":"insert","table":"retail.customers","row":{"id":100}},
        {"op":"update","table":"retail.products","id":54,"row":{"name":"Ready"}}]});
    assert_eq!(
        reader.run(pipeline).await?,
        json!([{"ok":{"id":54}},{"error":"DENIED"},{"ok":{"id":54}}])
    );
    let writes = admin.run(json!({"op":"write_stats"})).await?;
    assert_eq!(writes["writes"]["frames"], 6);
    assert_eq!(writes["writes"]["groups"], 5);
    let checkpoint = json!({"op":"checkpoint"});
    assert!(matches!(
        reader.run(checkpoint.clone()).await,
        Err(pulsedb::Error::Denied)
    ));
    admin.sql("begin", V::Null).await?;
    assert!(admin.run(checkpoint.clone()).await.is_err());
    admin.sql("rollback", V::Null).await?;
    let seq = admin.run(checkpoint).await?["seq"].as_u64().unwrap();
    assert!(dir.join(format!("gen-{seq:020}.active")).exists());
    reader
        .run(json!({"op":"insert","table":"retail.products","row":{"id":53}}))
        .await?;
    child.kill().await?;
    let db = Database::inspect(&dir)?;
    assert_eq!(db.stats()?["seq"], seq + 1);
    assert_eq!(db.stats()?["events"], 1);
    Ok(())
}

#[tokio::test]
async fn wire_history_rejects_an_expired_retry() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = timeout(
        Duration::from_secs(30),
        BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next_line(),
    )
    .await??
    .ok_or("no readiness")?;
    let ready: V = serde_json::from_str(&line)?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut admin = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut reader = Client::connect(addr, cert, "reader", PW).await?;
    let policy = json!({"op":"retain_history","max_audit":2,"max_delivered":2,"max_dead_letters":2,
        "max_plans":2,"max_receipts":1,"max_events":4,"max_terminal_bytes":4096,
        "accept_expiry":true,"expire_dead_letters":true,"expire_slow":true});
    assert!(matches!(
        reader.run(policy.clone()).await,
        Err(pulsedb::Error::Denied)
    ));
    admin.run(policy).await?;
    let win = reader.run(json!({"op":"operation_window"})).await?;
    let cmd = |id| {
        json!({"op":"insert","table":"retail.products","row":{"id":id},
                    "operation_id":format!("item-{id}"),"operation_seq":win["seq"]})
    };
    reader.run(cmd(54)).await?;
    reader.run(cmd(55)).await?;
    admin.run(json!({"op":"checkpoint"})).await?;
    assert!(matches!(
        reader.run(cmd(54)).await,
        Err(pulsedb::Error::ReceiptExpired)
    ));
    reader.run(cmd(55)).await?;
    child.kill().await?;
    let db = Database::inspect(&dir)?;
    assert_eq!(
        db.login("admin", PW)?.run(json!({"op":"history_stats"}))?["receipts"],
        1
    );
    Ok(())
}

#[tokio::test]
async fn authenticated_cancellation_releases_the_connection_and_transaction() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    {
        let db = Database::open(&dir)?;
        let mut s = db.login("admin", PW)?;
        s.sql(
            "create table retail.work(id int primary key, tag int)",
            V::Null,
        )?;
        let rows: Vec<_> = (0..990).map(|id| json!({"id":id,"tag":1})).collect();
        s.run(json!({"op":"insert_many","table":"retail.work","rows":rows}))?;
    }
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let ready: V = serde_json::from_str(
        &timeout(
            Duration::from_secs(20),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?,
    )?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut writer = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut control = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let mut other = Client::connect(addr, cert, "reader", PW).await?;
    assert!(matches!(
        other.run(json!({"op":"sessions"})).await,
        Err(pulsedb::Error::Denied)
    ));
    let sql = "select count(*) as n from retail.work a join retail.work b on a.tag=b.tag";
    let query = json!({"op":"sql","sql":sql,"statement_timeout_ms":1});
    assert!(matches!(
        writer.run(query).await,
        Err(pulsedb::Error::Cancelled)
    ));
    for admin_command in [false, true] {
        writer.sql("begin", V::Null).await?;
        writer
            .sql("insert into retail.work(id,tag) values(999,2)", V::Null)
            .await?;
        let id = "cancel-at-the-right-principal";
        let waiter = tokio::spawn(async move {
            let result = writer
                .run(if admin_command {
                    json!({"op":"sql","sql":sql})
                } else {
                    json!({"op":"sql","sql":sql,"statement_id":id})
                })
                .await;
            (result, writer)
        });
        timeout(Duration::from_secs(5), async {
        loop {
            let report = control.run(json!({"op":"sessions"})).await?;
            let sessions = report["sessions"].as_array().unwrap();
            assert_eq!(sessions.len(), 3);
            let target = sessions
                .iter()
                .find(|r| r["transaction_ms"].is_number())
                .unwrap();
            assert_eq!(target["source"], "Native TLS");
            if target["requests"][0]["sql"]
                .as_str()
                .is_none_or(|sql| !sql.contains("retail.work a join retail.work"))
            {
                assert!(!waiter.is_finished(), "did not observe running SQL");
                tokio::task::yield_now().await;
                continue;
            }
            assert!(!other.cancel_statement(id).await?);
            let kill=json!({"op":"kill_query","session":target["id"],"query":target["requests"][0]["id"]});
            assert!(other.run(kill.clone()).await.is_err());
            let cancelled = if admin_command {
                control.run(kill).await?["cancelled"] == true
            } else {
                control.cancel_statement(id).await?
            };
            if cancelled {
                break;
            }
            assert!(
                !waiter.is_finished(),
                "statement completed without cancellation"
            );
            tokio::task::yield_now().await;
        }
        pulsedb::Result::Ok(())
    })
    .await??;
        let (result, returned) = timeout(Duration::from_secs(5), waiter).await??;
        writer = returned;
        assert!(matches!(result, Err(pulsedb::Error::Cancelled)));
        assert!(!control.cancel_statement(id).await?);
        let report = control.run(json!({"op":"sessions"})).await?;
        assert!(
            report["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["requests"] == json!([]) && r["transaction_ms"].is_null())
        );
        assert!(writer.sql("commit", V::Null).await.is_err());
        assert_eq!(
            writer
                .sql("select count(*) as n from retail.work", V::Null)
                .await?,
            json!([{"n":990}])
        );
        assert_eq!(
            control.run(json!({"op":"write_stats"})).await?["snapshots"]["transactions"],
            0
        );
    }
    let report = control.run(json!({"op":"sessions"})).await?;
    let reader = report["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["user"] == "reader")
        .unwrap();
    assert_eq!(
        control
            .run(json!({"op":"disconnect_session","session":reader["id"]}))
            .await?["disconnected"],
        true
    );
    assert!(
        timeout(Duration::from_secs(3), other.run(json!({"op":"list"})))
            .await?
            .is_err()
    );
    child.kill().await?;
    Ok(())
}

#[test]
fn session_activity_is_local_redacted_and_revocable() -> R<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let db = Database::open(&dir)?;
    let mut admin = db.login("admin", PW)?;
    let mut reader = db.login("reader", PW)?;
    let mut agent = db.login("admin", PW)?.as_agent();
    for session in [&mut agent, &mut reader] {
        assert!(matches!(
            session.run(json!({"op":"sessions","orbit":true,"session":1})),
            Err(pulsedb::Error::Denied)
        ));
    }
    assert!(matches!(
        agent.run(json!({"op":"sessions"})),
        Err(pulsedb::Error::Denied)
    ));
    drop(agent);
    let mut victim = db.login("reader", PW)?;
    let report = admin.run(json!({"op":"sessions"}))?;
    let id = report["sessions"][2]["id"].clone();
    assert!(id.is_number());
    let close = json!({"op":"disconnect_session","session":id});
    assert!(reader.run(close.clone()).is_err());
    assert!(
        admin
            .run(json!({"op":"disconnect_session","session":report["sessions"][0]["id"]}))
            .is_err()
    );
    assert_eq!(admin.run(close)?["disconnected"], true);
    assert!(victim.run(json!({"op":"list"})).is_err());
    reader.sql("use retail", V::Null)?;
    reader.sql(
        "select id from retail.customers where name='secret''s value' and id=978321",
        V::Null,
    )?;
    let report = admin.run(json!({"op":"sessions"}))?;
    let rows = report["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["self"], true);
    assert_eq!(rows[1]["database"], "retail");
    assert_eq!(
        rows[1]["last_query"]["sql"],
        "select id from retail.customers where name = ? and id = ?"
    );
    reader.prepare(
        "find",
        "select id from retail.customers where name=@sensitive",
    )?;
    reader.execute_prepared("find", json!({"sensitive":"private value"}))?;
    reader.run(json!({"op":"list"}))?;
    let report = admin.run(json!({"op":"sessions"}))?;
    assert_eq!(
        report["sessions"][1]["last_query"]["sql"],
        "select id from retail.customers where name = ?"
    );
    assert!(!report.to_string().contains("private value"));
    admin.run(json!({"op":"revoke_sessions","user":"reader"}))?;
    assert_eq!(
        admin.run(json!({"op":"sessions"}))?["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn shutdown_drains_delivery_and_rejects_uncommitted_state() -> R<()> {
    use tokio::io::AsyncWriteExt;
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    fixture(&dir)?;
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let receiver = socket.local_addr()?;
    let (notify, mut accepted) = tokio::sync::mpsc::channel(2);
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = release.clone();
    let app = Router::new().route(
        "/events",
        post(move |h: HeaderMap, b: Bytes| {
            let release = release.clone();
            let notify = notify.clone();
            async move {
                let id = h["idempotency-key"].to_str().unwrap();
                assert!(pulsedb::verify_signature(
                    KEY.as_bytes(),
                    h["x-pulsedb-timestamp"].to_str().unwrap(),
                    id,
                    &b,
                    h["x-pulsedb-signature"].to_str().unwrap()
                ));
                notify.send(id.to_owned()).await.unwrap();
                release.notified().await;
                "ok"
            }
        }),
    );
    let receiver_task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .kill_on_drop(true)
        .env("PULSE_SHUTDOWN_STDIN", "1")
        .env("PULSE_FIXTURE_ADDR", receiver.to_string())
        .env("PULSE_HOOK_KEY", KEY)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let ready: V = serde_json::from_str(
        &timeout(
            Duration::from_secs(20),
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .next_line(),
        )
        .await??
        .ok_or("no readiness")?,
    )?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut admin = Client::connect(addr, cert, "admin", PW).await?;
    admin.sql(demo::HOOK, V::Null).await?;
    admin.sql("insert into retail.products(id,name,purchaseprice) values(80,'Samsung',3),(81,'Samsung',4)",V::Null).await?;
    let id = timeout(Duration::from_secs(10), accepted.recv())
        .await?
        .ok_or("no delivery")?;
    admin.sql("begin", V::Null).await?;
    admin
        .sql(
            "insert into retail.products(id,name) values(82,'private')",
            V::Null,
        )
        .await?;
    // An unauthenticated peer may be stalled in a fragmented TLS handshake.
    let _idle = tokio::net::TcpStream::connect(addr).await?;
    child.stdin.take().unwrap().write_all(b"shutdown\n").await?;
    let mut log = BufReader::new(child.stderr.take().unwrap()).lines();
    let msg = timeout(Duration::from_secs(3), log.next_line())
        .await??
        .ok_or("no drain notice")?;
    assert!(msg.contains("Draining"), "{msg}");
    assert!(child.try_wait()?.is_none());
    signal.notify_one();
    assert!(
        timeout(Duration::from_secs(10), child.wait())
            .await??
            .success()
    );
    receiver_task.abort();
    assert!(accepted.try_recv().is_err());
    let db = Database::open(&dir)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.run(json!({"op":"deliveries"}))?[id]["status"],
        "delivered"
    );
    assert_eq!(db.stats()?["pending"], 1);
    assert!(
        s.run(json!({"op":"get","table":"retail.products","id":82}))?
            .is_null()
    );
    s.integrity()?;
    Ok(())
}

#[tokio::test]
async fn tenant_bound_service_over_native_http_and_mcp() -> R<()> {
    provider();
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    {
        let db = Database::create(&dir, PW)?;
        let mut a = db.login("admin", PW)?;
        a.sql("create database d", V::Null)?;
        a.sql(
            "create table d.people (id int primary key, org text not null, cost int)",
            V::Null,
        )?;
        a.run(json!({"op":"protect_table","table":"d.people","column":"org"}))?;
        a.sql(
            "insert into d.people(id,org,cost) values (1,'a',12),(2,'b',15)",
            V::Null,
        )?;
        a.checkpoint()?;
    }
    let mut child = server()
        .arg("serve")
        .arg(&dir)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = timeout(
        Duration::from_secs(30),
        BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next_line(),
    )
    .await??
    .ok_or("no readiness")?;
    let ready: V = serde_json::from_str(&line)?;
    let addr = ready["native"].as_str().unwrap().parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut a = Client::connect(addr, cert.clone(), "admin", PW).await?;
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3600;
    let issued=a.run(json!({"op":"issue_service_key","user":"reports","level":"r","table":"d.people","tenant":"a","expires":expires})).await?;
    let key = issued["api_key"].as_str().ok_or("no key")?;
    a.run(json!({"op":"set_columns","table":"d.people","user":"reports","read":["id"],"write":[]}))
        .await?;
    let mut r = Client::connect(addr, cert, "reports", key).await?;
    let http = format!("http://{}", ready["http"].as_str().unwrap());
    let web = reqwest::Client::builder().no_proxy().build()?;
    let login: V = web
        .post(format!("{http}/login"))
        .json(&json!({"user":"reports","password":key}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let token = login["token"].as_str().unwrap();
    let conf =
        StreamableHttpClientTransportConfig::with_uri(format!("{http}/mcp")).auth_header(token);
    let agent = timeout(
        Duration::from_secs(10),
        ().serve(StreamableHttpClientTransport::from_config(conf)),
    )
    .await??;
    let read = json!({"op":"select","table":"d.people","tenant":"b"});
    let request = || {
        web.post(format!("{http}/api"))
            .bearer_auth(token)
            .json(&read)
    };
    let expected = json!([{"id":1}]);
    assert_eq!(r.run(read.clone()).await?, expected);
    assert_eq!(request().send().await?.json::<V>().await?["ok"], expected);
    let sql = |query: &str| args("execute_readonly_sql", json!({"sql":query}));
    assert_eq!(
        body(&agent.call_tool(sql("select * from d.people")).await?)["ok"],
        expected
    );
    assert_eq!(
        body(
            &agent
                .call_tool(sql("select count(*) as n from d.people"))
                .await?
        )["ok"],
        json!([{"n":1}])
    );
    assert_eq!(
        body(
            &agent
                .call_tool(sql("select id from d.people where cost=12"))
                .await?
        )["error"],
        "DENIED"
    );
    a.run(json!({"op":"revoke_service_key","user":"reports"}))
        .await?;
    assert!(matches!(
        r.run(read.clone()).await,
        Err(pulsedb::Error::Denied)
    ));
    assert_eq!(
        request().send().await?.json::<V>().await?["error"],
        "DENIED"
    );
    assert_eq!(
        body(&agent.call_tool(sql("select * from d.people")).await?)["error"],
        "DENIED"
    );
    agent.cancel().await?;
    child.kill().await?;
    let db = Database::open(&dir)?;
    assert!(db.login("reports", key).is_err());
    let audit = db.login("admin", PW)?.run(json!({"op":"audit"}))?;
    assert!(!audit.to_string().contains(key));
    assert!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "select" && e["agent"] == true && e["outcome"] == "denied")
    );
    Ok(())
}

#[tokio::test]
async fn migration_timings_are_opt_in_and_ephemeral() -> R<()> {
    let tmp = tempfile::tempdir()?;
    let db = Database::create(tmp.path().join("store"), PW)?;
    let mut session = db.login("admin", PW)?;
    session.run(json!({"op":"user","user":"observer","password":PW}))?;
    let handle = |s| std::sync::Arc::new(std::sync::Mutex::new(s));
    let admin = handle(session);
    let mut command = json!({"op":"migrate","version":1,"name":"timed","statements":["create database timed"],"timings":true});
    assert!(matches!(
        pulsedb::net::dispatch(handle(db.login("observer", PW)?), command.clone()).await,
        Err(pulsedb::Error::Denied)
    ));
    let result = pulsedb::net::dispatch(admin.clone(), command.clone()).await?;
    assert_eq!(result["applied"], true);
    for field in ["queue", "run", "resume"] {
        assert!(result["timing_ns"][field].is_u64())
    }
    command["timings"] = json!(false);
    let replay = pulsedb::net::dispatch(admin, command).await?;
    assert_eq!(replay["applied"], false);
    assert!(replay.get("timing_ns").is_none());
    assert!(replay["migration"].get("timing_ns").is_none());
    Ok(())
}

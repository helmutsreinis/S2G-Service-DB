use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};
const PW: &str = "test-only-webhook-admin";
fn setup(dir: &std::path::Path) -> Result<Session> {
    let db = Database::create(dir, PW)?;
    let mut a = db.login("admin", PW)?;
    a.sql("create database shop", V::Null)?;
    a.sql(
        "create table shop.orders (id int primary key, city text, state text, meta json)",
        V::Null,
    )?;
    Ok(a)
}
fn config() -> V {
    json!({"table":"shop.orders","events":["INSERT","UPDATE","DELETE"],"groups":[],"fields":["id","state"],"template":null,
        "request":{"url":"fixture","auth":"hmac","secret_ref":"fixture","api_header":"","method":"PATCH","headers":{"X-Tenant":"demo"},"query":{"region":"north & east"},"timeout_ms":2500,"max_attempts":2,"delay_s":1}})
}
fn save(a: &mut Session, c: &V, rev: u64) -> Result<V> {
    a.run(json!({"op":"save_hook","name":"orders","revision":rev,"replace":rev>0,"config":c}))
}
fn insert(a: &mut Session, id: u64, city: &str) -> Result<V> {
    a.run(json!({"op":"insert","table":"shop.orders","row":{"id":id,"state":"new","city":city,"meta":{"shipping":{"region":"LV"}}}}))
}
fn queue(a: &mut Session) -> Result<Vec<V>> {
    Ok(a.run(json!({"op":"deliveries"}))?
        .as_object()
        .unwrap()
        .values()
        .cloned()
        .collect())
}
#[test]
fn filters_keep_typed_values_and_net_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut a = setup(&tmp.path().join("store"))?;
    let mut c = config();
    c["groups"] = json!([[{"source":"NEW","field":"city","op":"eq","value":"RĪGA","ignore_case":true},
        {"source":"NEW","field":"meta","path":"/shipping/region","op":"eq","value":"LV"}],
        [{"source":"OLD","field":"state","op":"eq","value":"new"},{"source":"NEW","field":"state","op":"suffix","value":"id"}]]);
    c["template"] = json!({"order":"{{NEW.id}}","from":"{{OLD.state}}","to":"{{NEW.state}}"});
    save(&mut a, &c, 0)?;
    a.sql("begin", V::Null)?;
    insert(&mut a, 1, "Rīga")?;
    a.sql("rollback", V::Null)?;
    insert(&mut a, 1, "RīgaX")?;
    assert!(queue(&mut a)?.is_empty());
    insert(&mut a, 2, "Rīga")?;
    a.sql("update shop.orders set state='paid' where id=1", V::Null)?;
    a.sql("update shop.orders set state='paid' where id=1", V::Null)?;
    let d = queue(&mut a)?;
    assert_eq!(d.len(), 2);
    assert!(
        d.iter()
            .any(|r| r["body"] == json!({"order":1,"from":"new","to":"paid"}))
    );
    assert!(
        d.iter()
            .any(|r| r["body"] == json!({"order":2,"from":null,"to":"new"}))
    );
    Ok(())
}
#[test]
fn preview_never_enqueues_and_edits_cannot_reroute_history() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let mut a = setup(&dir)?;
    insert(&mut a, 1, "LV")?;
    let mut c = config();
    let preview=a.run(json!({"op":"preview_hook","name":"orders","config":c,"revision":0,"event":"INSERT","sample":"aaaaaaaaaaaaaaaa"}))?;
    assert_eq!(preview["available"], false);
    assert_eq!(preview["body"]["current"], json!({"id":1,"state":"new"}));
    assert!(queue(&mut a)?.is_empty());
    save(&mut a, &c, 0)?;
    insert(&mut a, 2, "LV")?;
    c["request"]["method"] = json!("PUT");
    save(&mut a, &c, 1)?;
    assert!(save(&mut a, &c, 1).is_err());
    a.sql("delete from shop.orders where id=2", V::Null)?;
    let d = queue(&mut a)?;
    assert_eq!(d.len(), 2);
    assert!(
        d.iter()
            .any(|d| d["route"]["method"] == "PATCH" && d["revision"] == 1)
    );
    assert!(d.iter().any(|d| d["body"]["previous"]["id"] == 2
        && d["body"]["current"].is_null()
        && d["revision"] == 2));
    assert!(
        a.run(json!({"op":"drop_hook","name":"orders","revision":2,"confirm":true}))
            .is_err()
    );
    a.run(json!({"op":"pause","name":"orders"}))?;
    insert(&mut a, 3, "LV")?;
    drop(a);
    let mut a = Database::open(&dir)?.login("admin", PW)?;
    assert_eq!(queue(&mut a)?, d);
    a.checkpoint()?;
    let backup = tmp.path().join("backup");
    a.backup(&backup)?;
    let mut b = Database::open(&backup)?.login("admin", PW)?;
    assert_eq!(queue(&mut b)?, d);
    assert_eq!(
        b.run(json!({"op":"delivery_history"}))?["counts"]["suspended"],
        2
    );
    assert_eq!(b.run(json!({"op":"hooks"}))?["orders"]["enabled"], false);
    Ok(())
}
#[test]
fn only_human_admin_can_create_inspect_test_or_replay() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let mut a = setup(&dir)?;
    a.sql("create user writer identified by @p", json!({"p":PW}))?;
    a.sql("grant rw on shop.orders to writer", V::Null)?;
    drop(a);
    let db = Database::open(&dir)?;
    for mut session in [db.login("writer", PW)?, db.login("admin", PW)?.as_agent()] {
        assert!(matches!(
            save(&mut session, &config(), 0),
            Err(Error::Denied)
        ));
        for op in [
            "webhook_workspace",
            "set_delivery_policy",
            "delivery_history",
            "hooks",
            "deliveries",
            "preview_hook",
            "test_hook",
            "replay_hook",
            "drop_hook",
        ] {
            assert!(
                matches!(session.run(json!({"op":op})), Err(Error::Denied)),
                "{op}"
            )
        }
    }
    Ok(())
}
#[test]
fn unsafe_fields_rejected_without_catalog_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut a = setup(&tmp.path().join("store"))?;
    for (field, val) in [
        ("method", json!("GET")),
        ("url", json!("https://example.org/hook")),
        ("headers", json!({"Authorization":"forbidden"})),
        ("headers", json!({"X-Tag":"line\r\nnext"})),
        ("headers", json!({"X-Forwarded-Host":"no"})),
        ("headers", json!({"X-Api-Key":"forbidden"})),
        ("headers", json!({"X-Foo":"a","x-foo":"b"})),
        ("query", json!({"token":"forbidden"})),
        ("secret_ref", json!("unknown")),
        ("password", json!("forbidden")),
        ("max_attempts", json!(9)),
        ("timeout_ms", json!(0)),
    ] {
        let mut c = config();
        c["request"][field] = val;
        assert!(save(&mut a, &c, 0).is_err(), "{field}");
    }
    let mut c = config();
    c["template"] = json!({"hidden":"{{NEW.city}}"});
    assert!(save(&mut a, &c, 0).is_err());
    assert!(a.run(json!({"op":"hook","name":"legacy","table":"shop.orders","destination":"fixture","config":c})).is_err());
    assert_eq!(a.run(json!({"op":"hooks"}))?, json!({}));
    Ok(())
}

#[test]
fn batch_limits_preview_and_transport_policy_are_checked_before_save() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut a = setup(&tmp.path().join("store"))?;
    insert(&mut a, 7, "Riga")?;
    let mut c = config();
    c["request"]["batch"] = json!({"max_events":500,"max_bytes":4194304,"flush_ms":60000});
    c["request"]["max_in_flight"] = json!(16);
    c["template"] = json!({"row":"{{NEW.id}}"});
    for (field, val) in [
        ("max_events", 1),
        ("max_events", 501),
        ("max_bytes", 1023),
        ("max_bytes", 4194305),
        ("flush_ms", 0),
        ("flush_ms", 60001),
    ] {
        let mut bad = c.clone();
        bad["request"]["batch"][field] = json!(val);
        assert!(save(&mut a, &bad, 0).is_err());
    }
    for (field, val) in [
        ("max_in_flight", json!(0)),
        ("max_in_flight", json!(17)),
        ("mutual_tls", json!(true)),
        ("token_url", json!("https://example.invalid/token")),
        ("client_pem", json!("never")),
    ] {
        let mut bad = c.clone();
        bad["request"][field] = val;
        assert!(save(&mut a, &bad, 0).is_err());
    }
    save(&mut a, &c, 0)?;
    let v=a.run(json!({"op":"preview_hook","sample":"abcdef1234567890","name":"orders","revision":1,"id":7,"event":"INSERT","config":c}))?;
    assert_eq!(v["body"]["version"], 1);
    assert_eq!(v["body"]["events"][0]["deliveryId"], v["delivery"]);
    assert_eq!(v["body"]["events"][0]["body"], json!({"row":7}));
    assert!(queue(&mut a)?.is_empty());
    Ok(())
}

fn outbox(a: &mut Session) -> Result<V> {
    Ok(a.run(json!({"op":"webhook_workspace","workers_only":true}))?["queue"].take())
}
fn configure(a: &mut Session, policy: &V) -> Result<V> {
    a.run(json!({"op":"set_delivery_policy","confirm":true,"limits":policy}))
}
#[test]
fn quota_admission_is_atomic_and_rebuilt_across_checkpoint_and_wal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let mut a = setup(&path)?;
    let mut c = config();
    c["request"]["order"] = json!("key");
    save(&mut a, &c, 0)?;
    let mut policy = outbox(&mut a)?["limits"].clone();
    policy["max_pending"] = json!(2);
    policy["max_records"] = json!(3);
    policy["hosts"]["fixture"] = json!({"rps":4,"burst":2,"failures":3,"cooldown_ms":1000});
    assert_eq!(configure(&mut a, &policy)?["limits"]["revision"], 1);
    assert!(configure(&mut a, &policy).is_err());
    insert(&mut a, 1, "Riga")?;
    a.checkpoint()?;
    insert(&mut a, 2, "Lyon")?;
    let before = outbox(&mut a)?;
    assert_eq!(before["pending"], 2);
    assert!(matches!(insert(&mut a, 3, "Delft"), Err(Error::OutboxFull)));
    c["request"]["order"] = json!("hook");
    assert!(save(&mut a, &c, 1).is_err());
    drop(a);
    let db = Database::open(&path)?;
    let mut a = db.login("admin", PW)?;
    let after = outbox(&mut a)?;
    for field in ["pending", "records", "reserved_bytes", "limits"] {
        assert_eq!(before[field], after[field]);
    }
    assert_eq!(db.stats()?["rows"], 2);
    let mut policy = after["limits"].clone();
    policy["max_pending"] = json!(3);
    policy["max_bytes"] = json!(4096);
    let changed = configure(&mut a, &policy)?;
    assert!(matches!(insert(&mut a, 3, "Delft"), Err(Error::OutboxFull)));
    let mut policy = changed["limits"].clone();
    policy["max_bytes"] = json!(65536);
    configure(&mut a, &policy)?;
    a.sql("begin", V::Null)?;
    insert(&mut a, 3, "Delft")?;
    insert(&mut a, 4, "Austin")?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::OutboxFull)));
    assert_eq!(db.stats()?["rows"], 2);
    insert(&mut a, 3, "Delft")?;
    assert_eq!(db.stats()?["pending"], 3);
    Ok(())
}
#[test]
fn bad_thresholds_and_unapproved_destinations_cannot_change_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = setup(&dir.path().join("store"))?;
    let mut policy = outbox(&mut a)?["limits"].clone();
    for (field, v) in [("max_pending", 0), ("max_records", 1), ("max_bytes", 4095)] {
        let mut bad = policy.clone();
        bad[field] = json!(v);
        assert!(configure(&mut a, &bad).is_err());
    }
    let rule = json!({"rps":5,"burst":1,"failures":3,"cooldown_ms":500});
    policy["hosts"] = json!({"unapproved.example.invalid":rule});
    assert!(configure(&mut a, &policy).is_err());
    policy["hosts"] = json!({"fixture":rule});
    for (field, v) in [
        ("rps", 0),
        ("burst", 10001),
        ("failures", 101),
        ("cooldown_ms", 99),
    ] {
        let mut bad = policy.clone();
        bad["hosts"]["fixture"][field] = json!(v);
        assert!(configure(&mut a, &bad).is_err());
    }
    assert_eq!(outbox(&mut a)?["limits"]["revision"], 0);
    Ok(())
}

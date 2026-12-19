use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated fixture only";

fn policy() -> V {
    json!({"op":"retain_history","max_audit":2,"max_delivered":2,"max_dead_letters":2,
        "max_plans":1,"max_receipts":2,"max_events":2,"max_terminal_bytes":4096,
        "accept_expiry":true,"expire_dead_letters":true,"expire_slow":true})
}

#[test]
fn old_retries_cannot_repeat_after_eviction_replay_or_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let copy = dir.path().join("copy");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create collection d.c", V::Null)?;
    let legacy = json!({"op":"insert","table":"d.c","row":{"id":1},"operation_id":"original"});
    s.run(legacy.clone())?;
    s.run(policy())?;
    s.run(legacy.clone())?;
    let first = s.run(json!({"op":"operation_window"}))?["seq"].clone();
    let update = |id: i32, seq: &V| json!({"op":"update","table":"d.c","id":1,"row":{"v":id},"operation_id":id.to_string(),"operation_seq":seq});
    let original = update(1, &first);
    s.run(original.clone())?;
    s.checkpoint()?;
    s.run(update(2, &first))?;
    let last = update(3, &db.stats()?["seq"]);
    let receipt = s.run(last.clone())?;
    let history = s.run(json!({"op":"history_stats"}))?;
    assert_eq!(history["receipts"], 2);
    assert_eq!(history["removed"]["receipts"], 2);
    assert_eq!(history["events"], 2);
    s.backup(&copy)?;
    drop(s);
    drop(db);
    for p in [path, copy] {
        let db = Database::open(&p)?;
        let mut s = db.login("admin", PW)?;
        assert_eq!(s.run(json!({"op":"history_stats"}))?, history);
        let seq = db.stats()?["seq"].clone();
        for stale in [&original, &legacy] {
            assert!(matches!(s.run(stale.clone()), Err(Error::ReceiptExpired)));
        }
        assert_eq!(s.run(last.clone())?, receipt);
        assert!(s.run(update(4, &json!(999999))).is_err());
        assert_eq!(db.stats()?["seq"], seq);
        assert_eq!(s.run(json!({"op":"get","table":"d.c","id":1}))?["v"], 3);
        s.run(update(4, &seq))?;
        s.checkpoint()?;
        assert_eq!(
            s.run(json!({"op":"history_stats"}))?["removed"]["receipts"],
            3
        );
    }
    Ok(())
}

#[test]
fn explicit_policy_protects_active_plans_pending_work_and_readers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut admin = db.login("admin", PW)?;
    admin.sql("create database d", V::Null)?;
    admin.sql("create table d.items(id int primary key)", V::Null)?;
    admin.run(json!({"op":"hook","name":"orders","table":"d.items","destination":"fixture"}))?;
    admin.run(json!({"op":"user","user":"observer","password":PW}))?;
    let mut user = db.login("observer", PW)?;
    assert!(matches!(user.run(policy()), Err(Error::Denied)));
    assert!(matches!(
        user.run(json!({"op":"history_stats"})),
        Err(Error::Denied)
    ));
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    assert!(reader.run(policy()).is_err());
    let old = reader.run(json!({"op":"audit"}))?;
    for key in [
        "max_audit",
        "max_events",
        "accept_expiry",
        "expire_slow",
        "expire_dead_letters",
    ] {
        let mut bad = policy();
        bad[key] = json!(0);
        assert!(admin.run(bad).is_err());
    }
    admin.run(policy())?;
    for id in 0..5 {
        admin.run(json!({"op":"insert","table":"d.items","row":{"id":id}}))?;
    }
    let submit = json!({"op":"submit","table":"d.items","id":1});
    let plan = admin.run(submit.clone())?["plan"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(admin.run(submit).is_err());
    admin.checkpoint()?;
    assert_eq!(reader.run(json!({"op":"audit"}))?, old);
    assert_eq!(admin.run(json!({"op":"plans"}))?[&plan]["id"], 1);
    let history = admin.run(json!({"op":"history_stats"}))?;
    assert_eq!(history["plans"], 1);
    assert_eq!(history["audit"], 2);
    assert_eq!(history["events"], 2);
    assert_eq!(db.stats()?["pending"], 5);
    Ok(())
}

#[test]
fn audit_budget_counts_exact_serialized_bytes_across_recovery_and_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let copy = dir.path().join("copy");
    let db = Database::create(&path, PW)?;
    let mut a = db.login("admin", PW)?;
    let stats = |s: &mut pulsedb::Session| -> Result<V> {
        Ok(s.run(json!({"op":"history_stats"}))?["audit_storage"].clone())
    };
    assert_eq!(
        stats(&mut a)?["limits"],
        json!({"revision":1,"max_entries":100000,"max_bytes":33554432})
    );
    let limits = json!({"op":"retain_audit","revision":1,"max_entries":100,"max_bytes":4096,"accept_expiry":true});
    for (field, v) in [
        ("accept_expiry", json!(false)),
        ("revision", json!(0)),
        ("max_bytes", json!(4095)),
        ("max_entries", json!(0)),
    ] {
        let mut bad = limits.clone();
        bad[field] = v;
        assert!(a.run(bad).is_err());
    }
    a.sql("begin", V::Null)?;
    assert!(a.run(limits.clone()).is_err());
    a.sql("rollback", V::Null)?;
    a.run(json!({"op":"user","user":"viewer","password":PW}))?;
    assert!(matches!(
        db.login("viewer", PW)?.run(limits.clone()),
        Err(Error::Denied)
    ));
    a.run(limits.clone())?;
    assert!(matches!(a.run(limits.clone()), Err(Error::Conflict)));
    for i in 0..50 {
        a.sql(&format!("create database a{i}"), V::Null)?;
        if i == 37 {
            a.checkpoint()?;
        }
    }
    let before = stats(&mut a)?;
    let rows = a.run(json!({"op":"audit"}))?;
    assert_eq!(before["bytes"], serde_json::to_vec(&rows)?.len());
    assert!(before["bytes"].as_u64().unwrap() <= 4096);
    assert_eq!(before["entries"], rows.as_array().unwrap().len());
    assert_eq!(
        before["entries"].as_u64().unwrap() + before["evicted"].as_u64().unwrap(),
        53
    );
    assert_eq!(before["newest_seq"], rows[0]["seq"]);
    assert_eq!(
        before["oldest_seq"],
        rows.as_array().unwrap().last().unwrap()["seq"]
    );
    a.backup(&copy)?;
    drop((db, a));
    for path in [path, copy] {
        let db = Database::open(&path)?;
        let mut a = db.login("admin", PW)?;
        assert_eq!(stats(&mut a)?, before);
        assert_eq!(a.run(json!({"op":"audit"}))?, rows);
        let mut smaller = limits.clone();
        smaller["revision"] = json!(2);
        smaller["max_entries"] = json!(3);
        assert_eq!(a.run(smaller)?["entries"], 3);
        assert_eq!(a.run(json!({"op":"audit"}))?[0]["action"], "retain_audit");
        a.run(policy())?;
        let report = stats(&mut a)?;
        assert_eq!(report["entries"], 2);
        assert_eq!(report["effective_max_entries"], 2);
        assert_eq!(
            report["bytes"],
            serde_json::to_vec(&a.run(json!({"op":"audit"}))?)?.len()
        );
    }
    Ok(())
}

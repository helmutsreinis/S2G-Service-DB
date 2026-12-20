use pulsedb::{Database, Result};
use serde_json::{Value as V, json};

#[test]
fn pull_stream_rejects_rebinding_and_revoked_readers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "temporary test pass";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut admin = db.login("admin", pw)?;
    admin.sql("create database d", V::Null)?;
    admin.sql("create table d.x(id int primary key)", V::Null)?;
    admin.sql("insert into d.x(id) values(1),(2),(3)", V::Null)?;
    admin.run(json!({"op":"user","user":"reader","password":pw}))?;
    admin.sql("grant r on d.x to reader", V::Null)?;
    let mut s = db.login("reader", pw)?;
    for revoke in [false, true] {
        s.sql("begin", V::Null)?;
        let mut q = json!({"op":"stream_page","sql":"select id from d.x where id>=@lo","params":{"lo":1},"page":{"size":1}});
        let first = s.run(q.clone())?;
        q["page"]["cursor"] = first["next"].clone();
        if revoke {
            admin.sql("revoke r on d.x from reader", V::Null)?;
            assert!(matches!(s.run(q), Err(pulsedb::Error::Denied)));
        } else {
            q["params"]["lo"] = json!(2);
            assert!(s.run(q).is_err());
        }
    }
    Ok(())
}
#[test]
fn pull_stream_crosses_regular_limit_and_holds_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "temporary test pass";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    let mut writer = db.login("admin", pw)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(id int primary key)", V::Null)?;
    for i in 0..2 {
        let rows = (0..5100).map(|k| json!([i * 5100 + k])).collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.x(id) values @rows",
            json!({"rows":rows}),
        )?;
    }
    let mut q = json!({"op":"stream_page","sql":"select id from d.x","page":{"size":731}});
    assert!(s.run(q.clone()).is_err());
    s.sql("begin", V::Null)?;
    assert!(
        s.run(json!({"op":"stream_page","sql":"delete from d.x where id=1","page":{"size":1}}))
            .is_err()
    );
    let mut ids = std::collections::BTreeSet::new();
    loop {
        let page = s.run(q.clone())?;
        if ids.is_empty() {
            writer.sql("insert into d.x(id) values(99999)", V::Null)?;
            writer.checkpoint()?;
        }
        let rows = page["rows"].as_array().unwrap();
        assert!(rows.len() <= 731);
        for r in rows {
            assert!(ids.insert(r["id"].as_i64().unwrap()));
        }
        if page["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = page["next"].clone();
    }
    assert_eq!(ids, (0..10200).collect());
    s.sql("rollback", V::Null)?;
    s.sql("begin", V::Null)?;
    assert!(s.run(q).is_err());
    Ok(())
}
#[test]
fn bounded_pages_resume_across_disk_overlay_and_compound_keys() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), "temporary test pass")?;
    let mut s = db.login("admin", "temporary test pass")?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.x(a int,b text,body text, primary key(a,b))",
        V::Null,
    )?;
    for i in 0..2 {
        let rows = (0..60)
            .map(|k| json!({"a":k,"b":i.to_string(),"body":"ø".repeat(220)}))
            .collect::<Vec<_>>();
        s.run(json!({"op":"insert_many","table":"d.x","rows":rows}))?;
        if i == 0 {
            s.checkpoint()?;
        }
    }
    let sql = "select * from d.x where a>=4 limit 99";
    let expected = s.sql("select * from d.x limit 120", V::Null)?;
    let expected = expected
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["a"].as_i64().unwrap() >= 4)
        .take(99)
        .cloned()
        .collect::<Vec<_>>();
    let mut q = json!({"op":"sql","sql":sql,"page":{"size":9},"result_bytes":1024});
    let mut all = vec![];
    loop {
        let p = s.run(q.clone())?;
        assert!(p["bytes"].as_u64().unwrap() <= 1024);
        assert_eq!(p["bytes"], serde_json::to_vec(&p["rows"])?.len());
        all.extend(p["rows"].as_array().unwrap().iter().cloned());
        assert!(all.len() <= 99);
        if p["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = p["next"].clone();
    }
    assert_eq!(all, expected);
    assert!(
        s.run(json!({"op":"sql","sql":sql,"result_bytes":1024}))
            .unwrap_err()
            .to_string()
            .contains("LIMIT")
    );
    assert!(
        s.run(json!({"op":"sql","sql":sql,"page":{"size":0}}))
            .is_err()
    );
    assert_eq!(
        s.run(json!({"op":"sql","sql":"select count(*) as n from d.x","page":{"size":10}}))?[0]["n"],
        120
    );
    Ok(())
}

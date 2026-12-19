use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};
const PW: &str = "local test account only";

fn fixture() -> Result<(tempfile::TempDir, Database, Session)> {
    let temp = tempfile::tempdir()?;
    let db = Database::create(temp.path().join("store"), PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.stock(id int primary key,sku text,hub int,n int,org text not null,secret int)",
        "create index sku_hub on d.stock(sku,hub)",
        "create table d.orders(id int primary key,qty int)",
        "insert into d.stock(id,sku,hub,n,org,secret) values(1,'chair',1,10,'east',5),(2,'chair',2,1,'east',7)",
    ] {
        a.sql(sql, V::Null)?;
    }
    Ok((temp, db, a))
}
fn batch(id: i32) -> V {
    json!({"op":"atomic","operation_id":format!("order-{id}"),"commands":[
    {"op":"insert","table":"d.orders","row":{"id":id,"qty":2}},
    {"op":"decrement","table":"d.stock","by":{"hub":1,"sku":"chair"},"column":"n","amount":2},
    {"op":"guard","table":"d.orders","id":id,"equals":{"qty":2}}
    ]})
}
#[test]
fn rollback_receipts_and_recovery() -> Result<()> {
    let (tmp, db, mut a) = fixture()?;
    let seq = db.stats()?["seq"].as_u64().unwrap();
    let mut bad = batch(1);
    bad["commands"][2]["equals"]["qty"] = json!(99);
    assert!(matches!(
        a.run(bad.clone()),
        Err(Error::GuardFailed {
            step: Some(2),
            missing: Some(false)
        })
    ));
    assert_eq!(db.stats()?["seq"], seq);
    assert_eq!(a.run(batch(1))?, json!({"applied":3}));
    assert_eq!(db.stats()?["seq"], seq + 1);
    assert!(a.run(bad).is_err());
    let mut shortage = batch(2);
    shortage["commands"][1]["by"]["hub"] = json!(2);
    assert!(matches!(
        a.run(shortage),
        Err(Error::GuardFailed {
            step: Some(1),
            missing: Some(false)
        })
    ));
    let mut invalid = batch(3);
    invalid["commands"][2] = json!({"op":"atomic","commands":[]});
    assert!(a.run(invalid).is_err());
    assert!(
        a.run(json!({"op":"atomic","commands":vec![batch(1);65]}))
            .is_err()
    );
    a.sql("begin", V::Null)?;
    assert!(a.run(batch(4)).is_err());
    a.sql("rollback", V::Null)?;
    drop((a, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut a = db.login("admin", PW)?;
    assert_eq!(a.run(batch(1))?, json!({"applied":3}));
    assert_eq!(
        a.sql("select n from d.stock where id=1", V::Null)?,
        json!([{"n":8}])
    );
    assert_eq!(
        a.sql("select id from d.orders", V::Null)?,
        json!([{"id":1}])
    );
    Ok(())
}

#[test]
fn index_membership_and_ambiguity() -> Result<()> {
    let (_tmp, _db, mut a) = fixture()?;
    let decr = "update d.stock set n=n-@q where hub=1 and sku='chair' and n>=@q";
    assert_eq!(a.sql(decr, json!({"q":4}))?, json!({"affected":1}));
    assert_eq!(a.sql(decr, json!({"q":7}))?, json!({"affected":0}));
    a.sql(
        "update d.stock set hub=1 where sku='chair' and hub=2",
        V::Null,
    )?;
    assert!(matches!(
        a.sql(decr, json!({"q":1})),
        Err(Error::AmbiguousKey)
    ));
    assert!(matches!(
        a.sql("delete from d.stock where sku='chair' and hub=1", V::Null),
        Err(Error::AmbiguousKey)
    ));
    assert!(matches!(
        a.sql("update d.stock set n=5 where sku='chair' and n=6", V::Null),
        Err(Error::IndexNotFound)
    ));
    a.sql("update d.stock set hub=2 where id=2", V::Null)?;
    assert_eq!(
        a.sql("delete from d.stock where hub=2 and sku='chair'", V::Null)?,
        json!({"affected":1})
    );
    assert_eq!(
        a.sql("delete from d.stock where hub=2 and sku='chair'", V::Null)?,
        json!({"affected":0})
    );
    assert_eq!(a.sql("select n from d.stock", V::Null)?, json!([{"n":6}]));
    Ok(())
}

#[test]
fn guards_and_mutations_obey_scope_and_columns() -> Result<()> {
    let (_tmp, db, mut a) = fixture()?;
    a.sql(
        "insert into d.stock(id,sku,hub,n,org,secret) values(3,'chair',1,5,'west',8)",
        V::Null,
    )?;
    a.run(json!({"op":"user","user":"worker","password":PW}))?;
    a.sql("grant rw on d.stock to worker", V::Null)?;
    a.run(json!({"op":"protect_table","table":"d.stock","column":"org"}))?;
    a.run(json!({"op":"set_tenant","user":"worker","tenant":"east"}))?;
    a.run(json!({"op":"set_columns","table":"d.stock","user":"worker","read":["id","sku","hub","n"],"write":["n"]}))?;
    let mut s = db.login("worker", PW)?;
    let mut q = batch(1);
    q["commands"] = json!([q["commands"][1],{"op":"guard","table":"d.stock","by":{"sku":"chair","hub":1},"equals":{"n":8}}]);
    assert_eq!(s.run(q.clone())?, json!({"applied":2}));
    q.as_object_mut().unwrap().remove("operation_id");
    q["commands"][1]["equals"] = json!({"secret":5});
    assert!(matches!(s.run(q.clone()), Err(Error::Denied)));
    q["commands"][1] = json!({"op":"guard","table":"d.stock","id":3,"equals":{"n":5}});
    assert!(matches!(
        s.run(q),
        Err(Error::GuardFailed {
            step: Some(1),
            missing: Some(true)
        })
    ));
    assert_eq!(
        a.sql("select n from d.stock where id=1", V::Null)?,
        json!([{"n":8}])
    );
    assert_eq!(
        a.sql("select n from d.stock where id=3", V::Null)?,
        json!([{"n":5}])
    );
    Ok(())
}

#[test]
fn monitor_is_redacted_audited_and_revocable() -> Result<()> {
    let (tmp, db, mut a) = fixture()?;
    a.run(json!({"op":"user","user":"observer","password":PW}))?;
    let grant = |enabled| json!({"op":"set_monitor","user":"observer","enabled":enabled});
    let mut old = db.login("observer", PW)?;
    assert!(matches!(
        old.run(json!({"op":"monitor"})),
        Err(Error::Denied)
    ));
    a.run(grant(true))?;
    assert!(matches!(
        old.run(json!({"op":"monitor"})),
        Err(Error::Denied)
    ));
    assert!(
        a.run(json!({"op":"set_tenant","user":"observer","tenant":"east"}))
            .is_err()
    );
    a.checkpoint()?;
    drop((old, a, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut a = db.login("admin", PW)?;
    let mut s = db.login("observer", PW)?;
    let status = s.run(json!({"op":"monitor"}))?;
    assert_eq!(status["halted"], false);
    assert_eq!(status["deliveries"]["pending"], 0);
    for marker in [
        "d.stock", "observer", "chair", "secret", "hosts", "payload", "path",
    ] {
        assert!(!status.to_string().contains(marker));
    }
    for op in [
        "audit",
        "write_stats",
        "webhook_workspace",
        "delivery_history",
        "users",
        "checkpoint",
        "security_policy",
    ] {
        assert!(
            matches!(s.run(json!({"op":op})), Err(Error::Denied)),
            "{op}"
        );
    }
    assert!(s.sql("select * from d.stock", V::Null).is_err());
    assert!(s.run(grant(true)).is_err());
    assert!(
        !a.run(json!({"op":"audit","action":"monitor","outcome":"read"}))?
            .as_array()
            .unwrap()
            .is_empty()
    );
    a.run(grant(false))?;
    assert!(matches!(s.run(json!({"op":"monitor"})), Err(Error::Denied)));
    Ok(())
}

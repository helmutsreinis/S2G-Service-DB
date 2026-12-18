use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated fixture only";

#[test]
fn durable_positions_are_per_user_and_table() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create collection d.a",
        "create collection d.b",
    ] {
        a.sql(sql, V::Null)?;
    }
    a.sql("create user reader identified by @pass", json!({"pass":PW}))?;
    a.sql("grant r on d.* to reader", V::Null)?;
    let mut reader = db.login("reader", PW)?;
    a.sql("begin", V::Null)?;
    for i in 1..=4 {
        a.run(json!({"op":"insert","table":"d.a","row":{"id":i}}))?;
    }
    a.run(json!({"op":"insert","table":"d.b","row":{"id":1}}))?;
    a.sql("commit", V::Null)?;
    let read = json!({"op":"changes","table":"d.a","consumer":"worker","limit":2});
    let status = json!({"op":"consumer_status","table":"d.a","consumer":"worker"});
    let first = reader.run(read.clone())?;
    assert_eq!(first.as_array().unwrap().len(), 2);
    let id = first[1]["eventId"].clone();
    let ack = json!({"op":"ack_changes","table":"d.a","consumer":"worker","cursor":id});
    reader.run(ack.clone())?;
    let seq = db.stats()?["seq"].clone();
    reader.run(ack.clone())?;
    assert_eq!(db.stats()?["seq"], seq);
    assert_eq!(reader.run(status.clone())?["lag"], 2);
    assert_eq!(a.run(status.clone())?["lag"], 4);
    let mut wrong = ack.clone();
    wrong["table"] = json!("d.b");
    assert!(reader.run(wrong).is_err());
    let mut behind = ack.clone();
    behind["cursor"] = first[0]["eventId"].clone();
    assert!(reader.run(behind).is_err());
    drop(reader);
    drop(a);
    drop(db);
    let db = Database::open(&path)?;
    let mut a = db.login("admin", PW)?;
    let mut reader = db.login("reader", PW)?;
    assert_eq!(reader.run(read.clone())?[0]["key"], 3);
    a.checkpoint()?;
    a.sql("deny select on d.a to reader", V::Null)?;
    assert!(matches!(reader.run(read.clone()), Err(Error::Denied)));
    assert!(matches!(reader.run(ack.clone()), Err(Error::Denied)));
    a.sql("revoke deny select on d.a from reader", V::Null)?;
    drop(reader);
    drop(a);
    drop(db);
    let db = Database::open(&path)?;
    let mut reader = db.login("reader", PW)?;
    assert_eq!(reader.run(status)?["cursor"], id);
    assert_eq!(reader.run(read)?[1]["key"], 4);
    Ok(())
}

#[test]
fn eviction_signals_gaps_and_keeps_delivery_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut a = db.login("admin", PW)?;
    a.sql("create database d", V::Null)?;
    a.sql("create table d.items (id int primary key)", V::Null)?;
    a.run(json!({"op":"hook","name":"local","table":"d.items","destination":"fixture"}))?;
    let insert = |i| json!({"op":"insert","table":"d.items","row":{"id":i}});
    let read = json!({"op":"changes","table":"d.items","consumer":"slow"});
    let mut ack = json!({"op":"ack_changes","table":"d.items","consumer":"slow"});
    let mut retention = json!({"op":"retain_changes","max_events":2});
    assert!(a.run(retention.clone()).is_err());
    retention["expire_slow"] = json!(true);
    a.run(retention)?;
    a.run(insert(1))?;
    ack["cursor"] = a.run(read.clone())?[0]["eventId"].clone();
    a.run(ack.clone())?;
    a.run(insert(2))?;
    a.run(insert(3))?;
    assert_eq!(a.run(read.clone())?[0]["key"], 2);
    a.run(insert(4))?;
    assert!(matches!(a.run(read.clone()), Err(Error::CursorExpired)));
    assert!(matches!(
        a.run(json!({"op":"changes","table":"d.items","after":0})),
        Err(Error::CursorExpired)
    ));
    let copy = dir.path().join("backup");
    a.backup(&copy)?;
    drop(a);
    drop(db);
    for p in [&copy, &path] {
        let db = Database::open(p)?;
        let mut a = db.login("admin", PW)?;
        assert_eq!(db.stats()?["events"], 2);
        assert_eq!(db.stats()?["pending"], 4);
        assert!(matches!(a.run(read.clone()), Err(Error::CursorExpired)));
        let retained = a.run(json!({"op":"changes","table":"d.items","from_oldest":true}))?;
        assert_eq!(retained[0]["key"], 3);
        let mut reset = ack.clone();
        reset["cursor"] = retained[0]["eventId"].clone();
        assert!(matches!(a.run(reset.clone()), Err(Error::CursorExpired)));
        reset["reset"] = json!(true);
        a.run(reset)?;
        assert_eq!(a.run(read.clone())?[0]["key"], 4);
    }
    Ok(())
}

use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};

const PW: &str = "temporary test account only";

fn setup() -> Result<(tempfile::TempDir, Database, Session, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut a = db.login("admin", PW)?;
    let b = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.p (id int primary key, tag text unique)",
        "create table d.c (id int primary key, parent int, foreign key(parent) references d.p(id) on delete cascade)",
        "insert into d.p(id,tag) values (1,'one'),(2,'two')",
        "insert into d.c(id,parent) values (1,1)",
    ] {
        a.sql(sql, V::Null)?;
    }
    Ok((dir, db, a, b))
}

#[test]
fn revalidate_constraints_in_write_order_and_recover() -> Result<()> {
    let (dir, db, mut a, mut b) = setup()?;
    a.sql("begin", V::Null)?;
    a.sql("update d.p set tag='moved' where id=2", V::Null)?;
    a.sql("insert into d.p(id,tag) values(3,'two')", V::Null)?;
    a.sql("update d.c set parent=3 where id=1", V::Null)?;
    b.sql("insert into d.p(id,tag) values(4,'four')", V::Null)?;
    b.checkpoint()?;
    let at = a.sql("commit", V::Null)?["seq"].as_u64().unwrap();
    let changes = a.run(json!({"op":"changes","table":"d.p","after":at-1}))?;
    assert_eq!(changes.as_array().unwrap().len(), 2);
    a.sql("begin", V::Null)?;
    a.sql("delete from d.p where id=3", V::Null)?;
    b.sql("insert into d.p(id,tag) values(5,'five')", V::Null)?;
    let at = a.sql("commit", V::Null)?["seq"].clone();
    let audit = a.run(json!({"op":"audit"}))?;
    assert!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["action"] == "delete" && e["seq"] == at)
    );
    drop((db, a, b));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 4);
    assert_eq!(s.sql("select * from d.c", V::Null)?, json!([]));
    Ok(())
}

#[test]
fn stale_parent_or_incoming_edge_rejects_the_entire_transaction() -> Result<()> {
    let (_dir, db, mut a, mut b) = setup()?;
    for (first, competing) in [
        (
            "insert into d.p(id,tag) values(7,'same')",
            "insert into d.p(id,tag) values(8,'same')",
        ),
        (
            "delete from d.p where id=1",
            "insert into d.c(id,parent) values(2,1)",
        ),
        (
            "update d.c set parent=2 where id=1",
            "delete from d.p where id=2",
        ),
        (
            "insert into d.c(id,parent) values(4,1)",
            "update d.p set tag='updated' where id=1",
        ),
    ] {
        a.sql("begin", V::Null)?;
        a.sql("insert into d.p(id,tag) values(42,'private')", V::Null)?;
        a.sql(first, V::Null)?;
        b.sql(competing, V::Null)?;
        let before = db.stats()?;
        assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
        assert_eq!(db.stats()?, before);
        assert!(a.run(json!({"op":"get","table":"d.p","id":42}))?.is_null());
        a.integrity()?;
    }
    assert_eq!(
        a.sql("select count(*) as n from d.c", V::Null)?,
        json!([{"n":2}])
    );
    Ok(())
}

#[test]
fn absent_key_cannot_be_reused_after_aba_or_lost_history() -> Result<()> {
    let (_dir, _db, mut a, mut b) = setup()?;
    for trim in [false, true] {
        a.sql("begin", V::Null)?;
        let sql = "insert into d.p(id,tag) values(7,'new')";
        a.sql(sql, V::Null)?;
        b.sql(sql, V::Null)?;
        b.sql("delete from d.p where id=7", V::Null)?;
        if trim {
            b.run(json!({"op":"retain_changes","max_events":1,"expire_slow":true}))?;
            b.sql("update d.p set tag='another' where id=2", V::Null)?;
        }
        b.checkpoint()?;
        assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    }
    Ok(())
}

#[test]
fn cancelled_statement_discards_the_snapshot_and_all_staged_mutations() -> Result<()> {
    use pulsedb::Statement;
    let (_dir, db, mut a, mut b) = setup()?;
    let before = db.stats()?;
    for op in ["select", "commit"] {
        a.sql("begin", V::Null)?;
        a.sql("insert into d.p(id,tag) values(7,'staged')", V::Null)?;
        let handle = Statement::new();
        assert!(handle.cancel());
        assert!(matches!(
            a.run_cancellable(json!({"op":op}), &handle),
            Err(Error::Cancelled)
        ));
        assert!(a.sql("commit", V::Null).is_err());
        assert_eq!(db.write_stats()?["snapshots"]["transactions"], 0);
        assert_eq!(db.stats()?, before);
        assert!(b.run(json!({"op":"get","table":"d.p","id":7}))?.is_null());
    }
    let deadline = Statement::with_timeout(std::time::Duration::ZERO)?;
    assert!(matches!(
        a.run_cancellable(json!({"op":"list"}), &deadline),
        Err(Error::Cancelled)
    ));
    assert!(a.run_cancellable(json!({"op":"list"}), &deadline).is_err());
    let mut insert = json!({"op":"insert","table":"d.p","row":{"id":7,"tag":"once"},"operation_id":"safe-retry","statement_timeout_ms":5000,"statement_id":"first-execution-id"});
    a.run(insert.clone())?;
    let after = db.stats()?;
    insert["statement_id"] = json!("second-execution-id");
    insert["statement_timeout_ms"] = json!(10000);
    b.run(insert)?;
    assert_eq!(db.stats()?, after);
    Ok(())
}

#[test]
fn parent_delete_and_child_insert_race_has_one_winner() -> Result<()> {
    let (dir, db, mut a, mut b) = setup()?;
    for i in 10..22 {
        a.sql("insert into d.p(id) values(@id)", json!({"id":i}))?;
        a.sql("begin", V::Null)?;
        b.sql("begin", V::Null)?;
        a.sql("delete from d.p where id=@id", json!({"id":i}))?;
        b.sql(
            "insert into d.c(id,parent) values(@id,@id)",
            json!({"id":i}),
        )?;
        let start = std::sync::Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let delete = scope.spawn(|| {
                start.wait();
                a.sql("commit", V::Null)
            });
            start.wait();
            let insert = b.sql("commit", V::Null);
            (delete.join().unwrap(), insert)
        });
        assert!(matches!(
            (&left, &right),
            (Ok(_), Err(Error::Conflict)) | (Err(Error::Conflict), Ok(_))
        ));
        for table in ["d.p", "d.c"] {
            assert_eq!(
                a.run(json!({"op":"get","table":table,"id":i}))?.is_null(),
                left.is_ok()
            );
        }
    }
    let before = a.integrity()?["rows"].clone();
    drop((a, b, db));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], before);
    Ok(())
}

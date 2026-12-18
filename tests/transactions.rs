use pulsedb::{CommitOptions, Database, Error, Result};
use serde_json::{Value as V, json};
const PASSWORD: &str = "only-for-isolated-tests";

#[test]
fn independent_updates_merge_but_overlaps_and_dependencies_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let db = Database::create(&store, PASSWORD)?;
    let mut a = db.login("admin", PASSWORD)?;
    let mut b = db.login("admin", PASSWORD)?;
    for sql in [
        "create database work",
        "create table work.items (id int primary key, label text unique, status text, parent int, foreign key(parent) references items(id))",
        "insert into work.items(id,label,status) values(1,'first','new')",
        "insert into work.items(id,label,status) values(2,'second','new')",
    ] {
        a.sql(sql, V::Null)?;
    }
    a.sql("begin", V::Null)?;
    a.sql("update work.items set status='ready' where id=1", V::Null)?;
    b.sql("update work.items set status='ready' where id=2", V::Null)?;
    b.sql("create index ix on work.items(status)", V::Null)?;
    let ready = "select id from work.items where status='ready'";
    assert_eq!(a.sql(ready, V::Null)?, json!([{"id":1}]));
    assert_eq!(b.sql(ready, V::Null)?, json!([{"id":2}]));
    let seq = a.sql("commit", V::Null)?["seq"].as_u64().unwrap();
    assert_eq!(a.sql(ready, V::Null)?, json!([{"id":1},{"id":2}]));
    let tail = b.run(json!({"op":"changes","table":"work.items","after":seq-1}))?;
    assert_eq!(tail.as_array().unwrap().len(), 1);
    assert_eq!(tail[0]["key"], 1);
    assert_eq!(tail[0]["eventId"], format!("{seq}-0"));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set status='stale' where id=1", V::Null)?;
    b.sql(
        "update work.items set status='temporary' where id=1",
        V::Null,
    )?;
    b.sql("update work.items set status='ready' where id=1", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set label='third' where id=1", V::Null)?;
    b.sql("update work.items set label='third' where id=2", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("update work.items set parent=2 where id=1", V::Null)?;
    b.sql("delete from work.items where id=2", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    drop(a);
    drop(b);
    drop(db);
    let db = Database::open(&store)?;
    let mut reader = db.login("admin", PASSWORD)?;
    assert_eq!(reader.integrity()?["rows"], 1);
    assert_eq!(reader.sql(ready, V::Null)?, json!([{"id":1}]));
    Ok(())
}

#[test]
fn commit_options_and_stats_are_restricted() -> Result<()> {
    for (max_group, max_bytes, wait_us) in
        [(0, 4096, 0), (129, 4096, 0), (8, 1023, 0), (8, 4096, 5001)]
    {
        let d = tempfile::tempdir()?;
        let db = Database::create(d.path().join("store"), PASSWORD)?;
        assert!(
            db.with_commit_options(CommitOptions {
                max_group,
                max_bytes,
                wait_us
            })
            .is_err()
        );
    }
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PASSWORD)?;
    let mut admin = db.login("admin", PASSWORD)?;
    admin.run(json!({"op":"user","user":"observer","password":PASSWORD}))?;
    let mut user = db.login("observer", PASSWORD)?;
    let q = json!({"op":"write_stats"});
    assert!(matches!(user.run(q.clone()), Err(Error::Denied)));
    assert_eq!(admin.run(q)?["options"]["max_group"], 32);
    assert!(
        db.clone()
            .with_commit_options(CommitOptions::default())
            .is_err()
    );
    Ok(())
}

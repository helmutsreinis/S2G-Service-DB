use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};

#[test]
fn prepared_values_cache_and_revocation() -> Result<()> {
    let (_dir, db, mut s) = setup()?;
    s.prepare("load", "bulk insert into d.x(a,b,n,tag) values @rows")?;
    s.execute_prepared("load", json!({"rows":[[1,2,4,"abc"],[1,3,7,"def"]]}))?;
    s.prepare("write", "upsert into d.x(a,b,n) values(@a,@b,@n)")?;
    s.execute_prepared("write", json!({"a":1,"b":2,"n":5}))?;
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    s.sql("grant r on d.x to reader", V::Null)?;
    let mut r = db.login("reader", PW)?;
    let query = "select n from d.x where a=@a and b=@b";
    r.prepare("read", query)?;
    assert!(r.prepare("read", query).is_err());
    assert!(r.prepare("ddl", "drop table d.x").is_err());
    assert!(r.execute_prepared("read", json!({"a":1})).is_err());
    let stats = json!({"op":"prepared_stats","name":"read"});
    let args = json!({"a":1,"b":2});
    assert!(s.execute_prepared("read", args.clone()).is_err());
    assert_eq!(r.execute_prepared("read", args.clone())?, json!([{"n":5}]));
    assert_eq!(
        r.execute_prepared("read", json!({"a":1,"b":3}))?,
        json!([{"n":7}])
    );
    assert_eq!(r.run(stats.clone())?, json!({"hits":1,"misses":1}));
    s.sql("create index ix on d.x(n)", V::Null)?;
    r.execute_prepared("read", args.clone())?;
    assert_eq!(r.run(stats)?["misses"], 2);
    r.prepare("tag", "select tag from d.x where tag=@tag")?;
    assert_eq!(
        r.execute_prepared("tag", json!({"tag":"abc"}))?,
        json!([{"tag":"abc"}])
    );
    assert_eq!(
        r.execute_prepared("tag", json!({"tag":"def"}))?,
        json!([{"tag":"def"}])
    );
    assert_eq!(
        r.execute_prepared("tag", json!({"tag":"abc' OR 1=1"}))?,
        json!([])
    );
    s.sql("revoke r on d.x from reader", V::Null)?;
    assert!(matches!(
        r.execute_prepared("read", args.clone()),
        Err(Error::Denied)
    ));
    r.deallocate("read")?;
    assert!(r.execute_prepared("read", args).is_err());
    Ok(())
}
const PW: &str = "local fixture only phrase";

#[test]
fn contended_unique_upserts_have_one_winner_and_replay() -> Result<()> {
    let (_dir, db, s) = setup()?;
    let start = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut workers = vec![];
    for i in 1..=4 {
        let mut writer = db.login("admin", PW)?;
        let start = start.clone();
        workers.push(std::thread::spawn(move || -> Result<V> {
            let q = json!({"op":"upsert","table":"d.x","operation_id":format!("writer-{i}"),
                "row":{"a":1,"b":i,"tag":"same","n":i},"target":["tag"],"set":["n"]});
            start.wait();
            let result = writer.run(q.clone())?;
            assert_eq!(writer.run(q)?, result);
            Ok(result)
        }));
    }
    let mut outcomes = vec![];
    for w in workers {
        outcomes.push(w.join().expect("writer")?);
    }
    assert_eq!(
        outcomes.iter().filter(|v| v["action"] == "insert").count(),
        1
    );
    assert!(outcomes.iter().all(|v| v["id"] == outcomes[0]["id"]));
    assert_eq!(s.integrity()?["rows"], 1);
    Ok(())
}
fn setup() -> Result<(tempfile::TempDir, Database, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(a int,b int,tag text unique,n int check(n>=0),note text default 'init',primary key(a,b))",V::Null)?;
    Ok((dir, db, s))
}
#[test]
fn unique_probe_tracks_reassigned_key_across_checkpoint() -> Result<()> {
    let (_dir, _db, mut s) = setup()?;
    let read = "select n from d.x where tag='order'";
    s.sql("insert into d.x(a,b,n,tag) values(1,1,7,'order')", V::Null)?;
    s.checkpoint()?;
    assert_eq!(s.sql(read, V::Null)?, json!([{"n":7}]));
    s.sql("update d.x set tag='old' where tag='order'", V::Null)?;
    assert_eq!(s.sql(read, V::Null)?, json!([]));
    s.sql("insert into d.x(a,b,n,tag) values(1,2,9,'order')", V::Null)?;
    assert_eq!(s.sql(read, V::Null)?, json!([{"n":9}]));
    assert!(
        s.sql("insert into d.x(a,b,n,tag) values(1,3,10,'order')", V::Null)
            .is_err()
    );
    s.checkpoint()?;
    assert_eq!(s.sql(read, V::Null)?, json!([{"n":9}]));
    s.sql("delete from d.x where tag='order'", V::Null)?;
    assert_eq!(s.sql(read, V::Null)?, json!([]));
    Ok(())
}

#[test]
fn conflict_targets_and_rollback() -> Result<()> {
    let (_dir, db, mut s) = setup()?;
    let up = "upsert into d.x(a,b,tag,n) values(1,2,'foo',@n)";
    assert_eq!(s.sql(up, json!({"n":1}))?["action"], "insert");
    assert_eq!(s.sql(up, json!({"n":2}))?["action"], "update");
    assert_eq!(s.sql("insert into d.x(a,b,tag,n) values(4,5,'foo',9) on conflict(tag) do update set n=excluded.n",V::Null)?["id"],json!([1,2]));
    assert_eq!(
        s.sql(
            "insert into d.x(a,b,tag) values(4,5,'foo') on conflict do nothing",
            V::Null
        )?["action"],
        "skip"
    );
    assert!(matches!(
        s.sql(
            "insert into d.x(a,b,tag) values(4,5,'foo') on conflict(a,b) do nothing",
            V::Null
        ),
        Err(Error::DuplicateKey)
    ));
    assert!(
        s.sql(
            "insert into d.x(a,b) values(4,5) on conflict(n) do nothing",
            V::Null
        )
        .is_err()
    );
    assert!(
        s.sql("upsert into d.x(a,b,n) values(1,2,10),(4,5,-2)", V::Null)
            .is_err()
    );
    let get = json!({"op":"get","table":"d.x","id":[1,2]});
    assert_eq!(s.run(get.clone())?["n"], 9);
    s.sql("begin", V::Null)?;
    s.sql(up, json!({"n":12}))?;
    db.login("admin", PW)?.sql(up, json!({"n":14}))?;
    assert!(matches!(s.sql("commit", V::Null), Err(Error::Conflict)));
    assert_eq!(s.run(get)?["n"], 14);
    s.integrity()?;
    Ok(())
}
#[test]
fn compact_load_replay_recovery_and_limits() -> Result<()> {
    let (dir, db, mut s) = setup()?;
    let rows: Vec<_> = (0..2000).map(|i| json!([1, i, i])).collect();
    let q = json!({"op":"bulk_insert","table":"d.x","columns":["a","b","n"],"rows":rows,"operation_id":"compact-load-1"});
    for _ in 0..2 {
        assert_eq!(s.run(q.clone())?["inserted"], 2000);
    }
    let load = "bulk insert into d.x(a,b,n) values @rows";
    for bad in [
        json!([[2, 1, 1], [1, 1, 1]]),
        json!([[2, 1, 1], [1]]),
        json!([]),
    ] {
        assert!(s.sql(load, json!({"rows":bad})).is_err())
    }
    assert_eq!(s.sql(load, json!({"rows":[[2,1,1]]}))?["inserted"], 1);
    let r=s.run(json!({"op":"bulk_insert","upsert":true,"table":"d.x","columns":["a","b","n"],"rows":[[1,2,30],[2,2,42]]}))?;
    assert_eq!(r, json!({"inserted":1,"updated":1,"skipped":0}));
    s.checkpoint()?;
    drop((db, s));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 2002);
    s.sql("create index ix on d.x(n)", V::Null)?;
    for (id, sql) in [
        (
            "range",
            "select b from d.x where n>=@lo and n<=@hi order by b",
        ),
        (
            "list",
            "select b from d.x where a=1 and b in (@lo,@hi) order by b",
        ),
    ] {
        s.prepare(id, sql)?;
        for (lo, hi) in [(1, 4), (30, 31), (70, 60), (11, 11)] {
            let args = json!({"lo":lo,"hi":hi});
            assert_eq!(s.execute_prepared(id, args.clone())?, s.sql(sql, args)?);
        }
        assert_eq!(s.run(json!({"op":"prepared_stats","name":id}))?["hits"], 3);
    }
    assert_eq!(
        s.run(json!({"op":"get","table":"d.x","id":[1,2]}))?["n"],
        30
    );
    Ok(())
}

#[test]
fn scoped_conflicts_and_batch_limits() -> Result<()> {
    let (_dir, db, mut s) = setup()?;
    s.sql(
        "create table d.y(id int primary key,org text not null,tag text unique)",
        V::Null,
    )?;
    s.sql(
        "insert into d.y(id,org,tag) values(1,'west','one')",
        V::Null,
    )?;
    s.run(json!({"op":"user","user":"worker","password":PW}))?;
    s.sql("grant rw on d.y to worker", V::Null)?;
    s.run(json!({"op":"protect_table","table":"d.y","column":"org"}))?;
    s.run(json!({"op":"set_tenant","user":"worker","tenant":"east"}))?;
    let mut r = db.login("worker", PW)?;
    for sql in [
        "upsert into d.y(id,tag) values(1,'changed')",
        "insert into d.y(id,tag) values(2,'one') on conflict(tag) do nothing",
        "insert into d.y(id,tag) values(2,'one') on conflict do nothing",
    ] {
        assert!(matches!(r.sql(sql, V::Null), Err(Error::Denied)));
    }
    let bulk = "bulk insert into d.y(id,tag) values @rows";
    assert!(matches!(
        r.sql(bulk, json!({"rows":[[2,"two"],[1,"one"]]})),
        Err(Error::Denied)
    ));
    assert!(s.run(json!({"op":"get","table":"d.y","id":2}))?.is_null());
    assert!(
        r.sql(bulk, json!({"rows":vec![json!([2,"two"]);8193]}))
            .is_err()
    );
    r.sql("upsert into d.y(id,tag) values(2,'two')", V::Null)?;
    r.sql("upsert into d.y(id,tag) values(2,'other')", V::Null)?;
    assert_eq!(
        s.run(json!({"op":"get","table":"d.y","id":2}))?["org"],
        "east"
    );
    s.integrity()?;
    Ok(())
}

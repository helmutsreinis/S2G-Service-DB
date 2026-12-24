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

#[test]
fn set_writes_are_bounded_scoped_and_atomic() -> Result<()> {
    let (_tmp, db, mut s) = fixture()?;
    s.sql("update d.stock set n=2147483647 where id=2", V::Null)?;
    assert!(
        s.sql("update d.stock as x set n=x.n+1 all", V::Null)
            .is_err()
    );
    assert_eq!(
        s.sql("select n from d.stock where id=1", V::Null)?,
        json!([{"n":10}])
    );
    assert!(s.sql("delete from d.stock as s", V::Null).is_err());
    assert_eq!(
        s.sql("update d.stock as x set n=3 where x.n=0", V::Null)?["affected"],
        0
    );
    s.sql("insert into d.stock(id,n,org) values(3,5,'west')", V::Null)?;
    s.run(json!({"op":"user","user":"worker","password":PW}))?;
    s.sql("grant rw on d.stock to worker", V::Null)?;
    s.run(json!({"op":"protect_table","table":"d.stock","column":"org"}))?;
    s.run(json!({"op":"set_tenant","user":"worker","tenant":"east"}))?;
    s.run(json!({"op":"set_columns","table":"d.stock","user":"worker","read":["id","n"],"write":["n"]}))?;
    let mut worker = db.login("worker", PW)?;
    assert_eq!(
        worker.sql("update d.stock as x set n=x.n+1 where x.id=3", V::Null)?["affected"],
        0
    );
    assert!(matches!(
        worker.sql(
            "update d.stock as x set n=1 where x.id=99 and x.secret=5",
            V::Null
        ),
        Err(Error::Denied)
    ));
    assert_eq!(
        worker.sql("update d.stock as s set n=@v all", json!({"v":7}))?["affected"],
        2
    );
    assert_eq!(
        s.sql("select n from d.stock where id=3", V::Null)?,
        json!([{"n":5}])
    );
    for sql in [
        "update d.stock as x set n=0 where x.secret=5",
        "update d.stock as x set secret=99 all",
        "delete from d.stock as x all",
    ] {
        assert!(matches!(worker.sql(sql, V::Null), Err(Error::Denied)));
    }
    let rows = (-512..=512).map(|id| json!([id, id])).collect::<Vec<_>>();
    s.sql(
        "bulk insert into d.orders(id,qty) values @rows",
        json!({"rows":rows}),
    )?;
    assert!(
        s.sql("update d.orders as x set qty=0 all", V::Null)
            .is_err()
    );
    assert!(s.sql("delete from d.orders as x all", V::Null).is_err());
    assert_eq!(
        s.sql("select count(*) as n from d.orders where qty<>0", V::Null)?,
        json!([{"n":1024}])
    );
    assert_eq!(
        s.sql("delete from d.orders as x where x.qty<0", V::Null)?["affected"],
        512
    );
    Ok(())
}

#[test]
fn signed_integer_pages_match_sorted_results() -> Result<()> {
    let (_tmp, _db, mut s) = fixture()?;
    let rows = (-1500..=1500).map(|id| json!([id, id])).collect::<Vec<_>>();
    s.sql(
        "bulk insert into d.orders(id,qty) values @rows",
        json!({"rows":rows}),
    )?;
    for direction in ["asc", "desc"] {
        let sql = format!("select id,qty from d.orders order by id {direction} limit 4000");
        let all = s.sql(&sql, V::Null)?;
        for offset in [1, 1498, 2999, 3001, 3002] {
            let page = s.sql(
                &format!(
                    "select id,qty from d.orders order by id {direction} limit 5 offset {offset}"
                ),
                V::Null,
            )?;
            assert_eq!(
                page,
                V::Array(
                    all.as_array()
                        .unwrap()
                        .iter()
                        .skip(offset)
                        .take(5)
                        .cloned()
                        .collect()
                )
            );
        }
    }
    assert_eq!(
        s.sql(
            "select id from d.orders where id>0 order by id limit 1 offset 9",
            V::Null
        )?,
        json!([{"id":10}])
    );
    Ok(())
}

#[test]
fn set_probe_rechecks_guards_and_falls_back_on_multiple_matches() -> Result<()> {
    let (_tmp, _db, mut s) = fixture()?;
    s.sql("create index hub on d.stock(hub)", V::Null)?;
    s.prepare(
        "move",
        "update d.stock as x set n=x.n+@inc,hub=@next where x.hub=@hub and x.n>=@min",
    )?;
    for (hub, next, min, count) in [(1, 2, 20, 0), (1, 2, 10, 1), (2, 3, 0, 2), (2, 4, 0, 0)] {
        let result =
            s.execute_prepared("move", json!({"inc":1, "hub":hub, "min":min, "next":next}))?;
        assert_eq!(result["affected"], count);
    }
    assert_eq!(
        s.sql("select id,n,hub from d.stock order by id", V::Null)?,
        json!([{"id":1,"n":12,"hub":3},{"id":2,"n":2,"hub":3}])
    );
    assert_eq!(
        s.sql(
            "update d.stock as x set n=0 where x.id=1 or x.hub=3",
            V::Null
        )?["affected"],
        2
    );
    assert!(
        s.run(json!({"op":"update_set","table":"d.stock","row":{"n":9},
        "where":[["id","=",1]],"logic":[0,1]}))
            .is_err()
    );
    assert_eq!(
        s.sql("select n from d.stock where id=1", V::Null)?,
        json!([{"n":0}])
    );
    Ok(())
}

#[test]
fn prepared_set_rebinds_keys_and_rechecks_disjunctions() -> Result<()> {
    let (_tmp, _db, mut s) = fixture()?;
    let plan = s.sql(
        "explain select n from d.stock where id=1 and (n=1 or n=10)",
        V::Null,
    )?;
    assert_eq!(plan["access"], "id", "{plan}");
    s.prepare(
        "adjust",
        "update d.stock as x set n=x.n+@inc where x.id=@id and (x.n=@expected or x.hub=2)",
    )?;
    for (id, expected, inc, affected) in [(1, 10, 5, 1), (1, 10, 2, 0), (2, 10, 7, 1), (3, 1, 1, 0)]
    {
        let result =
            s.execute_prepared("adjust", json!({"id":id,"expected":expected,"inc":inc}))?;
        assert_eq!(result["affected"], affected);
    }
    assert!(
        s.execute_prepared("adjust", json!({"id":1,"inc":1}))
            .is_err()
    );
    assert_eq!(
        s.sql(
            "select n from d.stock where (id=1 and n=15) or (id=2 and n=8) order by n",
            V::Null
        )?,
        json!([{"n":8},{"n":15}])
    );
    s.prepare(
        "remove",
        "delete from d.stock as x where (x.n=@n or x.hub=1) and x.id=@id",
    )?;
    assert_eq!(
        s.execute_prepared("remove", json!({"id":2,"n":15}))?["affected"],
        0
    );
    assert_eq!(
        s.execute_prepared("remove", json!({"id":1,"n":8}))?["affected"],
        1
    );
    Ok(())
}

#[test]
fn guarded_sets_revalidate_and_replay() -> Result<()> {
    let (_tmp, db, mut a) = fixture()?;
    let mut b = db.login("admin", PW)?;
    let guarded = "update d.stock as x set n=x.n+1 where x.id=1 and x.n=10";
    a.sql("begin", V::Null)?;
    assert_eq!(a.sql(guarded, V::Null)?["affected"], 1);
    assert_eq!(b.sql(guarded, V::Null)?["affected"], 1);
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    assert_eq!(a.sql(guarded, V::Null)?["affected"], 0);
    let q = json!({"op":"update_set","table":"d.stock","operation_id":"adjust","all":true,"row":{},"add":{"n":1}});
    for _ in 0..2 {
        assert_eq!(a.run(q.clone())?["affected"], 2);
    }
    assert_eq!(
        a.sql("select n from d.stock order by n", V::Null)?,
        json!([{"n":2},{"n":12}])
    );
    assert!(
        a.run(json!({"op":"delete_set","table":"d.stock","all":true,"limit":1}))
            .is_err()
    );
    Ok(())
}

#[test]
fn large_integer_pages_match_signed_order_on_disk() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql("create table d.large(id bigint primary key,n int)", V::Null)?;
    let mut ids = vec![i64::MIN, i64::MAX];
    ids.extend(-35000i64..35000);
    for chunk in ids.chunks(4000) {
        let rows = chunk.iter().map(|id| json!([id, 3])).collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.large(id,n) values @rows",
            json!({"rows":rows}),
        )?;
    }
    s.checkpoint()?;
    s.sql("delete from d.large where id=5", V::Null)?;
    ids.retain(|id| *id != 5);
    s.sql("insert into d.large(id,n) values(-123456789,3)", V::Null)?;
    ids.push(-123456789);
    ids.sort_unstable();
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.integrity()?;
    for dir in ["asc", "desc"] {
        let sql = format!("select id,n from d.large order by id {dir} limit 19 offset @offset");
        assert_eq!(
            s.sql(&format!("explain {sql}"), json!({"offset":66000}))?["sort"],
            "persistent_rank"
        );
        for offset in [1, 255, 512, 24997, 34995, 35008, 65536, 69995, 70002] {
            let expected = ids
                .iter()
                .skip(offset)
                .take(19)
                .map(|id| json!({"id":id,"n":3}))
                .collect::<Vec<_>>();
            assert_eq!(s.sql(&sql, json!({"offset":offset}))?, V::Array(expected));
        }
        ids.reverse();
    }
    Ok(())
}

#[test]
fn composite_versions_recover_and_guard_exact_rows() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql("create table d.items(site int,code text,n int,v bigint generated always as rowversion,primary key(site,code))",V::Null)?;
    let insert = "insert into d.items(site,code,n) values(@site,'same',4) returning v";
    assert_eq!(s.sql(insert, json!({"site":1}))?["version"], 1);
    assert_eq!(s.sql(insert, json!({"site":2}))?["version"], 2);
    assert!(s.sql("update d.items as x set v=42 all", V::Null).is_err());
    assert!(
        s.sql(
            "insert into d.items(site,code,v) values(3,'bad',99)",
            V::Null
        )
        .is_err()
    );
    assert!(
        s.sql("update d.items as x set n=9 all returning v", V::Null)
            .is_err()
    );
    let update = "update d.items as x set n=8 where site=1 and code='same' and v=@v returning v";
    s.sql("begin", V::Null)?;
    assert_eq!(s.sql(update, json!({"v":1}))?["version"], 3);
    s.sql("rollback", V::Null)?;
    s.checkpoint()?;
    // The rollback consumed a reservation but did not change the stored token.
    assert_eq!(s.sql(update, json!({"v":1}))?["version"], 4);
    assert_eq!(s.sql(update, json!({"v":1}))?, json!({"affected":0}));
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select n,v from d.items order by v", V::Null)?,
        json!([{"n":4,"v":2},{"n":8,"v":4}])
    );
    assert_eq!(s.sql(update, json!({"v":4}))?["version"], 5);
    s.sql("delete from d.items as x where x.site=1", V::Null)?;
    assert_eq!(s.sql(insert, json!({"site":1}))?["version"], 6);
    assert_eq!(s.sql(update, json!({"v":5}))?, json!({"affected":0}));
    assert!(
        s.sql(
            "alter table d.items add column v2 bigint generated always as rowversion",
            V::Null
        )
        .is_err()
    );
    s.run(json!({"op":"user","user":"worker","password":PW}))?;
    s.sql("grant rw on d.items to worker", V::Null)?;
    s.run(json!({"op":"set_columns","table":"d.items","user":"worker","read":["site","code","n"],"write":["n"]}))?;
    let mut limited = db.login("worker", PW)?;
    assert!(matches!(
        limited.sql(
            "update d.items as x set n=3 where site=2 returning v",
            V::Null
        ),
        Err(Error::Denied)
    ));
    s.sql("begin", V::Null)?;
    assert_eq!(s.sql(update, json!({"v":6}))?["version"], 7);
    s.sql("commit", V::Null)?;
    s.integrity()?;
    Ok(())
}

#[test]
fn version_backfill_is_atomic_replayable_and_idempotent() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    let alter =
        "alter table d.stock add column if not exists v bigint generated always as rowversion";
    let query = "select id,v from d.stock order by id";
    let rows = json!([{"id":1,"v":1},{"id":2,"v":2}]);
    s.sql("begin", V::Null)?;
    s.sql(alter, V::Null)?;
    assert_eq!(s.sql(query, V::Null)?, rows);
    s.sql("rollback", V::Null)?;
    assert!(s.sql(query, V::Null).is_err());
    s.checkpoint()?;
    s.sql(alter, V::Null)?;
    assert_eq!(s.sql(alter, V::Null)?, false);
    assert!(matches!(
        s.sql(
            "alter table d.stock add column if not exists v bigint not null",
            V::Null
        ),
        Err(Error::SchemaMismatch)
    ));
    assert!(
        s.sql(
            "alter table d.stock add column wrong int generated always as rowversion",
            V::Null
        )
        .is_err()
    );
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.sql(query, V::Null)?, rows);
    assert_eq!(
        s.sql(
            "update d.stock as x set n=40 where id=2 and v=2 returning v",
            V::Null
        )?["version"],
        3
    );
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql(
            "insert into d.stock(id,org) values(3,'west') returning v",
            V::Null
        )?["version"],
        4
    );
    s.integrity()?;
    Ok(())
}

#[test]
fn guarded_commit_merges_disjoint_updates_but_checks_rows_and_foreign_keys() -> Result<()> {
    let (_tmp, db, mut a) = fixture()?;
    let mut b = db.login("admin", PW)?;
    a.sql(
        "create table d.p(id int primary key,n int,v bigint generated always as rowversion)",
        V::Null,
    )?;
    a.sql(
        "create table d.c(id int primary key,pid int,foreign key(pid) references d.p(id))",
        V::Null,
    )?;
    a.sql("insert into d.p(id,n) values(1,1),(2,2)", V::Null)?;
    let guarded = "update d.p as x set n=9 where id=1 and v=1 returning v";
    a.sql("begin", V::Null)?;
    assert_eq!(a.sql(guarded, V::Null)?["version"], 3);
    b.sql("update d.stock set n=3 where id=1", V::Null)?;
    a.sql("commit", V::Null)?;
    assert_eq!(
        a.sql("select v from d.p where id=1", V::Null)?,
        json!([{"v":3}])
    );
    a.sql("begin", V::Null)?;
    a.sql(
        "update d.p as x set n=2 where id=1 and v=3 returning v",
        V::Null,
    )?;
    b.sql("update d.p set n=4 where id=2", V::Null)?;
    a.sql("commit", V::Null)?;
    assert_eq!(
        a.sql("select id,n,v from d.p order by id", V::Null)?,
        json!([{"id":1,"n":2,"v":4},{"id":2,"n":4,"v":5}])
    );
    a.sql("begin", V::Null)?;
    a.sql("update d.p as x set n=3 where id=1 and v=4", V::Null)?;
    b.sql("update d.p set n=5 where id=1", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("delete from d.p as x where id=1 and v=7", V::Null)?;
    b.sql("insert into d.c(id,pid) values(5,1)", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    b.integrity()?;
    Ok(())
}

#[test]
fn signed_secondary_ranges_survive_writes_and_reopen() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql(
        "create table d.scores(id bigint primary key,n bigint not null)",
        V::Null,
    )?;
    let mut scores = (-4000i64..4000).map(|id| (id, id / 4)).collect::<Vec<_>>();
    for chunk in scores.chunks(1000) {
        s.sql(
            "bulk insert into d.scores(id,n) values @rows",
            json!({"rows":chunk}),
        )?;
    }
    s.sql("create index ranked on d.scores(n)", V::Null)?;
    s.checkpoint()?;
    s.sql("update d.scores set n=55 where id=-123", V::Null)?;
    s.sql("delete from d.scores where id=40", V::Null)?;
    scores.retain(|(id, _)| *id != 40 && *id != -123);
    scores.push((-123, 55));
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.integrity()?;
    for (col, pos) in [("id", 0), ("n", 1)] {
        for (lo, hi) in [
            (-991, 901),
            (-100, -9),
            (-2, 2),
            (0, 100),
            (9, 1000),
            (10, 9),
            (i64::MIN, i64::MAX),
        ] {
            let mut values = scores
                .iter()
                .map(|(id, n)| if pos == 0 { *id } else { *n })
                .filter(|v| *v >= lo && *v <= hi)
                .collect::<Vec<_>>();
            values.sort_unstable();
            for dir in ["asc", "desc"] {
                let sql = format!(
                    "select {col} from d.scores where {col}>=@lo and {col}<=@hi order by {col} {dir} limit 31 offset @skip"
                );
                for skip in [1, 256, 987, 4001] {
                    let args = json!({"lo":lo,"hi":hi,"skip":skip});
                    let plan = s.sql(&format!("explain {sql}"), args.clone())?;
                    assert_eq!(plan["rank_filtered"], true, "{plan}");
                    let expected = values
                        .iter()
                        .skip(skip)
                        .take(31)
                        .map(|v| json!({(col):v}))
                        .collect::<Vec<_>>();
                    assert_eq!(
                        s.sql(&sql, args)?,
                        V::Array(expected),
                        "{col} {dir} {lo} {hi} {skip}"
                    );
                }
                values.reverse();
            }
        }
    }
    let plan = s.sql(
        "explain select n from d.scores where n<0 or n>20 order by n limit 3 offset 20",
        V::Null,
    )?;
    assert_ne!(plan["rank_filtered"], true);
    Ok(())
}

fn wait_job(s: &mut Session, id: &V) -> Result<V> {
    for _ in 0..500 {
        let result = s.run(json!({"op":"schema_job","job":id}))?;
        if result["state"] != "running" {
            return Ok(result);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("job timeout")
}

#[test]
fn version_batches_resume_after_checkpoint_with_foreground_writes() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql(
        "insert into d.stock(id,org) values(3,'a'),(4,'b'),(5,'c')",
        V::Null,
    )?;
    let cmd = json!({"op":"start_alter","sql":"alter table d.stock add column v bigint generated always as rowversion","online":true,"batch_size":2,"max_batches":1});
    let id = s.run(cmd.clone())?["job"].clone();
    let state = wait_job(&mut s, &id)?;
    assert_eq!(state["state"], "interrupted", "{state}");
    assert_eq!(state["catch_up_rounds"], 1);
    assert_eq!(
        s.sql("select id,v from d.stock order by id", V::Null)?,
        json!([{"id":1,"v":1},{"id":2,"v":2},{"id":3,"v":0},{"id":4,"v":0},{"id":5,"v":0}])
    );
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert!(s.run(cmd).is_err());
    let saved = s.sql(
        "update d.stock as x set n=888 where id=4 and v=0 returning v",
        V::Null,
    )?;
    assert_eq!(saved["version"], 3);
    s.sql("delete from d.stock where id=2", V::Null)?;
    s.sql("insert into d.stock(id,org) values(-1,'d')", V::Null)?;
    s.run(json!({"op":"resume_job","job":id}))?;
    let end = wait_job(&mut s, &id)?;
    assert_eq!(end["state"], "completed", "{end}");
    assert_eq!(end["catch_up_rounds"], 3);
    assert_eq!(
        s.sql("select id,v from d.stock order by id", V::Null)?,
        json!([{"id":-1,"v":4},{"id":1,"v":1},{"id":3,"v":5},{"id":4,"v":3},{"id":5,"v":7}])
    );
    assert!(s.run(json!({"op":"resume_job","job":id})).is_err());
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select n,v from d.stock where id=4", V::Null)?,
        json!([{"n":888,"v":3}])
    );
    s.integrity()?;
    Ok(())
}

#[test]
fn cancelled_backfill_can_be_readmitted_without_replacing_tokens() -> Result<()> {
    let (_tmp, db, mut s) = fixture()?;
    let cmd = json!({"op":"start_alter","sql":"alter table d.stock add column if not exists v bigint generated always as rowversion","online":true,"batch_size":1,"max_batches":1});
    let mut invalid = cmd.clone();
    invalid["batch_size"] = json!(513);
    assert!(s.run(invalid).is_err());
    s.run(json!({"op":"user","user":"observer","password":PW}))?;
    let mut observer = db.login("observer", PW)?;
    assert!(matches!(observer.run(cmd.clone()), Err(Error::Denied)));
    let id = s.run(cmd.clone())?["job"].clone();
    assert_eq!(wait_job(&mut s, &id)?["state"], "interrupted");
    assert!(
        s.sql("create index premature on d.stock(v)", V::Null)
            .is_err()
    );
    assert_eq!(
        s.run(json!({"op":"cancel_schema","job":id}))?["cancelled"],
        true
    );
    let mut fresh = cmd;
    fresh["max_batches"] = json!(10);
    let next = s.run(fresh)?["job"].clone();
    assert_eq!(wait_job(&mut s, &next)?["state"], "completed");
    assert_eq!(
        s.sql("select v from d.stock where id=1", V::Null)?,
        json!([{"v":1}])
    );
    assert!(
        s.sql("select id from d.stock where v=0", V::Null)?
            .as_array()
            .unwrap()
            .is_empty()
    );
    s.sql("create index ready on d.stock(v)", V::Null)?;
    s.integrity()?;
    Ok(())
}

#[test]
fn tuple_order_matches_numeric_sort_across_writes_and_checkpoints() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql(
        "create table d.multi(id bigint primary key,site int not null,score bigint not null)",
        V::Null,
    )?;
    s.sql("create index site_score on d.multi(site,score)", V::Null)?;
    s.sql(
        "create table d.pair(site int,score bigint,primary key(site,score))",
        V::Null,
    )?;
    let mut records = (-4000i64..4000)
        .map(|id| (id % 3, id / 4, id))
        .collect::<Vec<_>>();
    records.push((1, i64::MIN, 10001));
    records.push((1, i64::MAX, 10002));
    for chunk in records.chunks(1000) {
        s.sql(
            "bulk insert into d.multi(site,score,id) values @r",
            json!({"r":chunk}),
        )?;
        let pairs = chunk
            .iter()
            .map(|(site, _, id)| json!([site, id]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.pair(site,score) values @r",
            json!({"r":pairs}),
        )?;
    }
    s.checkpoint()?;
    s.sql("update d.multi set score=250 where id=55", V::Null)?;
    s.sql("delete from d.multi where id=-3", V::Null)?;
    records.retain(|r| r.2 != 55 && r.2 != -3);
    records.push((1, 250, 55));
    s.checkpoint()?;
    s.sql(
        "insert into d.multi(id,site,score) values(9000,1,-17)",
        V::Null,
    )?;
    records.push((1, -17, 9000));
    records.sort();
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.integrity()?;
    for (filter, order, reverse) in [
        ("", "site,score,id", false),
        (
            "where site=1 and score>=20 and score<950",
            "score desc,id desc",
            true,
        ),
        (
            "where site>=-1 and site<=1 and score<50",
            "site,score,id",
            false,
        ),
    ] {
        let mut selected = records
            .iter()
            .filter(|(site, n, _)| {
                if filter.is_empty() {
                    true
                } else if reverse {
                    *site == 1 && *n >= 20 && *n < 950
                } else {
                    (-1..=1).contains(site) && *n < 50
                }
            })
            .collect::<Vec<_>>();
        if reverse {
            selected.reverse()
        }
        for skip in [1, 257, 600, 2199, 7500, 8001] {
            let sql = format!(
                "select site,score,id from d.multi {filter} order by {order} limit 39 offset {skip}"
            );
            assert_eq!(
                s.sql(&format!("explain {sql}"), V::Null)?["sort"],
                "composite_rank"
            );
            let expected = selected
                .iter()
                .skip(skip)
                .take(39)
                .map(|(a, b, c)| json!({"site":a,"score":b,"id":c}))
                .collect::<Vec<_>>();
            assert_eq!(s.sql(&sql, V::Null)?, V::Array(expected), "{sql}");
        }
    }
    let sql = "select site,score from d.pair where site=1 order by score limit 2 offset 100";
    assert_eq!(
        s.sql(&format!("explain {sql}"), V::Null)?["sort"],
        "composite_rank"
    );
    assert_eq!(
        s.sql(sql, V::Null)?,
        json!([{"site":1,"score":301},{"site":1,"score":304}])
    );
    for mask in 1..7 {
        let mut expected = records.clone();
        let dir = |bit| if mask & bit != 0 { "desc" } else { "asc" };
        expected.sort_by(|a, b| {
            let cmp = |x: i64, y: i64, bit| {
                if mask & bit != 0 {
                    y.cmp(&x)
                } else {
                    x.cmp(&y)
                }
            };
            cmp(a.0, b.0, 1)
                .then(cmp(a.1, b.1, 2))
                .then(cmp(a.2, b.2, 4))
        });
        for skip in [1, 255, 1705, 3999, 7256, 8000] {
            let sql = format!(
                "select site,score,id from d.multi order by site {},score {},id {} limit 31 offset {skip}",
                dir(1),
                dir(2),
                dir(4)
            );
            assert_eq!(
                s.sql(&format!("explain {sql}"), V::Null)?["sort"],
                "composite_rank"
            );
            let page = expected
                .iter()
                .skip(skip)
                .take(31)
                .map(|(a, b, c)| json!({"site":a,"score":b,"id":c}))
                .collect::<Vec<_>>();
            assert_eq!(s.sql(&sql, V::Null)?, V::Array(page), "{sql}");
        }
    }
    for order in ["score,site", "score desc,id asc"] {
        assert_ne!(
            s.sql(
                &format!(
                    "explain select site,score from d.multi order by {order} limit 1 offset 9"
                ),
                V::Null
            )?["sort"],
            "composite_rank"
        );
    }
    Ok(())
}

#[test]
fn concurrent_unique_targets_are_rechecked_as_complete_tuples() -> Result<()> {
    let (tmp, db, mut a) = fixture()?;
    let mut b = db.login("admin", PW)?;
    a.sql("create table d.aliases(id int primary key,site int not null,code text not null,v bigint generated always as rowversion,unique(site,code))",V::Null)?;
    a.sql(
        "insert into d.aliases(id,site,code) values(1,1,'a'),(2,1,'b'),(3,2,'a')",
        V::Null,
    )?;
    a.sql("begin", V::Null)?;
    a.sql(
        "update d.aliases as x set code='new' where id=1 and v=1",
        V::Null,
    )?;
    b.sql("update d.aliases set code='new' where id=3", V::Null)?;
    a.sql("commit", V::Null)?;
    a.sql("begin", V::Null)?;
    a.sql("update d.aliases set code='race' where id=1", V::Null)?;
    b.sql("update d.aliases set code='race' where id=2", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("update d.aliases set code='moved' where id=1", V::Null)?;
    a.sql("update d.aliases set code='new' where id=2", V::Null)?;
    b.sql("update d.aliases set code='another' where id=3", V::Null)?;
    a.sql("commit", V::Null)?;
    drop((a, b, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut a = db.login("admin", PW)?;
    assert_eq!(
        a.sql("select id,code from d.aliases order by id", V::Null)?,
        json!([{"id":1,"code":"moved"},{"id":2,"code":"new"},{"id":3,"code":"another"}])
    );
    a.integrity()?;
    Ok(())
}

#[test]
fn unique_migration_checks_existing_values_and_replays_atomically() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql(
        "create table d.labels(id int primary key,site int,code text)",
        V::Null,
    )?;
    s.sql(
        "insert into d.labels(id,site,code) values(1,1,'x'),(2,1,'x'),(3,2,null),(4,2,null)",
        V::Null,
    )?;
    let q = json!({"op":"migrate","version":1,"name":"unique_labels","statements":["alter table d.labels add constraint uq_labels unique(site,code)"]});
    assert!(matches!(s.run(q.clone()), Err(Error::DuplicateKey)));
    assert_eq!(s.sql("show migrations", V::Null)?, json!([]));
    s.sql("create index ix on d.labels(site,code)", V::Null)?;
    s.sql("update d.labels set site=2 where id=2", V::Null)?;
    s.sql("begin", V::Null)?;
    s.sql("alter table d.labels add unique(site,code)", V::Null)?;
    let mut other = db.login("admin", PW)?;
    other.sql("update d.labels set site=1 where id=2", V::Null)?;
    assert!(matches!(s.sql("commit", V::Null), Err(Error::Conflict)));
    other.sql("update d.labels set site=2 where id=2", V::Null)?;
    assert_eq!(s.run(q.clone())?["applied"], true);
    assert_eq!(s.run(q.clone())?["applied"], false);
    assert!(matches!(
        s.sql("drop index ix on d.labels", V::Null),
        Err(Error::DependencyExists)
    ));
    s.checkpoint()?;
    assert!(matches!(
        s.sql("alter table d.stock add unique(sku)", V::Null),
        Err(Error::DuplicateKey)
    ));
    s.sql("update d.stock set sku='desk' where id=2", V::Null)?;
    s.sql("alter table d.stock add unique(sku)", V::Null)?;
    drop((s, other, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(q)?["applied"], false);
    assert!(matches!(
        s.sql("update d.labels set site=1 where id=2", V::Null),
        Err(Error::DuplicateKey)
    ));
    assert!(matches!(
        s.sql(
            "insert into d.stock(id,sku,org) values(3,'chair','east')",
            V::Null
        ),
        Err(Error::DuplicateKey)
    ));
    s.integrity()?;
    Ok(())
}

#[test]
fn versioned_atomic_rolls_back_stale_steps_and_recovers_receipts() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql("create table d.items(site int,code text,n int,v bigint generated always as rowversion,primary key(site,code))",V::Null)?;
    let q = json!({"op":"atomic","versions":true,"operation_id":"version-test","commands":[
        {"op":"insert","table":"d.items","row":{"site":1,"code":"x","n":1},"returning":"v"},
        {"op":"insert","table":"d.orders","row":{"id":2,"qty":2}},
        {"op":"insert","table":"d.items","row":{"site":2,"code":"x","n":2},"returning":"v"}
    ]});
    let result = s.run(q.clone())?;
    assert_eq!(result, json!({"applied":3,"versions":[1,null,2]}));
    let step = |site, version| json!({"op":"update","table":"d.items","key_columns":"site,code","id":[site,"x"],"equals":{"v":version},"row":{"n":9},"returning":"v"});
    let mut batch = json!({"op":"atomic","versions":true,"commands":[step(1,1),step(2,1)]});
    assert!(matches!(
        s.run(batch.clone()),
        Err(Error::GuardFailed { step: Some(1), .. })
    ));
    assert_eq!(
        s.sql("select n,v from d.items order by v", V::Null)?,
        json!([{"n":1,"v":1},{"n":2,"v":2}])
    );
    batch["commands"][1] = step(2, 2);
    for (field, val) in [
        ("key_columns", json!("code,site")),
        ("returning", json!("n")),
        ("row", json!({"site":3})),
        ("op", json!("delete")),
    ] {
        let mut bad = batch.clone();
        bad["commands"][0][field] = val;
        assert!(s.run(bad).is_err());
    }
    let saved = s.run(batch)?;
    assert!(saved["versions"][0].as_i64().unwrap() > 2);
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(q)?, result);
    assert_eq!(
        s.sql("select site,v from d.items order by site", V::Null)?,
        json!([{"site":1,"v":saved["versions"][0]},{"site":2,"v":saved["versions"][1]}])
    );
    Ok(())
}

#[test]
fn generated_batch_dependencies_and_guarded_deletes() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    s.sql("create table d.p(id bigserial primary key,n int)", V::Null)?;
    s.sql("create table d.c(id bigserial primary key,pid bigint,n int,foreign key(pid) references d.p(id))",V::Null)?;
    let q = json!({"op":"atomic","versions":true,"operation_id":"graph-1","commands":[
        {"op":"insert","table":"d.p","identity":"id","row":{"n":3}},
        {"op":"insert","table":"d.c","identity":"id","row":{"n":4},"references":{"pid":0}}
    ]});
    for (col, val) in [
        ("references", json!({"pid":1})),
        ("references", json!({"n":0})),
        ("row", json!({"pid":1})),
        ("identity_type", json!("int")),
    ] {
        let mut bad = q.clone();
        bad["commands"][1][col] = val;
        assert!(s.run(bad).is_err());
    }
    let out = s.run(q.clone())?;
    assert_eq!(out["identities"], json!([1, 1]));
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(q)?, out);
    let mut delete = json!({"op":"atomic","versions":true,"commands":[
        {"op":"delete","table":"d.c","key_columns":"id","id":1,"equals":{"pid":1}},
        {"op":"delete","table":"d.p","key_columns":"id","id":1,"equals":{"n":1}}
    ]});
    assert!(matches!(
        s.run(delete.clone()),
        Err(Error::GuardFailed { step: Some(1), .. })
    ));
    assert_eq!(s.sql("select pid from d.c", V::Null)?, json!([{"pid":1}]));
    delete["commands"][1]["equals"] = json!({});
    assert_eq!(s.run(delete)?["applied"], 2);
    assert_eq!(s.sql("select id from d.c", V::Null)?, json!([]));
    Ok(())
}

#[test]
fn transaction_frames_and_composite_dependencies() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    let mut observer = db.login("admin", PW)?;
    s.sql("create table d.p(id bigserial primary key,n int)", V::Null)?;
    s.sql("create table d.m(pid bigint,code int,primary key(pid,code),foreign key(pid) references d.p(id))",V::Null)?;
    s.sql("create table d.c(id int primary key,a bigint,b int,foreign key(a,b) references d.m(pid,code))",V::Null)?;
    let q = json!({"op":"atomic","versions":true,"commands":[
        {"op":"insert","table":"d.p","identity":"id","row":{"n":3}},
        {"op":"insert","table":"d.m","references":{"pid":0},"row":{"code":9}},
        {"op":"insert","table":"d.c","references":{"a":1,"b":1},"row":{"id":1}}
    ]});
    for refs in [json!({"a":1}), json!({"a":0,"b":1}), json!({"a":2,"b":2})] {
        let mut bad = q.clone();
        bad["commands"][2]["references"] = refs;
        assert!(s.run(bad).is_err());
    }
    let read = "select a,b from d.c";
    s.sql("begin", V::Null)?;
    s.run(q.clone())?;
    assert_eq!(s.sql(read, V::Null)?, json!([{"a":1,"b":9}]));
    assert_eq!(observer.sql(read, V::Null)?, json!([]));
    assert!(s.run(q.clone()).is_err());
    assert!(s.sql("commit", V::Null).is_err());
    assert_eq!(observer.sql(read, V::Null)?, json!([]));
    s.sql("begin", V::Null)?;
    s.run(q)?;
    s.run(json!({"op":"atomic","versions":true,"commands":[{"op":"insert","table":"d.orders","row":{"id":7,"qty":2}}]}))?;
    s.sql("commit", V::Null)?;
    drop((s, observer, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.sql(read, V::Null)?, json!([{"a":1,"b":9}]));
    assert_eq!(
        s.sql("select id from d.orders", V::Null)?,
        json!([{"id":7}])
    );
    Ok(())
}

#[test]
fn nested_savepoints_require_recovery_before_commit() -> Result<()> {
    let (tmp, db, mut s) = fixture()?;
    assert!(s.sql("savepoint a", V::Null).is_err());
    s.sql("begin", V::Null)?;
    s.sql("insert into d.orders(id,qty) values(1,10)", V::Null)?;
    s.sql("savepoint a", V::Null)?;
    s.sql("insert into d.orders(id,qty) values(2,20)", V::Null)?;
    s.sql("savepoint b", V::Null)?;
    s.sql("insert into d.orders(id,qty) values(3,30)", V::Null)?;
    assert!(
        s.sql("insert into d.orders(id,qty) values(1,40)", V::Null)
            .is_err()
    );
    assert!(s.sql("commit", V::Null).is_err());
    assert!(s.sql("release savepoint b", V::Null).is_err());
    s.sql("rollback to b", V::Null)?;
    assert_eq!(
        s.sql("select id from d.orders order by id", V::Null)?,
        json!([{"id":1},{"id":2}])
    );
    s.sql("rollback to savepoint a", V::Null)?;
    assert!(s.sql("rollback to b", V::Null).is_err());
    s.sql("insert into d.orders(id,qty) values(4,40)", V::Null)?;
    s.sql("rollback to a", V::Null)?;
    s.sql("release a", V::Null)?;
    assert!(s.sql("rollback to a", V::Null).is_err());
    s.sql("insert into d.orders(id,qty) values(5,50)", V::Null)?;
    s.sql("commit", V::Null)?;
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select id from d.orders order by id", V::Null)?,
        json!([{"id":1},{"id":5}])
    );
    Ok(())
}

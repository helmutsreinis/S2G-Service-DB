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
    assert_eq!(s.sql(update, json!({"v":1}))?["version"], 3);
    assert_eq!(s.sql(update, json!({"v":1}))?, json!({"affected":0}));
    drop((s, db));
    let db = Database::open(tmp.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select n,v from d.items order by v", V::Null)?,
        json!([{"n":4,"v":2},{"n":8,"v":3}])
    );
    assert_eq!(s.sql(update, json!({"v":3}))?["version"], 4);
    s.sql("delete from d.items as x where x.site=1", V::Null)?;
    assert_eq!(s.sql(insert, json!({"site":1}))?["version"], 5);
    assert_eq!(s.sql(update, json!({"v":4}))?, json!({"affected":0}));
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
    assert_eq!(s.sql(update, json!({"v":5}))?["version"], 6);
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
fn guarded_commit_ignores_unrelated_writes_but_checks_clock_and_foreign_keys() -> Result<()> {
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
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    a.sql("begin", V::Null)?;
    a.sql("delete from d.p as x where id=1 and v=3", V::Null)?;
    b.sql("insert into d.c(id,pid) values(5,1)", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    b.integrity()?;
    Ok(())
}

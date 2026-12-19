use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated unit tests only";

#[cfg(feature = "network")]
#[test]
fn old_certificate_handle_keeps_its_snapshot() -> Result<()> {
    use std::io::Read;
    if std::env::var_os("PULSE_TLS_CERT_DER").is_some() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("server.der");
    pulsedb::net::tls(dir.path())?;
    let old = std::fs::read(&path)?;
    let mut held = std::fs::File::open(&path)?;
    pulsedb::net::tls(dir.path())?;
    let mut snapshot = vec![];
    held.read_to_end(&mut snapshot)?;
    assert_eq!(snapshot, old);
    let new = std::fs::read(path)?;
    assert!(!new.is_empty());
    assert_ne!(new, old);
    Ok(())
}

#[test]
fn membership_uses_exact_keys_with_limits_and_visibility() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("db"), PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.items(id bigint primary key, tag text, tenant text not null, cost int)",
        "create index tags on d.items(tag)",
        "insert into d.items(id,tag,tenant,cost) values(1,'a','one',1),(2,'b','two',2),(3,'a','one',3),(4,null,'one',4),(9007199254740993,'b','one',5)",
    ] {
        a.sql(sql, V::Null)?;
    }
    a.run(json!({"op":"user","user":"viewer","password":PW}))?;
    a.sql("grant rw on d.items to viewer", V::Null)?;
    a.run(json!({"op":"protect_table","table":"d.items","column":"tenant"}))?;
    a.run(json!({"op":"set_tenant","user":"viewer","tenant":"one"}))?;
    a.run(json!({"op":"set_columns","table":"d.items","user":"viewer","read":["id","tag"],"write":["tag"]}))?;
    a.checkpoint()?;
    let mut s = db.login("viewer", PW)?;
    let sql = "select id from d.items where tag in ('b',@tag,NULL,'a') order by id";
    let args = json!({"tag":"a"});
    let plan = s.sql(&format!("explain {sql}"), args.clone())?;
    assert_eq!(plan["access"], "tag");
    assert_eq!(plan["probes"], 2);
    assert_eq!(
        s.sql(sql, args)?,
        json!([{"id":1},{"id":3},{"id":9007199254740993i64}])
    );
    assert_eq!(
        s.sql(
            "select count(*) as n from d.items where id in (1,1,2,3) and tag in ('a','b')",
            V::Null
        )?,
        json!([{"n":2}])
    );
    assert_eq!(
        s.sql("select id from d.items where tag in (null)", V::Null)?,
        json!([])
    );
    assert_eq!(
        s.sql(
            "select id from d.items where id in (9007199254740992,9007199254740993)",
            V::Null
        )?,
        json!([{"id":9007199254740993i64}])
    );
    assert!(matches!(
        s.sql("select id from d.items where cost in (1)", V::Null),
        Err(Error::Denied)
    ));
    for args in ["".to_string(), "'1'".into(), vec!["1"; 129].join(",")] {
        assert!(
            s.sql(
                &format!("select id from d.items where id in ({args})"),
                V::Null
            )
            .is_err()
        );
    }
    assert!(
        s.sql("update d.items set cost=cost+1 where id=1", V::Null)
            .is_err()
    );
    Ok(())
}

#[test]
fn checked_increments_serialize_replay_and_roll_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Database::create(&path, PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.c(id int primary key, category text, shard int, n bigint, small int)",
        "create index pair on d.c(category,shard)",
        "insert into d.c(id,category,shard,n,small) values(1,'x',2,0,2147483647),(2,'y',2,9223372036854775807,0)",
    ] {
        a.sql(sql, V::Null)?;
    }
    let sql = "update d.c set n=n+@delta where shard=2 and category='x'";
    for delta in [json!(-1), json!(0), json!(1.5), V::Null] {
        assert!(a.sql(sql, json!({"delta":delta})).is_err());
    }
    a.sql("begin", V::Null)?;
    assert!(matches!(
        a.sql(sql, json!({"delta":1})),
        Err(Error::Invalid(_))
    ));
    a.sql("rollback", V::Null)?;
    let inc = json!({"op":"increment","table":"d.c","column":"n","by":{"shard":2,"category":"x"},"amount":3});
    let q = json!({"op":"atomic","operation_id":"counter","commands":[inc,{"op":"guard","table":"d.c","id":1,"equals":{"n":3}}]});
    a.run(q.clone())?;
    for (col, id) in [("small", 1), ("n", 2)] {
        assert!(a.run(json!({"op":"atomic","commands":[inc,{"op":"increment","table":"d.c","id":id,"column":col,"amount":1}]})).is_err());
    }
    let mut workers = vec![];
    for _ in 0..4 {
        let mut s = db.login("admin", PW)?;
        workers.push(std::thread::spawn(move || -> Result<()> {
            for _ in 0..20 {
                assert_eq!(s.sql(sql, json!({"delta":1}))?, json!({"affected":1}));
            }
            Ok(())
        }));
    }
    for w in workers {
        w.join().unwrap()?;
    }
    drop((a, db));
    let db = Database::open(path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(q)?, json!({"applied":2}));
    assert_eq!(
        s.sql("select n from d.c where id=1", V::Null)?,
        json!([{"n":83}])
    );
    Ok(())
}

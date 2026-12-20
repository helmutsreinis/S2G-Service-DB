use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated fixture only";

#[test]
fn validated_column_changes_are_atomic_and_recoverable() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut a = db.login("admin", PW)?;
    let mut b = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n bigint,label text,price decimal(10,2))",
        "insert into d.x(id,label,price) values(1,'blue',12.34)",
        "begin",
        "alter table d.x alter column n set default 2",
    ] {
        a.sql(sql, V::Null)?;
    }
    assert!(matches!(
        a.sql("alter table d.x alter column n set not null", V::Null),
        Err(Error::NotNull)
    ));
    let desc = "describe table d.x";
    assert!(a.sql(desc, V::Null)?["defaults"].is_null());
    for sql in [
        "alter table d.x alter column price type decimal(4,1)",
        "alter table d.x alter column label type varchar(2)",
        "alter table d.x alter column id drop not null",
        "alter table d.x add check(price>20)",
    ] {
        assert!(a.sql(sql, V::Null).is_err());
    }
    a.sql("begin", V::Null)?;
    a.sql("alter table d.x alter column n type int", V::Null)?;
    b.sql("insert into d.x(id,n) values(2,3)", V::Null)?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    for sql in [
        "begin",
        "update d.x set n=1 where id=1",
        "alter table d.x alter column n set not null",
        "alter table d.x alter column n type int",
        "alter table d.x alter column n set default 4",
        "alter table d.x add check(n>0)",
        "insert into d.x(id) values(3)",
    ] {
        a.sql(sql, V::Null)?;
    }
    assert_eq!(b.sql(desc, V::Null)?["fields"]["n"], "bigint");
    a.sql("commit", V::Null)?;
    assert_eq!(b.run(json!({"op":"get","table":"d.x","id":3}))?["n"], 4);
    let migration = json!({"op":"migrate","version":1,"name":"resize","statements":["alter table d.x alter column label type varchar(4)","alter table d.x alter column n drop default"]});
    a.checkpoint()?;
    a.run(migration.clone())?;
    drop((a, b, db));
    let db = Database::open(&path)?;
    let mut a = db.login("admin", PW)?;
    assert_eq!(a.run(migration)?["applied"], false);
    assert!(matches!(
        a.sql("insert into d.x(id) values(4)", V::Null),
        Err(Error::NotNull)
    ));
    assert!(matches!(
        a.sql("update d.x set n=0 where id=1", V::Null),
        Err(Error::CheckViolation)
    ));
    assert!(
        a.sql("update d.x set label='longer' where id=1", V::Null)
            .is_err()
    );
    a.integrity()?;
    Ok(())
}

#[test]
fn guarded_ddl_is_strict_and_noops_do_not_advance_the_log() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for (sql, code) in [
        ("create table x(id int primary key)", "NO_DATABASE_SELECTED"),
        (
            "create table missing.x(id int primary key)",
            "DATABASE_NOT_FOUND",
        ),
        ("use missing", "DATABASE_NOT_FOUND"),
    ] {
        assert_eq!(s.sql(sql, V::Null).unwrap_err().code(), code);
    }
    let statements = [
        "create database if not exists shop",
        "create table if not exists shop.x(id int primary key, label text)",
        "create index if not exists ix on shop.x(label)",
        "create collection if not exists shop.docs",
    ];
    for sql in statements {
        assert_eq!(s.sql(sql, V::Null)?, true);
    }
    let seq = db.stats()?["seq"].clone();
    for sql in statements {
        assert_eq!(s.sql(sql, V::Null)?, false);
    }
    assert_eq!(db.stats()?["seq"], seq);
    for (sql, code) in [
        ("create database shop", "DATABASE_EXISTS"),
        ("create table shop.x(id int primary key)", "TABLE_EXISTS"),
        (
            "create table if not exists shop.x(id int primary key)",
            "SCHEMA_MISMATCH",
        ),
        (
            "create index if not exists ix on shop.x(id)",
            "SCHEMA_MISMATCH",
        ),
        ("alter table shop.x drop column label", "DEPENDENCY_EXISTS"),
        ("drop table shop.missing", "TABLE_NOT_FOUND"),
    ] {
        assert_eq!(s.sql(sql, V::Null).unwrap_err().code(), code);
    }
    assert_eq!(s.sql("show databases", V::Null)?, json!(["shop"]));
    assert_eq!(
        s.run(json!({"op":"indexes","table":"shop.x"}))?[0]["name"],
        "ix"
    );
    s.sql("drop index ix on shop.x", V::Null)?;
    s.sql("drop index if exists ix on shop.x", V::Null)?;
    s.sql("drop table shop.x", V::Null)?;
    s.sql("drop table if exists shop.x", V::Null)?;
    Ok(())
}

#[test]
fn migration_rolls_back_rejects_drift_and_survives_recovery() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    let mut v = json!({"op":"migrate","version":1,"name":"initial","statements":["create database shop","create table shop.t(id int primary key)","create table bad.t(id int primary key)"]});
    assert!(matches!(s.run(v.clone()), Err(Error::DatabaseNotFound)));
    assert_eq!(s.sql("show databases", V::Null)?, json!([]));
    v["statements"].as_array_mut().unwrap().pop();
    let result = s.run(v.clone())?;
    assert_eq!(result["migration"]["commit_seq"], db.stats()?["seq"]);
    assert_eq!(s.run(v.clone())?["applied"], false);
    v["name"] = json!("drift");
    assert!(matches!(s.run(v), Err(Error::MigrationMismatch)));
    s.run(json!({"op":"insert","table":"shop.t","row":{"id":1}}))?;
    s.checkpoint()?;
    let v2 = json!({"op":"migrate","version":2,"name":"status","statements":["alter table shop.t add column state varchar(10) not null default 'new'","alter table shop.t rename column state to status","create index ix on shop.t(status)"]});
    s.run(v2.clone())?;
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(v2)?["applied"], false);
    s.run(json!({"op":"insert","table":"shop.t","row":{"id":2}}))?;
    assert_eq!(
        s.sql("select status from shop.t where status='new'", V::Null)?
            .as_array()
            .unwrap()
            .len(),
        2
    );
    s.checkpoint()?;
    s.backup(&root.path().join("copy"))?;
    let mut copy = Database::open(root.path().join("copy"))?.login("admin", PW)?;
    assert_eq!(
        copy.sql("show migrations", V::Null)?
            .as_array()
            .unwrap()
            .len(),
        2
    );
    copy.sql("drop index ix on shop.t", V::Null)?;
    copy.sql("alter table shop.t rename to renamed", V::Null)?;
    copy.sql("alter table shop.renamed drop column status", V::Null)?;
    assert_eq!(
        copy.run(json!({"op":"get","table":"shop.renamed","id":1}))?,
        json!({"id":1})
    );
    copy.sql("truncate table shop.renamed", V::Null)?;
    assert_eq!(copy.integrity()?["rows"], 0);
    Ok(())
}

#[test]
fn concurrent_runners_apply_once_and_stale_writes_conflict() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let v = json!({"op":"migrate","version":1,"name":"init","statements":["create database d","create table d.t(id int primary key)"]});
    let mut a = db.login("admin", PW)?;
    let mut b = db.login("admin", PW)?;
    let first = std::thread::scope(|scope| {
        let run = scope.spawn(|| a.run(v.clone()));
        let other = b.run(v.clone()).unwrap();
        run.join().unwrap().unwrap()["applied"] != other["applied"]
    });
    assert!(first);
    a.sql("begin", V::Null)?;
    a.run(json!({"op":"insert","table":"d.t","row":{"id":1}}))?;
    b.sql(
        "alter table d.t add column required int not null default 5",
        V::Null,
    )?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    b.sql(
        "alter table d.t add column if not exists required int not null default 5",
        V::Null,
    )?;
    b.sql(
        "create table d.child(id int primary key, pid int, foreign key(pid) references t(id))",
        V::Null,
    )?;
    assert!(matches!(
        b.sql("drop table d.t", V::Null),
        Err(Error::DependencyExists)
    ));
    assert!(matches!(
        b.sql("truncate table d.t", V::Null),
        Err(Error::DependencyExists)
    ));
    b.run(json!({"op":"user","user":"reader","password":PW}))?;
    assert!(matches!(db.login("reader", PW)?.run(v), Err(Error::Denied)));
    Ok(())
}

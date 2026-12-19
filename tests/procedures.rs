use pulsedb::{Database, Error, Result, Session, WritePipeline};
use serde_json::{Value as V, json};
const PW: &str = "only-for-isolated-tests";
const PROC: &str = "CREATE PROCEDURE d.apply(@key,@label,@seq) AS BEGIN
    UPDATE d.parts SET label=@label WHERE id=@key;
    INSERT INTO d.log (id,part) VALUES (@seq,@key);
    SELECT id,label FROM d.parts WHERE id=@key;
END";
const CALL: &str = "CALL d.apply(1,@v,10)";
fn setup(path: &std::path::Path) -> Result<(Database, Session)> {
    let db = Database::create(path, PW)?;
    let mut a = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.parts (id int primary key,label text)",
        "create table d.log (id int primary key,part int)",
        "insert into d.parts(id,label) values(1,'first')",
    ] {
        a.sql(sql, V::Null)?;
    }
    Ok((db, a))
}
fn reader(a: &mut Session) -> Result<()> {
    a.sql("create user reader identified by @pass", json!({"pass":PW}))?;
    a.sql("grant rw on d.parts to reader", V::Null)?;
    a.sql("grant insert on d.log to reader", V::Null)?;
    Ok(())
}
#[test]
fn one_commit_with_rollback_and_no_parameter_values_in_audit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut a) = setup(&tmp.path().join("store"))?;
    a.sql(PROC, V::Null)?;
    let before = db.stats()?;
    let label = "bound_value_'_private";
    let out = a.sql(CALL, json!({"v":label}))?;
    assert_eq!(out, json!([{"id":1},{"id":10},{"id":1,"label":label}]));
    assert_eq!(db.stats()?["seq"], before["seq"].as_u64().unwrap() + 1);
    assert_eq!(
        db.stats()?["events"],
        before["events"].as_u64().unwrap() + 2
    );
    let after = db.stats()?;
    assert!(a.sql(CALL, json!({"v":"second"})).is_err());
    assert_eq!(db.stats()?, after);
    assert_eq!(
        a.sql("select label from d.parts", V::Null)?[0]["label"],
        label
    );
    let audit = a.run(json!({"op":"audit"}))?;
    assert_eq!(audit[0]["procedure"], "d.apply");
    assert!(!audit.to_string().contains(label));
    Ok(())
}
#[test]
fn grant_is_additional_and_caller_denials_are_live() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut a) = setup(&tmp.path().join("store"))?;
    reader(&mut a)?;
    a.sql(PROC, V::Null)?;
    let mut r = db.login("reader", PW)?;
    let args = json!({"v":"blue"});
    assert!(matches!(r.sql(CALL, args.clone()), Err(Error::Denied)));
    for sql in [
        PROC,
        "show procedures",
        "describe procedure d.apply",
        "drop procedure d.apply",
        "grant execute on procedure d.apply to reader",
    ] {
        assert!(matches!(r.sql(sql, V::Null), Err(Error::Denied)));
    }
    a.sql("grant execute on procedure d.apply to reader", V::Null)?;
    let catalog = a.run(json!({"op":"procedures","details":true}))?;
    assert_eq!(catalog["d.apply"]["accounts"], json!(["reader"]));
    assert_eq!(
        catalog["d.apply"],
        a.sql("describe procedure d.apply", V::Null)?
    );
    a.sql("deny insert on d.log to reader", V::Null)?;
    assert!(matches!(r.sql(CALL, args.clone()), Err(Error::Denied)));
    assert_eq!(
        a.sql("select label from d.parts", V::Null)?[0]["label"],
        "first"
    );
    a.sql("revoke deny insert on d.log from reader", V::Null)?;
    assert_eq!(r.sql(CALL, args.clone())?[2]["label"], "blue");
    a.sql("revoke execute on procedure d.apply from reader", V::Null)?;
    assert!(matches!(r.sql(CALL, args.clone()), Err(Error::Denied)));
    a.sql("grant execute on procedure d.apply to reader", V::Null)?;
    assert!(matches!(
        db.login("reader", PW)?.as_agent().sql(CALL, args.clone()),
        Err(Error::Denied)
    ));
    a.sql("drop procedure d.apply", V::Null)?;
    a.sql(PROC, V::Null)?;
    assert!(matches!(r.sql(CALL, args), Err(Error::Denied)));
    Ok(())
}
#[test]
fn definitions_and_calls_are_bounded_on_both_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut a) = setup(&tmp.path().join("store"))?;
    let before = db.stats()?;
    for body in [
        "call d.p(@i);",
        "delete from d.parts where id=@i;",
        "drop procedure d.p;",
        "create database n;",
        "commit;",
        "grant r on d.parts to reader;",
        "select * from d.parts where id=@i;",
        "select label from d.parts where label=@i;",
        "select label from other.parts where id=@i;",
        "select label from d.parts where id=@x;",
        "update d.parts set id=@i where id=@i;",
        "update d.parts set label='fixed' where id=@i;",
        "update d.parts set label=@i;",
        "select id from d.parts where id=@i; select id from d.parts where id=@i;",
    ] {
        assert!(
            a.sql(
                &format!("create procedure d.p(@i) as begin {body} end"),
                V::Null
            )
            .is_err(),
            "{body}"
        );
    }
    let many = "update d.parts set label=@i where id=@i;".repeat(9);
    assert!(
        a.sql(
            &format!("create procedure d.p(@i) as begin {many} end"),
            V::Null
        )
        .is_err()
    );
    let mut def = json!({"params":["@i"],"steps":[{"kind":"select","table":"d.parts","columns":["id"],"key":["id","@i"],"values":[]}]});
    for field in ["accounts", "op", "sql"] {
        def[field] = json!("ignored");
        assert!(
            a.run(json!({"op":"create_procedure","name":"d.read","definition":def}))
                .is_err()
        );
        def.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(db.stats()?, before);
    a.run(json!({"op":"create_procedure","name":"d.read","definition":def}))?;
    assert_eq!(
        a.run(json!({"op":"call","name":"d.read","args":[1]}))?,
        json!([{"id":1}])
    );
    for args in [
        json!([]),
        json!([1, 2]),
        json!([{}]),
        json!(["x".repeat(65536)]),
    ] {
        assert!(
            a.run(json!({"op":"call","name":"d.read","args":args}))
                .is_err()
        )
    }
    a.sql("begin", V::Null)?;
    assert!(a.sql("call d.read(1)", V::Null).is_err());
    assert!(a.sql(PROC, V::Null).is_err());
    a.sql("rollback", V::Null)?;
    Ok(())
}
#[test]
fn procedure_catalog_survives_wal_checkpoint_reclamation_and_backup() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("store");
    let copy = tmp.path().join("copy");
    {
        let (_, mut a) = setup(&dir)?;
        a.checkpoint()?;
        reader(&mut a)?;
        a.sql(PROC, V::Null)?;
        a.sql("grant execute on procedure d.apply to reader", V::Null)?;
    }
    {
        let db = Database::open(&dir)?;
        let a = db.login("admin", PW)?;
        a.checkpoint()?;
        a.reclaim_with_options(pulsedb::ReclaimOptions {
            blobs: true,
            ..Default::default()
        })?;
        a.reclaim(true)?;
        db.login("reader", PW)?
            .sql(CALL, json!({"v":"v".repeat(35000)}))?;
        a.checkpoint()?;
        a.reclaim(true)?;
        a.backup(&copy)?;
    }
    for p in [&copy, &dir] {
        let db = Database::open(p)?;
        let mut a = db.login("admin", PW)?;
        assert_eq!(a.sql("show procedures", V::Null)?, json!(["d.apply"]));
        assert_eq!(a.integrity()?["live_blobs"], 1);
        let mut r = db.login("reader", PW)?;
        assert_eq!(r.sql("call d.apply(1,'ok',11)", V::Null)?[2]["label"], "ok");
        a.sql("drop procedure d.apply", V::Null)?;
        a.checkpoint()?;
    }
    let mut a = Database::open(&dir)?.login("admin", PW)?;
    assert_eq!(a.sql("show procedures", V::Null)?, json!([]));
    Ok(())
}
#[test]
fn revoke_sessions_invalidates_pending_transactions_and_new_pipeline_work() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (db, mut a) = setup(&tmp.path().join("store"))?;
    reader(&mut a)?;
    let mut r = db.login("reader", PW)?;
    let mut old = db.login("reader", PW)?;
    r.sql("begin", V::Null)?;
    r.sql("update d.parts set label='private' where id=1", V::Null)?;
    assert!(
        old.sql("alter user admin revoke sessions", V::Null)
            .is_err()
    );
    a.sql("alter user reader revoke sessions", V::Null)?;
    assert!(matches!(r.sql("commit", V::Null), Err(Error::Denied)));
    let q = json!({"op":"update","table":"d.parts","id":1,"row":{"label":"fresh"},"operation_id":"change"});
    let mut sizing = WritePipeline::default();
    assert!(matches!(
        old.write_ready(&mut sizing, std::slice::from_ref(&q)),
        Err(Error::Denied)
    ));
    let mut fresh = db.login("reader", PW)?;
    assert_eq!(
        fresh.sql("select label from d.parts", V::Null)?[0]["label"],
        "first"
    );
    let before = db.stats()?["seq"].as_u64().unwrap();
    let replies = fresh.write_ready(&mut sizing, &[q.clone(), q])?;
    assert_eq!(
        replies,
        json!([{"ok":{"id":1}},{"ok":{"id":1}}])
            .as_array()
            .unwrap()
            .clone()
    );
    assert_eq!(db.stats()?["seq"], before + 1);
    Ok(())
}

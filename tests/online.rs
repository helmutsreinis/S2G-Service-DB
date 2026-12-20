use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};
const PW: &str = "temporary online fixture only";
fn finish(s: &mut Session, job: V) -> Result<V> {
    for _ in 0..500 {
        let v = s.run(json!({"op":"schema_job","job":job}))?;
        if v["state"] != "running" {
            return Ok(v);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("job timeout")
}
#[test]
fn validate_without_publication_and_apply() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(id int primary key,n int)", V::Null)?;
    s.sql("insert into d.x(id,n) values(1,1)", V::Null)?;
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    let mut reader = db.login("reader", PW)?;
    let sql = "alter table d.x add check(n>0)";
    let q = json!({"op":"start_validation","sql":sql});
    assert!(matches!(reader.run(q.clone()), Err(Error::Denied)));
    let job = s.run(q.clone())?["job"].clone();
    for op in ["schema_job", "cancel_schema"] {
        assert!(matches!(
            reader.run(json!({"op":op,"job":job})),
            Err(Error::Denied)
        ));
    }
    assert_eq!(finish(&mut s, job)?["state"], "completed");
    s.sql("update d.x set n=0 where id=1", V::Null)?;
    for op in ["start_alter", "start_validation"] {
        let job = s.run(json!({"op":op,"sql":sql}))?["job"].clone();
        let result = finish(&mut s, job)?;
        assert_eq!(result["state"], "failed");
        assert!(result["error"].is_string());
    }
    s.sql("update d.x set n=1 where id=1", V::Null)?;
    for stmt in [
        sql,
        "alter table d.x add column memo text",
        "alter table d.x alter column n set not null",
    ] {
        let job = s.run(json!({"op":"start_alter","sql":stmt}))?["job"].clone();
        assert_eq!(finish(&mut s, job.clone())?["state"], "completed");
        assert_eq!(
            s.run(json!({"op":"cancel_schema","job":job}))?["cancelled"],
            false
        );
    }
    assert!(s.sql("update d.x set n=0 where id=1", V::Null).is_err());
    assert!(s.sql("update d.x set n=null where id=1", V::Null).is_err());
    for stmt in [
        "drop table d.x",
        "alter table d.x rename to forbidden",
        "delete from d.x where id=1",
    ] {
        assert!(s.run(json!({"op":"start_alter","sql":stmt})).is_err());
    }
    let mut other = db.login("admin", PW)?;
    s.sql("begin", V::Null)?;
    s.sql("alter table d.x add column stale int", V::Null)?;
    other.sql("update d.x set n=2 where id=1", V::Null)?;
    assert!(matches!(s.sql("commit", V::Null), Err(Error::Conflict)));
    assert!(other.sql("select stale from d.x", V::Null).is_err());
    s.sql("begin", V::Null)?;
    assert!(s.run(q).is_err());
    Ok(())
}

#[test]
fn background_rewrites_and_bounded_history_survive_reopen() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("use d", V::Null)?;
    s.sql("create table x(id int primary key,n int)", V::Null)?;
    s.sql("insert into x(id,n) values(1,4)", V::Null)?;
    for (op, sql) in [
        ("start_validation", "alter table x drop column n"),
        (
            "start_alter",
            "alter table x add column priority int not null default 11",
        ),
        ("start_alter", "alter table x rename column n to previous"),
        ("start_alter", "alter table x drop column previous"),
    ] {
        let id = s.run(json!({"op":op,"sql":sql}))?["job"].clone();
        let result = finish(&mut s, id)?;
        assert_eq!(result["state"], "completed", "{result}");
    }
    for _ in 0..14 {
        let id=s.run(json!({"op":"start_validation","sql":"alter table x add check(priority>=0)"}))?["job"].clone();
        assert_eq!(finish(&mut s, id)?["state"], "completed");
    }
    let list = s.run(json!({"op":"list_jobs"}))?;
    assert_eq!(list.as_array().unwrap().len(), 16);
    s.checkpoint()?;
    db.shutdown()?;
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(json!({"op":"list_jobs"}))?, list);
    assert_eq!(
        s.sql("select * from d.x", V::Null)?,
        json!([{"id":1,"priority":11}])
    );
    assert!(
        s.run(json!({"op":"resume_job","job":list[0]["job"]}))
            .is_err()
    );
    Ok(())
}

#[test]
fn compound_keys_residuals_and_nullable_pushdown() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.a(id int primary key,k int,n int)",
        "create table d.b(id int primary key,k int,n int)",
        "insert into d.a(id,k,n) values(1,1,1),(2,1,2),(3,1,null),(4,2,1)",
        "insert into d.b(id,k,n) values(2,1,1),(5,1,1),(1,1,2),(3,1,null),(4,2,1)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let join = "from d.a a left join d.b b on a.k=b.k and b.n=a.n and b.id>a.id";
    for method in ["hash", "indexed"] {
        let sql = format!("select a.id as x,b.id as y {join} order by x,y");
        assert_eq!(
            s.sql(&format!("explain {sql}"), V::Null)?["join_method"],
            method
        );
        assert_eq!(
            s.sql(&sql, V::Null)?,
            json!([{"x":1,"y":2},{"x":1,"y":5},{"x":2,"y":null},{"x":3,"y":null},{"x":4,"y":null}])
        );
        assert_eq!(
            s.sql(
                &format!("select count(*) as n {join} where b.id is null"),
                V::Null
            )?[0]["n"],
            3
        );
        let sql = format!(
            "select count(*) as n {join} where a.n in (2,1) and (b.id=2 or a.id=4) and b.id>=2"
        );
        let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
        assert_eq!(
            plan["pushed_filters"],
            json!([{"alias":"a","count":1},{"alias":"b","count":1}])
        );
        assert_eq!(s.sql(&sql, V::Null)?[0]["n"], 1);
        if method == "hash" {
            s.sql("create index ix on d.b(k,n)", V::Null)?;
        }
    }
    // The selective right side becomes the driver. Inequality direction must flip too.
    s.sql("create index ix_a on d.a(k,n)", V::Null)?;
    let reverse =
        "select a.id as x from d.a a join d.b b on b.k=a.k and a.n=b.n and a.id<b.id where b.id=5";
    assert_eq!(
        s.sql(&format!("explain {reverse}"), V::Null)?["join_outer"],
        "b"
    );
    assert_eq!(s.sql(reverse, V::Null)?, json!([{"x":1}]));
    s.run(json!({"op":"user","user":"limited","password":PW}))?;
    s.sql("grant r on d.* to limited", V::Null)?;
    s.run(json!({"op":"set_columns","table":"d.b","user":"limited","read":["id","k"],"write":[]}))?;
    let mut limited = db.login("limited", PW)?;
    for term in ["a.n=b.n", "b.n>a.n"] {
        assert!(matches!(
            limited.sql(
                &format!("select a.id from d.a a join d.b b on a.k=b.k and {term}"),
                V::Null
            ),
            Err(Error::Denied)
        ));
    }
    for clause in ["a.n=b.missing", "a.n=a.k", "b.id=a.n or a.n=b.n"] {
        assert!(
            s.sql(
                &format!("select a.id from d.a a join d.b b on a.k=b.k and {clause}"),
                V::Null
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn validate_unique_publish_and_remove_with_dependencies() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n int,code text)",
        "insert into d.x(id,n,code) values(1,1,'a'),(2,2,'a'),(3,3,null),(4,3,null)",
        "create index ix on d.x(n,code)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let sql = "alter table d.x add constraint uq unique(n,code)";
    let validate = json!({"op":"start_validation","sql":sql});
    let apply = json!({"op":"start_alter","sql":sql});
    let job = s.run(validate)?["job"].clone();
    assert_eq!(finish(&mut s, job)?["state"], "completed");
    s.sql("update d.x set n=1 where id=2", V::Null)?;
    let job = s.run(apply.clone())?["job"].clone();
    assert_eq!(finish(&mut s, job)?["error"], "DUPLICATE_KEY");
    s.sql("update d.x set n=2 where id=2", V::Null)?;
    let job = s.run(apply)?["job"].clone();
    assert_eq!(finish(&mut s, job)?["state"], "completed");
    assert!(matches!(
        s.sql("update d.x set n=1 where id=2", V::Null),
        Err(Error::DuplicateKey)
    ));
    assert!(
        s.sql("alter table d.x drop constraint ix", V::Null)
            .is_err()
    );
    s.sql("create table d.child(id int primary key,n int,code text,foreign key(n,code) references d.x(n,code))",V::Null)?;
    assert!(matches!(
        s.sql("alter table d.x drop constraint uq", V::Null),
        Err(Error::DependencyExists)
    ));
    s.sql("drop table d.child", V::Null)?;
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(root.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.sql("alter table d.x drop constraint uq", V::Null)?;
    assert_eq!(
        s.sql("alter table d.x drop constraint if exists uq", V::Null)?,
        false
    );
    s.sql("alter table d.x add constraint ix unique(n,code)", V::Null)?;
    s.sql("alter table d.x drop constraint ix", V::Null)?;
    s.sql("update d.x set n=1 where id=2", V::Null)?;
    s.sql("drop index ix on d.x", V::Null)?;
    s.sql(
        "alter table d.x add constraint uq unique(code,n,id)",
        V::Null,
    )?;
    s.sql("alter table d.x drop unique(code,n,id)", V::Null)?;
    assert_eq!(s.run(json!({"op":"indexes","table":"d.x"}))?, json!([]));
    drop((s, db));
    let db = Database::open(root.path().join("store"))?;
    db.login("admin", PW)?.integrity()?;
    Ok(())
}

#[test]
fn remove_foreign_and_check_constraints() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.p(a int,b int,primary key(a,b))",
        "create table d.c(id int primary key,a int,b int,constraint fk foreign key(a,b) references d.p(a,b) on delete cascade,constraint positive check(a > 0),constraint cap check(b < 10),check(id > 0))",
        "insert into d.p(a,b) values(1,1)",
        "insert into d.c(id,a,b) values(1,1,1)",
    ] {
        s.sql(sql, V::Null)?;
    }
    assert!(
        s.sql("alter table d.c add constraint fk unique(a)", V::Null)
            .is_err()
    );
    assert!(s.sql("alter table d.c drop check fk", V::Null).is_err());
    assert!(s.run(json!({"op":"migrate","version":1,"name":"bad","statements":["alter table d.c drop foreign key fk","alter table d.c drop check missing"]})).is_err());
    assert!(matches!(
        s.sql("insert into d.c(id,a,b) values(2,2,2)", V::Null),
        Err(Error::ForeignKey)
    ));
    for sql in [
        "alter table d.c drop constraint fk",
        "alter table d.c drop constraint if exists fk",
        "alter table d.c drop check positive",
        "alter table d.c drop check(id > 0)",
        "delete from d.p where a=1 and b=1",
    ] {
        s.sql(sql, V::Null)?;
    }
    assert_eq!(s.sql("select id from d.c", V::Null)?, json!([{"id":1}]));
    assert!(
        s.sql(
            "alter table d.c add constraint fk foreign key(a,b) references d.p(a,b)",
            V::Null
        )
        .is_err()
    );
    s.sql("insert into d.p(a,b) values(1,1)", V::Null)?;
    s.sql(
        "alter table d.c add constraint fk foreign key(a,b) references d.p(a,b)",
        V::Null,
    )?;
    s.checkpoint()?;
    drop((db, s));
    let db = Database::open(root.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.sql(
        "alter table d.c drop foreign key(a,b) references d.p(a,b)",
        V::Null,
    )?;
    assert!(matches!(
        s.sql("insert into d.c(id,a,b) values(0,0,10)", V::Null),
        Err(Error::CheckViolation)
    ));
    s.sql("alter table d.c drop constraint cap", V::Null)?;
    s.sql("insert into d.c(id,a,b) values(0,0,10)", V::Null)?;
    s.integrity()?;
    Ok(())
}

#[test]
fn background_foreign_jobs_reuse_index_and_enforce_after_reopen() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.p(id int primary key)",
        "create table d.c(id int primary key,pid int)",
        "create index ix on d.c(pid)",
        "insert into d.p(id) values(1)",
        "insert into d.c(id,pid) values(1,1),(2,null)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let sql =
        "alter table d.c add constraint fk foreign key(pid) references d.p(id) on delete cascade";
    let validate = json!({"op":"start_validation","sql":sql});
    let install = json!({"op":"start_alter","sql":sql});
    let id = s.run(validate)?["job"].clone();
    assert_eq!(finish(&mut s, id)?["state"], "completed");
    s.sql("update d.c set pid=4 where id=2", V::Null)?;
    let id = s.run(install.clone())?["job"].clone();
    assert_eq!(finish(&mut s, id)?["error"], "FOREIGN_KEY");
    s.sql("insert into d.p(id) values(4)", V::Null)?;
    let id = s.run(install)?["job"].clone();
    assert_eq!(finish(&mut s, id.clone())?["state"], "completed");
    s.checkpoint()?;
    drop((db, s));
    let db = Database::open(root.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(finish(&mut s, id)?["state"], "completed");
    s.sql("delete from d.p where id=4", V::Null)?;
    assert_eq!(s.sql("select id from d.c", V::Null)?, json!([{"id":1}]));
    assert!(s.sql("drop index ix on d.c", V::Null).is_err());
    s.integrity()?;
    Ok(())
}

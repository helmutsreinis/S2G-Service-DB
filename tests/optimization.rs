use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "temporary disposable test only";
#[test]
fn online_build_is_admin_only() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(id int primary key,n int)", V::Null)?;
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    let q = json!({"op":"start_index","table":"d.x","column":"n","index":"ix"});
    let mut reader = db.login("reader", PW)?;
    assert!(matches!(reader.run(q.clone()), Err(Error::Denied)));
    let job = s.run(q)?["job"].clone();
    let poll = json!({"op":"index_job","job":job});
    assert!(matches!(reader.run(poll.clone()), Err(Error::Denied)));
    for _ in 0..500 {
        let out = s.run(poll.clone())?;
        if out["state"] != "running" {
            assert_eq!(out["state"], "completed", "{out}");
            assert_eq!(
                s.run(json!({"op":"indexes","table":"d.x"}))?[0]["name"],
                "ix"
            );
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("index job timeout")
}
#[test]
fn disjunction_exists_and_bounded_streams() -> Result<()> {
    let root = tempfile::tempdir()?;
    let db = Database::create(root.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n int)",
        "create table d.y(id int primary key,pid int)",
        "create index ix on d.y(pid)",
        "insert into d.x(id,n) values(1,2),(2,1),(3,2),(4,1),(5,3)",
        "insert into d.y(id,pid) values(1,1),(2,1),(3,2),(4,5)",
    ] {
        s.sql(sql, V::Null)?;
    }
    assert_eq!(
        s.sql(
            "select id from d.x where id=1 or n=1 and id=4 order by id",
            V::Null
        )?,
        json!([{"id":1},{"id":4}])
    );
    assert_eq!(
        s.sql(
            "select id from d.x where (id=1 or n=1) and id between 2 and 3",
            V::Null
        )?,
        json!([{"id":2}])
    );
    assert_eq!(s.sql("select id from d.x as x where not exists (select 1 from d.y as y where y.pid=x.id) order by id",V::Null)?,json!([{"id":3},{"id":4}]));
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    s.sql("grant r on d.x to reader", V::Null)?;
    let mut r = db.login("reader", PW)?;
    assert!(matches!(
        r.sql(
            "select id from d.x as x where exists (select 1 from d.y as y where y.pid=x.id)",
            V::Null
        ),
        Err(Error::Denied)
    ));
    s.sql("begin", V::Null)?;
    for sql in [
        "select id,n from d.x order by n desc",
        "select id,n from d.x order by n limit 3",
        "select n,count(*) as c,sum(id) as s from d.x group by n",
        "select count(*) as c from d.x",
        "select x.id as a,y.id as b from d.x as x left join d.y as y on x.id=y.pid",
        "select x.id as a,y.id as b from d.x as x inner join d.y as y on x.id=y.pid order by b desc",
    ] {
        let expected = s.sql(sql, V::Null)?;
        let mut got = vec![];
        let mut q = json!({"op":"stream_page","sql":sql,"page":{"size":2}});
        loop {
            let p = s.run(q.clone())?;
            let rows = p["rows"].as_array().unwrap();
            assert!(rows.len() <= 2);
            got.extend(rows.iter().cloned());
            assert!(got.len() <= 6);
            if p["next"].is_null() {
                break;
            }
            q["page"]["cursor"] = p["next"].clone();
        }
        assert_eq!(V::Array(got), expected, "{sql}");
    }
    Ok(())
}
#[test]
fn analyze_skew_recosts_and_recovers() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n int,note text)",
        "create index ix on d.x(n)",
    ] {
        s.sql(sql, V::Null)?;
    }
    s.sql(
        "bulk insert into d.x(id,n,note) values @rows",
        json!({"rows":(0..1000).map(|i|json!([i,if i<900{0}else{i},"test"])).collect::<Vec<_>>()}),
    )?;
    let q = "select note from d.x where n=@n";
    assert_eq!(
        s.sql(
            "select upper(note) as caps,length(note) as chars from d.x where id=5",
            V::Null
        )?,
        json!([{"caps":"TEST","chars":4}])
    );
    assert!(
        s.sql("select lower(n) from d.x where id=1", V::Null)
            .is_err()
    );
    s.prepare("search", q)?;
    let explain = format!("explain analyze {q}");
    s.execute_prepared("search", json!({"n":999}))?;
    assert_eq!(
        s.sql("analyze d.x", V::Null)?["indexes"][0]["distinct"],
        101
    );
    assert_eq!(s.sql(&explain, json!({"n":0}))?["method"], "scan");
    assert_eq!(s.sql(&explain, json!({"n":999}))?["estimated_rows"], 1);
    assert_eq!(
        s.execute_prepared("search", json!({"n":0}))?
            .as_array()
            .unwrap()
            .len(),
        900
    );
    s.run(json!({"op":"user","user":"reader","password":PW}))?;
    s.sql("grant r on d.x to reader", V::Null)?;
    let mut r = db.login("reader", PW)?;
    s.run(json!({"op":"set_columns","table":"d.x","user":"reader","read":["id"],"write":[]}))?;
    for sql in [
        "show statistics d.x",
        "analyze d.x",
        "select upper(note) from d.x",
    ] {
        assert!(matches!(r.sql(sql, V::Null), Err(Error::Denied)));
    }
    drop((s, r, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.sql("show statistics d.x", V::Null)?["rows"], 1000);
    s.checkpoint()?;
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.sql("show statistics d.x", V::Null)?["stale"], false);
    s.sql(
        "bulk insert into d.x(id,n) values @rows",
        json!({"rows":(1000..1101).map(|i|json!([i,i])).collect::<Vec<_>>()}),
    )?;
    assert_eq!(s.sql("show statistics d.x", V::Null)?["stale"], true);
    assert_eq!(
        s.sql(
            "select lower(note) as value from d.x where id=1000",
            V::Null
        )?,
        json!([{"value":null}])
    );
    Ok(())
}

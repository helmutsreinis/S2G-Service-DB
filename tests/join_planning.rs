use pulsedb::{Database, Error, Result, Session, StorageLimits};
use serde_json::{Value as V, json};
const PW: &str = "temporary join fixture only";
fn store(cap: Option<u64>) -> Result<(tempfile::TempDir, Database, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create_with_limits(
        dir.path().join("store"),
        PW,
        Default::default(),
        StorageLimits {
            temp_bytes: cap,
            metadata_bytes: None,
        },
    )?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.a(id int primary key,k int,note text)",
        "create table d.b(id int primary key,k int)",
        "create table d.c(id int primary key,bid int)",
    ] {
        s.sql(sql, V::Null)?;
    }
    Ok((dir, db, s))
}
fn fill(s: &mut Session) -> Result<()> {
    for i in 0..3 {
        let keys = i * 3000..(i + 1) * 3000;
        s.sql("bulk insert into d.a(id,k,note) values @rows",json!({"rows":keys.clone().map(|n|json!([n,4500-n,"wide".repeat(16)])).collect::<Vec<_>>()}))?;
        s.sql(
            "bulk insert into d.b(id,k) values @rows",
            json!({"rows":keys.map(|n|json!([n,4500-n])).collect::<Vec<_>>()}),
        )?;
    }
    Ok(())
}
#[test]
fn compact_order_and_partitioned_join() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    fill(&mut s)?;
    let compound = "select count(*) as n,count(b.id) as hits from d.a a left join d.b b on a.k=b.k and a.id=b.id and a.id<b.id";
    assert_eq!(s.sql(compound, V::Null)?, json!([{"n":9000,"hits":0}]));
    s.checkpoint()?;
    let sql = "select count(*) as c,count(b.id) as hits from d.a a left join d.b b on b.k=a.k";
    s.sql("delete from d.b where id=0", V::Null)?;
    s.sql("update d.b set k=4498 where id=1", V::Null)?;
    s.sql("insert into d.a(id,k) values(9000,null)", V::Null)?;
    let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(plan["join_method"], "partitioned_hash");
    assert_eq!(plan["join_candidates"], 8999);
    assert_eq!(s.sql(sql, V::Null)?, json!([{"c":9002,"hits":8999}]));
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    s.sql("create index ix on d.a(k)", V::Null)?;
    s.checkpoint()?;
    s.sql("update d.a set k=-5000 where id=7", V::Null)?;
    let sql = "select k,id,note from d.a order by k limit 3100";
    let p = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(p["sort"], "index_merge");
    assert_eq!(p["covering"], false);
    assert_eq!(
        s.sql("select id from d.a order by id desc limit 1", V::Null)?,
        json!([{"id":9000}])
    );
    s.sql("begin", V::Null)?;
    let mut q = json!({"op":"stream_page","sql":sql,"page":{"size":257}});
    let mut pos = 0;
    loop {
        let p = s.run(q.clone())?;
        for r in p["rows"].as_array().unwrap() {
            assert_eq!(r["id"], if pos == 0 { 7 } else { 9000 - pos });
            assert_eq!(r["note"], "wide".repeat(16));
            pos += 1;
        }
        if p["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = p["next"].clone();
    }
    assert_eq!(pos, 3100);
    s.sql("rollback", V::Null)?;
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    Ok(())
}
#[test]
fn graph_aliases_order_barriers_and_permissions() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    for sql in [
        "insert into d.a(id,k,note) values(1,5,'hi'),(2,6,'ok'),(3,7,'other')",
        "insert into d.b(id,k) values(1,1),(2,1),(3,2)",
        "insert into d.c(id,bid) values(30,2),(31,2),(32,3)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let links = "from d.a a join d.b b on b.k=a.id join d.c c on b.id=c.bid";
    let sql = format!("select a.note as note,b.id as b,c.id as c {links} where c.id=30");
    let p = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(p["join_outer"], "c");
    assert_eq!(p["join_steps"].as_array().unwrap().len(), 2);
    assert_eq!(s.sql(&sql, V::Null)?, json!([{"note":"hi","b":2,"c":30}]));
    let left = "select a.id as id,count(c.id) as n from d.a a left join d.b b on a.id=b.k left join d.c c on c.bid=b.id group by a.id order by id";
    assert_eq!(
        s.sql(left, V::Null)?,
        json!([{"id":1,"n":2},{"id":2,"n":1},{"id":3,"n":0}])
    );
    let more = format!(
        "select c.id as c,x.note as note {links} join d.a x on x.id=b.k where c.id in (30,32) order by c"
    );
    assert_eq!(
        s.sql(&more, V::Null)?,
        json!([{"c":30,"note":"hi"},{"c":32,"note":"ok"}])
    );
    s.run(json!({"op":"user","user":"viewer","password":PW}))?;
    for t in ["a", "b"] {
        s.sql(&format!("grant r on d.{t} to viewer"), V::Null)?;
    }
    let mut r = db.login("viewer", PW)?;
    assert!(matches!(r.sql(&sql, V::Null), Err(Error::Denied)));
    s.sql("grant r on d.c to viewer", V::Null)?;
    s.run(json!({"op":"set_columns","table":"d.c","user":"viewer","read":["id"],"write":[]}))?;
    assert!(matches!(r.sql(left, V::Null), Err(Error::Denied)));
    Ok(())
}
#[test]
fn eight_inputs_and_structured_edges_share_binding_checks() -> Result<()> {
    let (_dir, _db, mut s) = store(None)?;
    s.sql("insert into d.a(id,k) values(1,111),(2,222)", V::Null)?;
    let mut sql = String::from("select t7.k as last from d.a t0");
    let mut edges = Vec::new();
    for i in 1..=7 {
        let alias = format!("t{i}");
        let source = format!("t{}.id", (i - 1) / 2);
        sql.push_str(&format!(" join d.a {alias} on {source}={alias}.id"));
        edges.push(json!({"table":"d.a","alias":alias,"a":source,"b":format!("{alias}.id")}));
    }
    let expected = json!([{"last":111},{"last":222}]);
    assert_eq!(s.sql(&format!("{sql} order by last"), V::Null)?, expected);
    let mut command = json!({"op":"select","table":"d.a","alias":"t0","join":edges,
        "cols":[{"col":"t7.k","as":"last","fn":""}],"order":[["last",false]]});
    assert_eq!(s.run(command.clone())?, expected);
    command["join"][6]["a"] = json!("t7.id");
    assert!(s.run(command).is_err());
    assert!(
        s.sql(&format!("{sql} join d.a t8 on t7.id=t8.id"), V::Null)
            .is_err()
    );
    assert!(
        s.sql(
            "select a.id from d.a a join d.b b on a.id=b.k join d.c b on a.id=b.bid",
            V::Null
        )
        .is_err()
    );
    Ok(())
}
#[test]
fn scoped_chain_and_prepared_index_seed() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    for t in ["x", "y", "z"] {
        s.sql(
            &format!("create table d.{t}(id int primary key,org text not null,k int)"),
            V::Null,
        )?;
        s.run(json!({"op":"protect_table","table":format!("d.{t}"),"column":"org"}))?;
        s.sql(
            &format!("insert into d.{t}(id,org,k) values(1,'east',5),(2,'west',5)"),
            V::Null,
        )?;
    }
    s.run(json!({"op":"user","user":"viewer","password":PW}))?;
    s.run(json!({"op":"set_tenant","user":"viewer","tenant":"east"}))?;
    s.sql("grant r on d.* to viewer", V::Null)?;
    let mut viewer = db.login("viewer", PW)?;
    let sql = "select count(*) as n from d.x x join d.y y on x.k=y.k join d.z z on y.k=z.k";
    assert_eq!(viewer.sql(sql, V::Null)?, json!([{"n":1}]));
    assert_eq!(s.sql(sql, V::Null)?, json!([{"n":8}]));
    s.sql("create index ix on d.c(bid)", V::Null)?;
    s.sql("insert into d.a(id,k) values(1,1),(2,2)", V::Null)?;
    s.sql("insert into d.b(id,k) values(1,1),(2,2)", V::Null)?;
    s.sql(
        "bulk insert into d.c(id,bid) values @rows",
        json!({"rows":(1..501).map(|id|json!([id,id])).collect::<Vec<_>>()}),
    )?;
    s.sql("analyze d.c", V::Null)?;
    let sql = "select a.id as id from d.a a join d.b b on a.id=b.id join d.c c on b.id=c.id where c.bid=@id";
    let plan = s.sql(&format!("explain {sql}"), json!({"id":1}))?;
    assert_eq!(plan["join_outer"], "c");
    assert_eq!(plan["access"], "bid");
    s.prepare("seed", sql)?;
    for id in [2, 1] {
        assert_eq!(
            s.execute_prepared("seed", json!({"id":id}))?,
            json!([{"id":id}])
        );
    }
    Ok(())
}
#[test]
fn skewed_partition_rewinds_and_streams_across_pages() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    for batch in 0..3 {
        let ids = batch * 3000..(batch + 1) * 3000;
        s.sql(
            "bulk insert into d.a(id,k) values @rows",
            json!({"rows":ids.clone().map(|n|json!([n,10])).collect::<Vec<_>>()}),
        )?;
        s.sql(
            "bulk insert into d.b(id,k) values @rows",
            json!({"rows":ids.map(|n|json!([n,n])).collect::<Vec<_>>()}),
        )?;
    }
    s.sql("insert into d.c(id,bid) values(1,10)", V::Null)?;
    s.sql("begin", V::Null)?;
    let mut q = json!({"op":"stream_page","sql":"select a.id as aid,c.id as cid from d.a a left join d.b b on a.k=b.k left join d.c c on b.id=c.bid order by aid","page":{"size":731}});
    let mut count = 0;
    loop {
        let page = s.run(q.clone())?;
        for row in page["rows"].as_array().unwrap() {
            assert_eq!(row["aid"], count);
            assert_eq!(row["cid"], 1);
            count += 1;
        }
        if page["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = page["next"].clone();
    }
    assert_eq!(count, 9000);
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    Ok(())
}
#[test]
fn partition_quota_fails_closed() -> Result<()> {
    let (_dir, db, mut s) = store(Some(8192))?;
    fill(&mut s)?;
    let rows = s.sql("select * from d.a order by id desc limit 4", V::Null)?;
    assert_eq!(rows[0]["id"], 8999);
    assert_eq!(rows[3]["id"], 8996);
    assert_eq!(rows[0]["note"], "wide".repeat(16));
    assert_eq!(db.page_stats()?["temp"]["peak_bytes"], 0);
    assert!(matches!(
        s.sql("select a.id from d.a a join d.b b on a.k=b.k", V::Null),
        Err(Error::TempLimit)
    ));
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    Ok(())
}

#[test]
fn offset_after_order_and_filter_and_existence() -> Result<()> {
    let (_dir, _db, mut s) = store(None)?;
    for sql in [
        "insert into d.a(id,k) values(1,4)",
        "insert into d.a(id,k) values(2,2)",
        "insert into d.a(id,k) values(3,3)",
        "insert into d.b(id,k) values(1,2)",
        "insert into d.b(id,k) values(2,2)",
        "insert into d.b(id,k) values(3,4)",
    ] {
        s.sql(sql, V::Null)?;
    }
    for indexed in [false, true] {
        if indexed {
            s.sql("create index ix on d.a(k)", V::Null)?;
        }
        assert_eq!(
            s.sql(
                "select k from d.a order by k limit @n offset @p",
                json!({"n":1,"p":1})
            )?,
            json!([{"k":3}])
        );
        assert_eq!(
            s.sql(
                "select k from d.a order by k desc limit 1 offset 9",
                V::Null
            )?,
            json!([])
        );
    }
    assert_eq!(
        s.sql("select id from d.a where id>1 offset 1", V::Null)?,
        json!([{"id":3}])
    );
    assert_eq!(s.sql("select a.id as i,b.id as j from d.a a join d.b b on a.k=b.k order by i,j limit 1 offset 1", V::Null)?, json!([{"i":2,"j":1}]));
    assert_eq!(
        s.sql(
            "select k,count(*) as n from d.b group by k order by k limit 1 offset 1",
            V::Null
        )?,
        json!([{"k":4,"n":1}])
    );
    assert_eq!(
        s.sql("select has_rows(*) as found from d.b where k=3", V::Null)?,
        json!([{"found":false}])
    );
    assert_eq!(
        s.sql(
            "select has_rows(*) as found, count(*) as n from d.b where k=2",
            V::Null
        )?,
        json!([{"found":true,"n":2}])
    );
    assert!(
        s.sql("select id from d.a limit 1 offset -1", V::Null)
            .is_err()
    );
    assert!(s.sql("select has_rows(id) from d.a", V::Null).is_err());
    Ok(())
}

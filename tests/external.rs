use pulsedb::{Database, Error, Result, Session, StorageLimits};
use serde_json::{Value as V, json};

const PW: &str = "temporary benchmark password";

fn store(limit: Option<u64>) -> Result<(tempfile::TempDir, Database, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create_with_limits(
        dir.path().join("store"),
        PW,
        Default::default(),
        StorageLimits {
            temp_bytes: limit,
            metadata_bytes: None,
        },
    )?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n int,note text)",
    ] {
        s.sql(sql, V::Null)?;
    }
    Ok((dir, db, s))
}
fn fill(s: &mut Session) -> Result<()> {
    for batch in 0..3 {
        let rows = (batch * 3200..(batch + 1) * 3200)
            .map(|id| json!([id, id % 40 - 20, "wide".repeat(12)]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.x(id,n,note) values @rows",
            json!({"rows":rows}),
        )?;
    }
    Ok(())
}
fn pull(s: &mut Session, sql: &str, size: usize) -> Result<Vec<V>> {
    let mut req = json!({"op":"stream_page","sql":sql,"page":{"size":size}});
    let mut result = vec![];
    loop {
        let p = s.run(req.clone())?;
        let rows = p["rows"].as_array().unwrap();
        assert!(rows.len() <= size);
        result.extend(rows.iter().cloned());
        if p["next"].is_null() {
            break;
        }
        assert!(!rows.is_empty() && result.len() <= 10000);
        req["page"]["cursor"] = p["next"].clone();
    }
    Ok(result)
}
#[test]
fn external_order_and_groups_survive_multiple_runs_and_release_quota() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    fill(&mut s)?;
    s.checkpoint()?;
    let sql = "select id,n from d.x order by n desc,id";
    let report = s.sql(&format!("explain analyze {sql} limit 5"), V::Null)?;
    assert_eq!(report["spill_runs"], 0);
    assert_eq!(s.sql(&format!("{sql} limit 5"), V::Null)?[4]["id"], 199);
    let report = s.sql(&format!("explain analyze {sql} limit 5000"), V::Null)?;
    assert!(report["spill_runs"].as_u64().unwrap() >= 2);
    let used = || Ok::<_, Error>(db.page_stats()?["temp"]["used_bytes"].as_u64().unwrap());
    let base = used()?;
    s.sql("begin", V::Null)?;
    let first = s.run(json!({"op":"stream_page","sql":sql,"page":{"size":3}}))?;
    assert_eq!(
        first["rows"],
        json!([{"id":39,"n":19},{"id":79,"n":19},{"id":119,"n":19}])
    );
    assert!(used()? > base);
    s.sql("rollback", V::Null)?;
    assert_eq!(used()?, base);
    s.sql("begin", V::Null)?;
    let rows = pull(&mut s, sql, 631)?;
    assert_eq!(rows.len(), 9600);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["id"], 39 - i / 240 + i % 240 * 40);
    }
    assert_eq!(used()?, base);
    let rows = pull(
        &mut s,
        "select n,count(*) as c,min(id) as lo,max(id) as hi,sum(id) as total,avg(id) as mean from d.x group by n order by total desc",
        7,
    )?;
    assert_eq!(rows.len(), 40);
    for (i, row) in rows.iter().enumerate() {
        let lo = 39 - i;
        assert_eq!(row["c"], 240);
        assert_eq!(row["lo"], lo);
        assert_eq!(row["hi"], lo + 9560);
        assert_eq!(row["total"], 240 * (lo + 4780));
        assert_eq!(row["mean"].as_f64(), Some((lo + 4780) as f64));
    }
    assert_eq!(used()?, base);
    Ok(())
}
#[test]
fn in_memory_groups_and_hash_preserve_left_rows() -> Result<()> {
    let (_dir, _db, mut s) = store(None)?;
    for batch in 0..3 {
        let rows = (batch * 2400..(batch + 1) * 2400)
            .map(|id| json!([id, id % 1200]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.x(id,n) values @rows",
            json!({"rows":rows}),
        )?;
    }
    let sql = "select n,count(*) as c,sum(id) as total from d.x group by n order by n limit 2000";
    let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(plan["column_scan"], true);
    assert_eq!(plan["spill_runs"], 0);
    let rows = s.sql(sql, V::Null)?;
    assert_eq!(rows.as_array().unwrap().len(), 1200);
    for i in 0..1200 {
        assert_eq!(rows[i], json!({"n":i,"c":6,"total":6*i+18000}));
    }
    s.sql("create table d.y(id int primary key,xid int)", V::Null)?;
    s.sql(
        "insert into d.y(id,xid) values(1,1),(2,1),(3,2),(4,3),(5,4),(6,5),(7,6),(8,null)",
        V::Null,
    )?;
    let sql = "select count(*) as c,count(b.id) as hits from d.x a left join d.y b on a.id=b.xid";
    let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(plan["join_method"], "hash");
    assert_eq!(plan["join_candidates"], 7);
    assert_eq!(s.sql(sql, V::Null)?, json!([{"c":7201,"hits":7}]));
    Ok(())
}
#[test]
fn aggregate_prefix_merges_with_late_duplicates_beyond_column_limit() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    // Cross the column executor's 4,096-group bound, with two more
    // occurrences per group after the first pass through the keys.
    for batch in 0..6 {
        let rows = (batch * 2400..(batch + 1) * 2400)
            .map(|id| json!([id, id % 4800]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.x(id,n) values @rows",
            json!({"rows":rows}),
        )?;
    }
    let sql = "select n,count(*) as c,sum(id) as total from d.x group by n order by n limit 4800";
    let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_ne!(plan["column_scan"], true);
    assert!(plan["spill_runs"].as_u64().unwrap() > 0);
    let rows = s.sql(sql, V::Null)?;
    assert_eq!(rows.as_array().unwrap().len(), 4800);
    for i in 0..4800 {
        assert_eq!(rows[i], json!({"n":i,"c":3,"total":3*i+14400}));
    }
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    Ok(())
}
#[test]
fn refused_spill_has_no_partial_result_or_disk_leak() -> Result<()> {
    let (_dir, db, mut s) = store(Some(8192))?;
    fill(&mut s)?;
    for sql in [
        "select id from d.x order by id desc",
        "select id,count(*) as c from d.x group by id",
    ] {
        assert!(matches!(s.sql(sql, V::Null), Err(Error::TempLimit)));
        assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    }
    assert_eq!(
        s.sql("select count(*) as c from d.x", V::Null)?[0]["c"],
        9600
    );
    Ok(())
}
#[test]
fn cached_run_cannot_outlive_read_access_or_change_bindings() -> Result<()> {
    let (_dir, db, mut admin) = store(None)?;
    fill(&mut admin)?;
    admin.checkpoint()?;
    admin.run(json!({"op":"user","user":"viewer","password":PW}))?;
    admin.sql("grant r on d.x to viewer", V::Null)?;
    let mut viewer = db.login("viewer", PW)?;
    for revoke in [false, true] {
        viewer.sql("begin", V::Null)?;
        let mut req = json!({"op":"stream_page","sql":"select id,n from d.x where n>=@lo order by n,id","params":{"lo":-20},"page":{"size":32}});
        let result = viewer.run(req.clone())?;
        assert!(db.page_stats()?["temp"]["used_bytes"].as_u64().unwrap() > 0);
        req["page"]["cursor"] = result["next"].clone();
        if revoke {
            admin.sql("revoke r on d.x from viewer", V::Null)?;
            assert!(matches!(viewer.run(req), Err(Error::Denied)));
        } else {
            req["params"]["lo"] = json!(0);
            assert!(viewer.run(req).is_err());
        }
        assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    }
    Ok(())
}
#[test]
fn typed_index_order_matches_full_sort_and_sparse_fallback() -> Result<()> {
    let (_dir, _db, mut s) = store(None)?;
    s.sql(
        "insert into d.x(id,n) values(1,2),(2,10),(3,-20),(4,-3),(5,2),(6,null)",
        V::Null,
    )?;
    let sql = "select id,n from d.x order by n";
    let before = s.sql(sql, V::Null)?;
    assert_eq!(before[0]["n"], -20);
    assert_eq!(before[4]["n"], 10);
    s.sql("create index ix on d.x(n)", V::Null)?;
    s.sql("begin", V::Null)?;
    assert_eq!(V::Array(pull(&mut s, sql, 1)?), before);
    s.sql("rollback", V::Null)?;
    s.sql("insert into d.x(id) values(7)", V::Null)?;
    assert_eq!(s.sql(sql, V::Null)?.as_array().unwrap().len(), 7);
    Ok(())
}
#[test]
fn ordered_postings_and_reversed_probes_preserve_logical_aliases() -> Result<()> {
    let (_dir, db, mut s) = store(None)?;
    fill(&mut s)?;
    s.sql("create index ix on d.x(n)", V::Null)?;
    s.sql("create table d.y(id int primary key,xid int)", V::Null)?;
    s.sql(
        "insert into d.y(id,xid) values (1,9000),(2,51),(3,51)",
        V::Null,
    )?;
    s.checkpoint()?;
    s.sql("update d.x set n=125 where id=0", V::Null)?;
    s.sql("delete from d.x where id=1", V::Null)?;
    let sql = "select n as v,id from d.x order by v desc limit 505";
    let plan = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(plan["sort"], "index");
    assert_eq!(plan["visited"], 505);
    assert_eq!(plan["covering"], true);
    let expected = s.sql(sql, V::Null)?;
    assert_eq!(expected[0]["v"], 125);
    s.sql("begin", V::Null)?;
    db.login("admin", PW)?
        .sql("delete from d.x where id=0", V::Null)?;
    assert_eq!(V::Array(pull(&mut s, sql, 17)?), expected);
    s.sql("rollback", V::Null)?;
    let join = "from d.x a join d.y b on b.xid=a.id";
    let sql = format!("select a.id as x,b.id as y {join} order by y");
    let report = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    assert_eq!(report["join_outer"], "b");
    assert_eq!(report["join_candidates"], 3);
    assert_eq!(
        s.sql(&sql, V::Null)?,
        json!([{"x":9000,"y":1},{"x":51,"y":2},{"x":51,"y":3}])
    );
    assert_eq!(
        s.sql(&format!("select a.id as x {join} where b.id=2"), V::Null)?,
        json!([{"x":51}])
    );
    assert_eq!(
        s.sql(
            "explain select a.id from d.x a left join d.y b on a.id=b.xid",
            V::Null
        )?["join_outer"],
        "a"
    );
    Ok(())
}

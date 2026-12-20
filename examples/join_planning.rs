//! Offline synthetic workloads with no external database.
use pulsedb::{Database, Result, Session};
use serde_json::{Value as V, json};
use std::time::Instant;

const N: usize = 32768;
fn stream(s: &mut Session) -> Result<()> {
    s.sql("begin", V::Null)?;
    let mut q =
        json!({"op":"stream_page","sql":"select k,id from d.a order by k","page":{"size":512}});
    let mut count = 0;
    let start = Instant::now();
    loop {
        let page = s.run(q.clone())?;
        for row in page["rows"].as_array().unwrap() {
            assert_eq!(row["k"], count + 1);
            assert_eq!(row["id"], N - 1 - count);
            count += 1;
        }
        if page["next"].is_null() {
            break;
        }
        q["page"]["cursor"] = page["next"].clone();
    }
    assert_eq!(count, N);
    println!("full ordered pull {count} rows {:?}", start.elapsed());
    s.sql("rollback", V::Null)?;
    Ok(())
}
fn top(s: &mut Session) -> Result<()> {
    let sql = "select k,id,note from d.a order by k limit 64";
    let p = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    let start = Instant::now();
    for _ in 0..3 {
        let rows = s.sql(sql, V::Null)?;
        assert_eq!(rows.as_array().unwrap().len(), 64);
        for i in 0..64 {
            assert_eq!(rows[i]["id"], N - 1 - i);
            assert_eq!(rows[i]["note"].as_str().unwrap().len(), 512);
        }
    }
    println!(
        "top 64 sort={} runs={} mean={:?}",
        p["sort"],
        p["spill_runs"],
        start.elapsed() / 3
    );
    Ok(())
}
fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "synthetic join measurements";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    for sql in [
        "create database d",
        "create table d.a(id int primary key,k int,note text)",
        "create table d.b(id int primary key,k int)",
        "create table d.c(id int primary key,bid int)",
    ] {
        s.sql(sql, V::Null)?;
    }
    let note = "x".repeat(512);
    for start in (0..N).step_by(2048) {
        let range = start..start + 2048;
        s.sql(
            "bulk insert into d.a(id,k,note) values @rows",
            json!({"rows":range.clone().map(|id|json!([id,N-id,note])).collect::<Vec<_>>()}),
        )?;
        s.sql(
            "bulk insert into d.b(id,k) values @rows",
            json!({"rows":range.map(|id|json!([id,id+1])).collect::<Vec<_>>()}),
        )?;
    }
    s.sql(
        "bulk insert into d.c(id,bid) values @rows",
        json!({"rows":(0..128).map(|id|json!([id,id*7])).collect::<Vec<_>>()}),
    )?;
    s.checkpoint()?;
    let join = "select count(*) as n,sum(b.id) as total from d.a a join d.b b on a.k=b.k";
    let p = s.sql(&format!("explain analyze {join}"), V::Null)?;
    assert_eq!(p["join_method"], "partitioned_hash");
    let rows = s.sql(join, V::Null)?;
    assert_eq!(rows[0]["n"], N);
    assert_eq!(rows[0]["total"], N * (N - 1) / 2);
    println!(
        "partitioned hash partitions={} candidates={} us={} temp_peak={}",
        p["hash_partitions"],
        p["join_candidates"],
        p["elapsed_us"],
        db.page_stats()?["temp"]["peak_bytes"]
    );
    let graph = "select count(*) as n from d.a a join d.b b on a.id=b.id join d.c c on c.bid=b.id";
    let p = s.sql(&format!("explain analyze {graph}"), V::Null)?;
    assert_eq!(p["join_outer"], "c");
    assert_eq!(s.sql(graph, V::Null)?[0]["n"], 128);
    println!(
        "3-way outer={} candidates={} us={}",
        p["join_outer"], p["join_candidates"], p["elapsed_us"]
    );
    top(&mut s)?;
    stream(&mut s)?;
    s.sql("create index ix on d.a(k)", V::Null)?;
    s.checkpoint()?;
    top(&mut s)?;
    stream(&mut s)?;
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    Ok(())
}

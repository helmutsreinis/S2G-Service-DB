//! Offline skew and bounded pull benchmark.
use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
use std::time::Instant;

fn main() -> Result<()> {
    let root = tempfile::tempdir()?;
    let pw = "synthetic benchmark only";
    let db = Database::create(root.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    for sql in [
        "create database d",
        "create table d.x(id int primary key,n int,note text)",
        "create index ix on d.x(n)",
    ] {
        s.sql(sql, V::Null)?;
    }
    for i in 0..8 {
        s.sql("bulk insert into d.x(id,n,note) values @rows",json!({"rows":(1024*i..1024*(i+1)).map(|k|json!([k,if k<7500{0}else{k},"sample"])).collect::<Vec<_>>()}))?;
    }
    s.checkpoint()?;
    for analyze in [false, true] {
        if analyze {
            let start = Instant::now();
            s.sql("analyze d.x", V::Null)?;
            println!("analyze {:?}", start.elapsed());
        }
        for n in [0, 8000] {
            let sql = "select note from d.x where n=@n limit 10000";
            let plan = s.sql(&format!("explain analyze {sql}"), json!({"n":n}))?;
            let start = Instant::now();
            for _ in 0..20 {
                assert_eq!(
                    s.sql(sql, json!({"n":n}))?.as_array().unwrap().len(),
                    if n == 0 { 7500 } else { 1 }
                );
            }
            println!(
                "analyzed={analyze} n={n} method={} mean={:?}",
                plan["method"],
                start.elapsed() / 20
            );
        }
    }
    s.sql("create table d.y(id int primary key,xid int)", V::Null)?;
    s.sql(
        "bulk insert into d.y(id,xid) values @rows",
        json!({"rows":(0..64).map(|i|json!([i,i*127])).collect::<Vec<_>>()}),
    )?;
    for kind in ["inner", "left"] {
        let sql = format!(
            "explain analyze select count(b.id) as c from d.x a {kind} join d.y b on a.id=b.xid"
        );
        let report = s.sql(&sql, V::Null)?;
        assert_eq!(report["join_candidates"], 64);
        assert_eq!(
            report["join_method"],
            if kind == "inner" { "indexed" } else { "hash" }
        );
        let query = sql.strip_prefix("explain analyze ").unwrap();
        assert_eq!(s.sql(query, V::Null)?[0]["c"], 64);
        println!(
            "{kind} outer={} method={} candidates={} elapsed_us={}",
            report["join_outer"],
            report["join_method"],
            report["join_candidates"],
            report["elapsed_us"]
        );
    }
    s.sql("begin", V::Null)?;
    for (sql, total) in [
        ("select n from d.x", 8192),
        ("select n from d.x order by n desc", 8192),
        ("select n from d.x group by n", 693),
        ("select n,id from d.x order by n desc,id", 8192),
        (
            "select id,count(*) as c from d.x group by id order by id desc",
            8192,
        ),
    ] {
        let mut q = json!({"op":"stream_page","sql":sql,"page":{"size":512}});
        let start = Instant::now();
        let (mut count, mut pages) = (0, 0);
        loop {
            let page = s.run(q.clone())?;
            count += page["rows"].as_array().unwrap().len();
            pages += 1;
            if page["next"].is_null() {
                break;
            }
            q["page"]["cursor"] = page["next"].clone();
        }
        assert_eq!(count, total);
        assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
        println!(
            "{sql} rows={count} pages={pages} elapsed={:?} temp_peak={}",
            start.elapsed(),
            db.page_stats()?["temp"]["peak_bytes"]
        );
    }
    s.sql("rollback", V::Null)?;
    if std::env::args().any(|arg| arg == "--scale") {
        const N: usize = 131072;
        s.sql("create table d.large(id int primary key,n int)", V::Null)?;
        for i in (0..N).step_by(4096) {
            let rows = (i..i + 4096)
                .map(|id| json!([id, id % 64]))
                .collect::<Vec<_>>();
            s.sql(
                "bulk insert into d.large(id,n) values @rows",
                json!({"rows":rows}),
            )?;
        }
        s.checkpoint()?;
        s.sql("begin", V::Null)?;
        for (sql, grouped) in [
            ("select id,n from d.large order by n,id desc", false),
            (
                "select id,count(*) as c from d.large group by id order by id desc",
                true,
            ),
        ] {
            let mut q = json!({"op":"stream_page","sql":sql,"page":{"size":512}});
            let start = Instant::now();
            let mut count = 0;
            loop {
                let page = s.run(q.clone())?;
                for row in page["rows"].as_array().unwrap() {
                    if grouped {
                        assert_eq!(row["id"], N - 1 - count);
                        assert_eq!(row["c"], 1);
                    } else {
                        let n = count / (N / 64);
                        assert_eq!(row["n"], n);
                        assert_eq!(row["id"], N - 64 - 64 * (count % (N / 64)) + n);
                    }
                    count += 1;
                }
                if page["next"].is_null() {
                    break;
                }
                q["page"]["cursor"] = page["next"].clone();
            }
            assert_eq!(count, N);
            let elapsed = start.elapsed();
            let stats = db.page_stats()?;
            assert_eq!(stats["temp"]["used_bytes"], 0);
            println!(
                "{sql} rows={count} elapsed={elapsed:?} temp_peak={}",
                stats["temp"]["peak_bytes"]
            );
        }
    }
    Ok(())
}

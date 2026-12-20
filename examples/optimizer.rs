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
    s.sql("begin", V::Null)?;
    for (suffix, total) in [("", 8192), (" order by n desc", 8192), (" group by n", 693)] {
        let sql = format!("select n from d.x{suffix}");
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
        println!(
            "{sql} rows={count} pages={pages} elapsed={:?}",
            start.elapsed()
        );
    }
    Ok(())
}

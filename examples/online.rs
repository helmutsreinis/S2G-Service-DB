//! Offline compound join and concurrent schema validation measurements.
use pulsedb::{Database, Result, Session};
use serde_json::{Value as V, json};
use std::time::{Duration, Instant};
const N: usize = 16384;
fn measure(s: &mut Session, predicate: &str) -> Result<()> {
    let sql = format!(
        "select count(*) as n,sum(a.id) as total from d.a a join d.b b on a.k=b.k and a.n=b.n where {predicate}"
    );
    let p = s.sql(&format!("explain analyze {sql}"), V::Null)?;
    let mut times = vec![];
    for _ in 0..5 {
        let start = Instant::now();
        let result = s.sql(&sql, V::Null)?;
        times.push(start.elapsed());
        assert_eq!(result, json!([{"n":256,"total":255*256/2}]));
    }
    times.sort();
    println!(
        "{predicate} method={} candidates={} filtered={} median={:?}",
        p["join_method"], p["join_candidates"], p["filtered_inputs"], times[2]
    );
    Ok(())
}
fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "temporary synthetic online fixture";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    s.sql("create database d", V::Null)?;
    for t in ["a", "b"] {
        s.sql(
            &format!("create table d.{t}(id int primary key,k int,n int,flag int)"),
            V::Null,
        )?;
        for start in (0..N).step_by(2048) {
            let rows = (start..start + 2048)
                .map(|i| json!([i, i % 64, i / 64, usize::from(i < 256)]))
                .collect::<Vec<_>>();
            s.sql(
                &format!("bulk insert into d.{t}(id,k,n,flag) values @rows"),
                json!({"rows":rows}),
            )?;
        }
    }
    s.checkpoint()?;
    measure(&mut s, "b.flag=1 or a.id<0")?;
    measure(&mut s, "b.flag=1")?;
    s.sql("create index ix on d.a(k,n)", V::Null)?;
    measure(&mut s, "b.flag=1")?;
    for op in ["start_validation", "start_alter"] {
        let start = Instant::now();
        let job =
            s.run(json!({"op":op,"sql":"alter table d.b add check(flag>=0)"}))?["job"].clone();
        let mut writes = 0;
        let mut max = Duration::ZERO;
        loop {
            let status = s.run(json!({"op":"schema_job","job":job}))?;
            if status["state"] != "running" {
                assert_eq!(status["state"], "completed", "{status}");
                break;
            }
            if writes < 128 {
                let tick = Instant::now();
                s.sql(
                    "update d.b set flag=2 where id=@id",
                    json!({"id":if op=="start_alter"{writes+256}else{writes}}),
                )?;
                max = max.max(tick.elapsed());
                writes += 1;
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(start.elapsed() < Duration::from_secs(60));
        }
        println!(
            "{op} elapsed={:?} writes={writes} max_write={max:?}",
            start.elapsed()
        );
    }
    assert!(s.sql("update d.b set flag=-1 where id=0", V::Null).is_err());
    Ok(())
}

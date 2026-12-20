//! Offline publication under concurrent batched writes.
use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
const PW: &str = "temporary rewrite measurements";
const BASE: usize = 32768;
const BATCH: usize = 64;
const ROUNDS: usize = 32;
fn run(writers: usize) -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.x(id int primary key,n int)", V::Null)?;
    let insert = "bulk insert into d.x(id,n) values @rows";
    for start in (0..BASE).step_by(2048) {
        let rows = (start..start + 2048)
            .map(|i| json!([i, i]))
            .collect::<Vec<_>>();
        s.sql(insert, json!({"rows":rows}))?;
    }
    s.checkpoint()?;
    let barrier = Arc::new(Barrier::new(writers + 1));
    let count = Arc::new(AtomicUsize::new(0));
    let mut handles = vec![];
    for i in 0..writers {
        let mut client = db.login("admin", PW)?;
        let ready = barrier.clone();
        let done = count.clone();
        handles.push(std::thread::spawn(move || -> Result<Vec<Duration>> {
            let mut times = vec![];
            ready.wait();
            for j in 0..ROUNDS {
                let first = BASE + (i * ROUNDS + j) * BATCH;
                let rows = (first..first + BATCH)
                    .map(|id| json!([id, id]))
                    .collect::<Vec<_>>();
                let start = Instant::now();
                client.sql(insert, json!({"rows":rows}))?;
                times.push(start.elapsed());
                done.fetch_add(BATCH, Ordering::Relaxed);
            }
            Ok(times)
        }));
    }
    barrier.wait();
    let start = Instant::now();
    let job = s.run(
        json!({"op":"start_alter","sql":"alter table d.x add column price int not null default 7"}),
    )?["job"]
        .clone();
    let terminal = loop {
        let status = s.run(json!({"op":"schema_job","job":job}))?;
        if status["state"] != "running" {
            break status;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(1));
    };
    let elapsed = start.elapsed();
    let overlap = count.load(Ordering::Relaxed);
    let mut times = vec![];
    for h in handles {
        times.extend(h.join().unwrap()?);
    }
    times.sort();
    let p95 = times
        .get((times.len() * 95).div_ceil(100).saturating_sub(1))
        .copied()
        .unwrap_or_default();
    println!(
        "writers={writers} elapsed={elapsed:?} acknowledged_by_poll={overlap} batch_p95={p95:?} extra_rounds={} status={}",
        terminal["catch_up_rounds"], terminal["state"]
    );
    assert_eq!(terminal["state"], "completed", "{terminal}");
    db.shutdown()?;
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    let n = BASE + writers * BATCH * ROUNDS;
    assert_eq!(
        s.sql(
            "select count(*) as c,sum(n) as total from d.x where price=7",
            V::Null
        )?,
        json!([{"c":n,"total":n*(n-1)/2}])
    );
    assert_eq!(
        s.run(json!({"op":"schema_job","job":job}))?["state"],
        "completed"
    );
    Ok(())
}
fn main() -> Result<()> {
    for writers in [0, 1, 4, 8] {
        run(writers)?;
    }
    Ok(())
}

//! Embedded, synthetic workload. Keep timing independent of network clients.
use pulsedb::{Database, Result, Session};
use serde_json::{Value as V, json};
use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const PW: &str = "temporary embedded benchmark";
fn percentiles(mut us: Vec<u64>) -> V {
    us.sort_unstable();
    let at = |p: usize| us[(us.len() * p).div_ceil(100) - 1];
    json!({"samples":us.len(),"p50_us":at(50),"p95_us":at(95),"p99_us":at(99),"max_us":us.last()})
}
fn measure(s: &mut Session, label: &str, sql: &str, expected: &V) -> Result<()> {
    let plan = s.sql(&format!("explain {sql}"), V::Null)?;
    assert_eq!(&s.sql(sql, V::Null)?, expected);
    let mut times = vec![];
    for _ in 0..40 {
        let start = Instant::now();
        let actual = s.sql(sql, V::Null)?;
        times.push(start.elapsed().as_micros() as u64);
        assert_eq!(&actual, expected);
    }
    println!(
        "{}",
        json!({"query":label,"plan":plan,"time":percentiles(times),"matches":expected.as_array().unwrap().len()})
    );
    Ok(())
}
fn mixed(db: &Database, s: &mut Session, batch: bool, writers: usize) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(Barrier::new(writers + 1));
    let mut jobs = vec![];
    for worker in 0..writers {
        let mut writer = db.login("admin", PW)?;
        let stop = stop.clone();
        let ready = ready.clone();
        jobs.push(thread::spawn(move ||->Result<usize>{
            let mut n=0;
            ready.wait();
            while !stop.load(Ordering::Acquire) {
                writer.run(json!({"op":"increment","table":"d.counters","id":worker,"column":"n","amount":1}))?;
                n+=1;
            }
            Ok(n)
        }));
    }
    let commands = json!([
        {"op":"get","id":21,"select":["sensor"]},
        {"op":"get_many","ids":[99,120],"select":["id"]},
        {"op":"select","cols":[{"col":"id","as":"id","fn":""}],"where":[["sensor","=",41],["zone","=",1]]}
    ]);
    let expected = json!([{"sensor":21},[{"id":99},{"id":120}],[{"id":41}]]);
    let read = |s: &mut Session| -> Result<V> {
        if batch {
            return s.run(json!({"op":"read_batch","table":"d.samples","commands":commands}));
        }
        let mut results = vec![];
        for mut cmd in commands.as_array().unwrap().iter().cloned() {
            cmd["table"] = json!("d.samples");
            results.push(s.run(cmd)?);
        }
        Ok(V::Array(results))
    };
    assert_eq!(read(s)?, expected);
    let before = db.write_stats()?["writes"].clone();
    let mut times = vec![];
    ready.wait();
    let start = Instant::now();
    for i in 1..=100 {
        let due = start + Duration::from_millis(i * 30);
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let result = read(s);
        if result.is_err() {
            stop.store(true, Ordering::Release);
        }
        assert_eq!(result?, expected);
        times.push(due.elapsed().as_micros() as u64);
    }
    stop.store(true, Ordering::Release);
    let mut completed = 0;
    for job in jobs {
        completed += job.join().unwrap()?;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let after = db.write_stats()?["writes"].clone();
    let delta = |k: &str| after[k].as_u64().unwrap() - before[k].as_u64().unwrap();
    assert_eq!(delta("audit_frames"), if batch { 100 } else { 300 });
    assert_eq!(delta("frames"), completed as u64);
    println!(
        "{}",
        json!({"batch":batch,"writers":writers,"writes":completed,"writes_s":(completed as f64/elapsed).round(),"read_sets":percentiles(times),"audit_frames":delta("audit_frames"),"mixed_groups":delta("mixed_groups"),"shared_audit_frames":delta("shared_audit_frames"),"flushes":delta("flushes")})
    );
    Ok(())
}
fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("db"), PW)?;
    let mut s = db.login("admin", PW)?;
    for sql in [
        "create database d",
        "create table d.samples(id int primary key,sensor int,zone int,reading int)",
        "create index by_zone on d.samples(zone)",
        "create table d.counters(id int primary key,n bigint)",
        "insert into d.counters(id,n) values(0,0),(1,0),(2,0),(3,0)",
    ] {
        s.sql(sql, V::Null)?;
    }
    for batch in 0..24 {
        let rows: Vec<_> = (0..512)
            .map(|i| {
                let id = batch * 512 + i;
                json!({"id":id,"sensor":id%3072,"zone":1+id/3072,"reading":id-6000})
            })
            .collect();
        s.run(json!({"op":"insert_many","table":"d.samples","rows":rows}))?;
    }
    s.checkpoint()?;
    let range = "select id from d.samples where reading>=-2300 and reading < -2270 order by id";
    let list = "select id from d.samples where sensor in (41,41,23,303) and zone=1 order by id";
    let expected = json!((3700..3730).map(|id| json!({"id":id})).collect::<Vec<_>>());
    let keys = json!([{"id":23},{"id":41},{"id":303}]);
    for indexed in [false, true] {
        if indexed {
            s.sql("create index reading_ix on d.samples(reading)", V::Null)?;
            s.sql("create index pair_ix on d.samples(sensor,zone)", V::Null)?;
            s.checkpoint()?;
        }
        measure(&mut s, "range", range, &expected)?;
        measure(&mut s, "membership", list, &keys)?;
    }
    s.run(json!({"op":"user","user":"viewer","password":PW}))?;
    s.sql("grant r on d.samples to viewer", V::Null)?;
    s.run(json!({"op":"set_columns","table":"d.samples","user":"viewer","read":["id","sensor","zone"],"write":[]}))?;
    let mut r = db.login("viewer", PW)?;
    for writers in [0, 4] {
        for batch in [false, true] {
            mixed(&db, &mut r, batch, writers)?;
        }
    }
    Ok(())
}

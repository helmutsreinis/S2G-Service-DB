//! Overlap full checkpoint rotations, cleanup and three scheduled streams of
//! durable updates on one filesystem. Pass "shared" to serialize maintenance.
use pulsedb::{Database, PageOptions, Result, Session};
use serde_json::{Value as V, json};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

const STORES: usize = 3;
const ROWS: usize = 4096;

const OPTIONS: PageOptions = PageOptions {
    cache_bytes: 1 << 20,
    dirty_bytes: 2 << 20,
};

fn setup(path: &Path, pw: &str) -> Result<()> {
    let db = Database::create_with_pages(path, pw, OPTIONS)?;
    let mut s = db.login("admin", pw)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, tag int, body text)",
        V::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
    let body = "d".repeat(8192);
    for id in 0..ROWS {
        if id % 128 == 0 {
            s.sql("begin", V::Null)?;
        }
        s.run(json!({"op":"insert","table":"d.t","row":{"id":id,"tag":0,"body":body}}))?;
        if id % 128 == 127 {
            s.sql("commit", V::Null)?;
        }
    }
    s.checkpoint()?;
    for i in 1..=7 {
        s.sql("update d.t set tag=@i where id=0", json!({"i":i}))?;
        s.checkpoint()?;
    }
    s.sql("update d.t set tag=8 where id=0", V::Null)?;
    Ok(())
}
fn id(i: usize) -> usize {
    1 + (i * 37) % (ROWS - 1)
}
fn wait(t: Instant) {
    thread::sleep(t.saturating_duration_since(Instant::now()));
}
fn traffic(
    mut s: Session,
    start: Instant,
    interval: u64,
    updates: usize,
    width: usize,
) -> Result<Vec<(u64, u64)>> {
    let mut v = Vec::new();
    let due = |i: usize| start + Duration::from_millis(i as u64 * interval);
    let command = |i: usize| json!({"op":"update","table":"d.t","id":id(i),"row":{"tag":i+1}});
    while v.len() < updates {
        let i = v.len();
        wait(due(i));
        let begin = Instant::now();
        // Never delay an on-time command to fill the group, or dispatch
        // an update early. All members wait for the full response.
        let mut end = i + 1;
        while end < updates && end - i < width && due(end) <= begin {
            end += 1;
        }
        if end == i + 1 {
            s.run(command(i))?;
        } else {
            let replies = s.run(
                json!({"op":"write_pipeline","commands":(i..end).map(command).collect::<Vec<_>>()}),
            )?;
            assert_eq!(replies.as_array().unwrap().len(), end - i);
            for j in i..end {
                assert_eq!(replies[j - i]["ok"]["id"], id(j));
            }
        }
        let done = Instant::now();
        for j in i..end {
            v.push((
                (done - due(j)).as_micros() as u64,
                (done - begin).as_micros() as u64,
            ));
        }
    }
    Ok(v)
}
fn maintenance(db: Database, s: Session, start: Instant) -> Result<V> {
    wait(start + Duration::from_millis(50));
    let begin = Instant::now();
    s.checkpoint()?;
    let cp_us = begin.elapsed().as_micros();
    let result = s.reclaim(true)?;
    let end_us = start.elapsed().as_micros();
    let stats = db.write_stats()?;
    assert_eq!(stats["checkpoint"]["pages"]["depth"], 0);
    assert_eq!(result["retiring"], 7);
    assert_eq!(stats["maintenance"]["timeouts"], 0);
    Ok(
        json!({"end_us":end_us,"checkpoint_us":cp_us,"cleanup":result,"admission":stats["maintenance"],
        "segment_bytes":stats["checkpoint"]["segment_bytes"]}),
    )
}
fn pct(mut v: Vec<u64>, p: usize) -> u64 {
    v.sort_unstable();
    v[(v.len() * p).div_ceil(100) - 1]
}
fn main() -> Result<()> {
    let (shared, adaptive) = match std::env::args().nth(1).as_deref() {
        Some("shared") => (true, false),
        Some("adaptive") => (false, true),
        Some("hybrid") => (true, true),
        Some("independent") | None => (false, false),
        _ => pulsedb::fail!("expected shared, adaptive, hybrid or independent"),
    };
    let interval = match std::env::args().nth(2) {
        None => 10,
        Some(ms) => match ms.parse::<u64>() {
            Ok(n @ 1..=100) => n,
            _ => pulsedb::fail!("expected arrival interval in ms (1..100)"),
        },
    };
    let updates = match std::env::args().nth(3) {
        None => 150,
        Some(n) => match n.parse::<usize>() {
            Ok(count @ 1..ROWS) => count,
            _ => pulsedb::fail!("expected 1..4095 updates per store"),
        },
    };
    let width = std::env::args()
        .nth(4)
        .map_or(1, |s| s.parse::<usize>().unwrap_or(0));
    if !(1..=32).contains(&width) {
        pulsedb::fail!("pipeline width 1..32")
    }
    let schedule = match std::env::args().nth(5).as_deref() {
        Some("skew")
            if interval.is_multiple_of(3)
                && updates.is_multiple_of(2)
                && updates * 3 / 2 < ROWS =>
        {
            [
                (interval * 2 / 3, updates * 3 / 2),
                (interval, updates),
                (interval * 2, updates / 2),
            ]
        }
        None | Some("even") => [(interval, updates); STORES],
        _ => pulsedb::fail!("skew requires a multiple of 3 ms and even counts fitting all stores"),
    };
    let tmp = tempfile::tempdir()?;
    let path = |i: usize| tmp.path().join(format!("store-{i}"));
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let mut stores = Vec::new();
    for i in 0..STORES {
        setup(&path(i), &pw)?;
        let db = Database::open_with_pages(path(i), OPTIONS)?;
        let db = if shared {
            db.with_maintenance_dir(tmp.path(), 20000)?
        } else {
            db
        };
        let db = if adaptive {
            db.with_adaptive_maintenance(5)?
        } else {
            db
        };
        stores.push((db.login("admin", &pw)?, db.login("admin", &pw)?, db));
    }
    let mut results = Vec::new();
    let mut scheduled = Vec::new();
    let mut service = Vec::new();
    let mut store_p99 = Vec::new();
    let mut elapsed = 0;
    let mut syncs = Vec::new();
    let start = Instant::now() + Duration::from_millis(50);
    thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        for ((writer, admin, db), (gap, count)) in stores.into_iter().zip(schedule) {
            jobs.push((
                db.clone(),
                scope.spawn(move || traffic(writer, start, gap, count, width)),
                scope.spawn(move || maintenance(db, admin, start)),
            ));
        }
        for ((db, writer, worker), (gap, count)) in jobs.into_iter().zip(schedule) {
            let samples = writer.join().unwrap()?;
            store_p99.push(pct(samples.iter().map(|s| s.0).collect(), 99));
            elapsed = elapsed.max((count - 1) as u64 * gap * 1000 + samples.last().unwrap().0);
            for (s, r) in samples {
                scheduled.push(s);
                service.push(r);
            }
            results.push(worker.join().unwrap()?);
            let stats = db.write_stats()?;
            assert_eq!(stats["writes"]["frames"], count);
            syncs.push(stats["writes"]["groups"].as_u64().unwrap());
        }
        Ok(())
    })?;
    for (i, (_, count)) in schedule.into_iter().enumerate() {
        let db = Database::open_with_pages(path(i), OPTIONS)?;
        let mut s = db.login("admin", &pw)?;
        assert_eq!(s.integrity()?["rows"], ROWS);
        for n in 0..count {
            assert_eq!(
                s.sql("select tag from d.t where id=@id", json!({"id":id(n)}))?,
                json!([{"tag":n+1}])
            );
        }
    }
    let wall = results
        .iter()
        .map(|r| r["end_us"].as_u64().unwrap())
        .max()
        .unwrap()
        - 50000;
    println!(
        "{}",
        json!({"shared":shared,"stores":STORES,"rows_per_store":ROWS,"updates":scheduled.len(),
        "adaptive":adaptive,"interval_ms":interval,"schedule":schedule,"pipeline_width":width,"syncs":syncs,
        "offered_ops_s":1000.0*STORES as f64/interval as f64,"ops_s":scheduled.len() as f64*1e6/elapsed as f64,
        "scheduled_p50_us":pct(scheduled.clone(),50),"scheduled_p95_us":pct(scheduled.clone(),95),
        "scheduled_p99_us":pct(scheduled.clone(),99),"scheduled_max_us":pct(scheduled,100),
        "service_p99_us":pct(service,99),"wall_us":wall,"maintenance":results,
        "store_scheduled_p99_us":store_p99, "verified_updates":updates*STORES})
    );
    Ok(())
}

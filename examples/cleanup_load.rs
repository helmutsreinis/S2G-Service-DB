//! Scheduled reads and WAL-backed updates while retiring generations.
//! Run unchanged against the previous release without the optional blob flag.
use pulsedb::{Database, PageOptions, Result, Session};
use serde_json::{Value as V, json};
use std::{
    thread,
    time::{Duration, Instant},
};

fn until(t: Instant) {
    thread::sleep(t.saturating_duration_since(Instant::now()));
}

fn traffic(mut session: Session, start: Instant) -> Result<Vec<(u64, u64, u64)>> {
    let mut samples = Vec::new();
    for i in 0..200 {
        let when = start + Duration::from_millis(i * 5);
        until(when);
        let id = (i * 37) % 2048;
        let begin = Instant::now();
        if i % 4 == 0 {
            session.sql(
                "update d.t set tag=@tag where id=@id",
                json!({"tag":100+i,"id":id}),
            )?;
        } else {
            let result = session.sql("select id from d.t where id=@id", json!({"id":id}))?;
            assert_eq!(result, json!([{"id":id}]));
        }
        let end = Instant::now();
        samples.push((
            when.duration_since(start).as_micros() as u64,
            end.duration_since(when).as_micros() as u64,
            end.duration_since(begin).as_micros() as u64,
        ));
    }
    Ok(samples)
}
fn percentile(mut samples: Vec<u64>, p: usize) -> Option<u64> {
    samples.sort_unstable();
    samples
        .get((samples.len() * p).div_ceil(100).checked_sub(1)?)
        .copied()
}
fn main() -> Result<()> {
    let batches = std::env::args().nth(1).is_some_and(|s| s == "batches");
    let blobs = batches || std::env::args().nth(1).is_some_and(|s| s == "blobs");
    let rows = if batches { 8192 } else { 2048 };
    let paced = std::env::args().nth(2).is_some_and(|s| s == "paced");
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let pages = PageOptions {
        cache_bytes: 1 << 20,
        dirty_bytes: 2 << 20,
    };
    let db = Database::create_with_pages(&path, &pw, pages)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, tag int, body text, attachment text)",
        V::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
    let body = "r".repeat(8192);
    for id in 0..rows {
        if id % 128 == 0 {
            s.sql("begin", V::Null)?;
        }
        let mut row = json!({"id":id,"tag":0,"body":body});
        if blobs && id < 48 {
            row["attachment"] = json!(format!("{id:02}{}", "v".repeat(102398)));
        }
        s.run(json!({"op":"insert","table":"d.t","row":row}))?;
        if id % 128 == 127 {
            s.sql("commit", V::Null)?;
        }
    }
    s.checkpoint()?;
    if blobs {
        s.sql("begin", V::Null)?;
        for id in 0..24 {
            s.sql(
                "update d.t set attachment='gone' where id=@id",
                json!({"id":id}),
            )?;
        }
        s.sql("commit", V::Null)?;
    }
    for i in 1..=12 {
        s.sql("update d.t set tag=@tag where id=0", json!({"tag":i}))?;
        s.checkpoint()?;
    }
    let writer = db.login("admin", &pw)?;
    let mut request = json!({"op":"reclaim","apply":true});
    if blobs {
        request["blobs"] = json!(true);
    }
    if paced {
        request["io_mib_per_sec"] = json!(128);
    }
    if batches {
        request["max_blobs"] = json!(4);
    }
    let start = Instant::now() + Duration::from_millis(20);
    let (result, from, to, samples) = thread::scope(|scope| -> Result<_> {
        let worker = scope.spawn(move || traffic(writer, start));
        until(start + Duration::from_millis(50));
        let from = start.elapsed().as_micros() as u64;
        let mut reports = Vec::new();
        loop {
            let report = s.run(request.clone())?;
            let next = report["blobs"]["next_after"].clone();
            reports.push(report);
            if next.is_null() {
                break;
            }
            assert!(reports.len() < 12 && next.is_string());
            request["after_blob"] = next;
        }
        let to = start.elapsed().as_micros() as u64;
        Ok((reports, from, to, worker.join().unwrap()?))
    })?;
    assert_eq!(result[0]["retiring"], 11);
    assert_eq!(result.len(), if batches { 12 } else { 1 });
    let verified_bytes = result
        .iter()
        .map(|r| r["io"]["verified_bytes"].as_u64().unwrap())
        .sum::<u64>();
    if blobs {
        assert_eq!(
            result
                .iter()
                .map(|r| r["blobs"]["removed_bytes"].as_u64().unwrap())
                .sum::<u64>(),
            24 * 102402
        );
    }
    let scheduled = samples.iter().map(|t| t.1).collect::<Vec<_>>();
    let during = samples
        .iter()
        .filter(|t| t.0 >= from && t.0 < to)
        .map(|t| t.1)
        .collect::<Vec<_>>();
    let elapsed = samples.last().unwrap().0 + samples.last().unwrap().1;
    drop((s, db));
    let db = Database::open_with_pages(&path, pages)?;
    let mut s = db.login("admin", &pw)?;
    let check = s.integrity()?;
    assert_eq!(check["rows"], rows);
    assert_eq!(check["live_blobs"], if blobs { 24 } else { 0 });
    for i in (0..200).step_by(4) {
        assert_eq!(
            s.sql("select tag from d.t where id=@id", json!({"id":i*37%2048}))?,
            json!([{"tag":100+i}])
        );
    }
    println!(
        "{}",
        json!({"cleanup":result[0],"further_passes":result[1..],"verified_bytes":verified_bytes,"blobs":blobs,"paced":paced,"verified":check["rows"],
        "issued":samples.len(),"updates":50,"offered_ops_s":200,"achieved_ops_s":200_000_000.0/elapsed as f64,
        "cleanup_start_us":from,"cleanup_us":to-from,"scheduled_p50_us":percentile(scheduled.clone(),50),
        "scheduled_p95_us":percentile(scheduled.clone(),95),"scheduled_p99_us":percentile(scheduled,99),
        "during_requests":during.len(),"during_max_us":during.iter().max(),
        "service_p99_us":percentile(samples.iter().map(|t|t.2).collect(),99)})
    );
    Ok(())
}

//! Opt-in release workloads. Every run owns a new temporary directory.
use pulsedb::{AutomaticMaintenance, Database, Result, RowLayout, Session, StorageProfile};
use serde_json::{Value as V, json};
use std::thread;
use std::time::{Duration, Instant};
const PW: &str = "isolated fixture only";

fn setup(path: &std::path::Path) -> Result<(Database, Session)> {
    let db = Database::create_with_profile(
        path,
        PW,
        StorageProfile {
            layout: RowLayout::Adaptive,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    s.run(json!({"op":"retain_history","max_audit":64,"max_delivered":64,"max_dead_letters":64,"max_plans":64,"max_receipts":64,"max_events":64,"max_terminal_bytes":65536,"accept_expiry":true,"expire_dead_letters":true,"expire_slow":true}))?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t(id int primary key,n int,body text)",
        V::Null,
    )?;
    Ok((db, s))
}
fn get(s: &mut Session, id: usize) -> Result<u64> {
    let row = s.run(json!({"op":"get","table":"d.t","id":id,"select":["id","n"]}))?;
    assert_eq!(row["id"], id);
    Ok(row["n"].as_u64().unwrap())
}
fn summarize(mut a: Vec<u64>) -> V {
    a.sort_unstable();
    let q = |p: usize| a[(a.len() * p).div_ceil(100) - 1];
    json!({"samples":a.len(),"p50":q(50),"p95":q(95),"p99":q(99),"max":a.last()})
}

#[test]
#[ignore = "million-row load, checkpoint, compaction, probes and recovery"]
fn million_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path)?;
    let start = Instant::now();
    for id in 0..8 {
        s.sql(
            "insert into d.t(id,n,body) values(@id,@id,@body)",
            json!({"id":id,"body":id.to_string().repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for id in 0..8 {
        s.sql(
            "update d.t set n=@v where id=@id",
            json!({"v":id+1,"id":id}),
        )?;
    }
    s.checkpoint()?;
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["packed_fields"], 8);
    let mut cuts = vec![];
    for batch in 0..1000 {
        let rows: Vec<_> = (batch * 1000..(batch + 1) * 1000)
            .filter(|id| *id >= 8)
            .map(|id| json!([id, id, format!("payload-{id:06}")]))
            .collect();
        s.sql(
            "bulk insert into d.t(id,n,body) values @rows",
            json!({"rows":rows}),
        )?;
        if batch % 50 == 49 {
            let t = Instant::now();
            s.checkpoint()?;
            cuts.push(t.elapsed().as_micros() as u64);
            s.reclaim(true)?;
        }
    }
    let load_ms = start.elapsed().as_millis();
    drop((db, s));
    let t = Instant::now();
    let db = Database::open_with_profile(
        &path,
        StorageProfile {
            layout: RowLayout::Adaptive,
            ..Default::default()
        },
    )?
    .with_automatic_maintenance(AutomaticMaintenance {
        wal_bytes: Some(4096),
        reclaim: true,
        blobs: true,
        ..Default::default()
    })?;
    let open_ms = t.elapsed().as_millis();
    let mut s = db.login("admin", PW)?;
    for id in 2..8 {
        s.sql(
            "update d.t set body=@b where id=@id",
            json!({"id":id,"b":"q".repeat(1024)}),
        )?;
    }
    let t = Instant::now();
    db.maintenance_step()?;
    let compact_us = t.elapsed().as_micros();
    let cp = &db.write_stats()?["checkpoint"];
    let p = &cp["pages"];
    assert_eq!(p["compacted_packs"], 1);
    assert!(p["pack_partitions"].as_u64().unwrap() > 1);
    let mut probes = vec![];
    for i in 0..10000 {
        let id = (i * 7919usize) % 1_000_000;
        let t = Instant::now();
        assert_eq!(get(&mut s, id)?, (id + usize::from(id < 8)) as u64);
        probes.push(t.elapsed().as_micros() as u64);
    }
    drop((db, s));
    let t = Instant::now();
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 1_000_000);
    assert_eq!(get(&mut s, 999999)?, 999999);
    assert_eq!(
        s.run(json!({"op":"get","table":"d.t","id":0}))?["body"],
        "0".repeat(8192)
    );
    println!(
        "MILLION {}",
        json!({"rows":1000000,"load_ms":load_ms,"open_ms":open_ms,"compact_us":compact_us,"reopen_check_ms":t.elapsed().as_millis(),"cuts_us":summarize(cuts),"probe_us":summarize(probes),"checkpoint":cp})
    );
    Ok(())
}

#[test]
#[ignore = "two-hour paced workload with concurrent publication and cleanup"]
fn sustained_publication() -> Result<()> {
    let secs = std::env::var("PULSE_SOAK_SECONDS").map_or(7200, |v| v.parse::<u64>().unwrap());
    assert!((10..=86400).contains(&secs));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path)?;
    let rows: Vec<_> = (0..128)
        .map(|i| json!([i, 0, format!("{i:04}{}", "v".repeat(8188))]))
        .collect();
    s.sql(
        "bulk insert into d.t(id,n,body) values @rows",
        json!({"rows":rows}),
    )?;
    s.checkpoint()?;
    let start = Instant::now();
    let until = start + Duration::from_secs(secs);
    // Session lifetimes use the wall clock. Reauthenticate between
    // statements, well before expiry, without retrying any failed write.
    let renew = |session: &mut Session, last: &mut std::time::SystemTime| -> Result<()> {
        if !last.elapsed().is_ok_and(|d| d < Duration::from_secs(1200)) {
            *session = db.login("admin", PW)?;
            *last = std::time::SystemTime::now();
        }
        Ok(())
    };
    let mut checkpoints = vec![];
    let mut holds = vec![];
    let mut publication = vec![];
    let mut tail = vec![];
    let mut waits = vec![];
    let mut mirrored = 0u64;
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stopped = &AtomicBool::new(false);
    let (lanes, read) = thread::scope(|scope| -> Result<_> {
        let _stop = Stop(stopped);
        let mut jobs = vec![];
        for lane in 0..2 {
            let mut writer = db.login("admin", PW)?;
            jobs.push(scope.spawn(move || -> Result<_> {
                let mut times = vec![];
                let _stop = Stop(stopped);
                let mut login = std::time::SystemTime::now();
                let mut expected = [0u64; 64];
                while Instant::now() < until && !stopped.load(Ordering::Relaxed) {
                    renew(&mut writer, &mut login)?;
                    let step = times.len();
                    let slot = step % 64;
                    let n = (step + 1) as u64;
                    let t = Instant::now();
                    writer.sql(
                        "update d.t set n=@n where id=@id",
                        json!({"n":n,"id":slot*2+lane}),
                    )?;
                    times.push(t.elapsed().as_micros() as u64);
                    expected[slot] = n;
                    thread::sleep(Duration::from_millis(20));
                }
                Ok((expected, times))
            }));
        }
        let mut reader = db.login("admin", PW)?;
        let reads = scope.spawn(move || -> Result<_> {
            let _stop = Stop(stopped);
            let mut login = std::time::SystemTime::now();
            let mut last = [0; 128];
            let mut times = vec![];
            while Instant::now() < until && !stopped.load(Ordering::Relaxed) {
                renew(&mut reader, &mut login)?;
                let id = (times.len() * 37) % 128;
                let t = Instant::now();
                let n = get(&mut reader, id)?;
                times.push(t.elapsed().as_micros() as u64);
                assert!(n >= last[id]);
                last[id] = n;
                thread::sleep(Duration::from_millis(10));
            }
            Ok(times)
        });
        let mut login = std::time::SystemTime::now();
        let mut progress = 300;
        while Instant::now() < until && !stopped.load(Ordering::Relaxed) {
            thread::sleep(
                Duration::from_millis(2000).min(until.saturating_duration_since(Instant::now())),
            );
            if Instant::now() >= until {
                break;
            }
            renew(&mut s, &mut login)?;
            let cut = s.checkpoint()?;
            let stats = db.write_stats()?;
            let cp = &stats["checkpoint"];
            assert_eq!(cp["seq"], cut);
            assert_eq!(stats["halted"], false);
            checkpoints.push(cp["elapsed_ns"].as_u64().unwrap() / 1000);
            holds.push(cp["lock_ns"].as_u64().unwrap() / 1000);
            publication.push(cp["pages"]["publish_us"].as_u64().unwrap());
            tail.push(cp["pages"]["tail_sync_us"].as_u64().unwrap());
            waits.push(cp["handoff_wait_us"].as_u64().unwrap());
            mirrored += cp["mirrored_commits"].as_u64().unwrap();
            s.reclaim(true)?;
            if start.elapsed().as_secs() >= progress {
                assert_eq!(s.integrity()?["rows"], 128);
                println!(
                    "PROGRESS seconds={} checkpoints={} mirrored={} seq={}",
                    start.elapsed().as_secs(),
                    checkpoints.len(),
                    mirrored,
                    stats["checkpoint"]["published_seq"]
                );
                progress += 300;
            }
        }
        let lanes = jobs
            .into_iter()
            .map(|j| j.join().unwrap())
            .collect::<Result<Vec<_>>>()?;
        Ok((lanes, reads.join().unwrap()?))
    })?;
    let elapsed = start.elapsed().as_secs();
    assert!(elapsed >= secs);
    let seq = db.stats()?["seq"].clone();
    drop((db, s));
    let db = Database::open(&path)?;
    assert_eq!(db.stats()?["seq"], seq);
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 128);
    let mut writes = vec![];
    for (lane, (expected, times)) in lanes.into_iter().enumerate() {
        writes.extend(times);
        for (slot, n) in expected.into_iter().enumerate() {
            assert_eq!(get(&mut s, slot * 2 + lane)?, n);
        }
    }
    println!(
        "SOAK {}",
        json!({"seconds":elapsed,"seq":seq,"mirrored":mirrored,"writes_us":summarize(writes),"reads_us":summarize(read),"checkpoint_us":summarize(checkpoints),"lock_us":summarize(holds),"publish_us":summarize(publication),"handoff_us":summarize(waits),"tail_us":summarize(tail)})
    );
    Ok(())
}

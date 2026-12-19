//! Measure completed cleanup turns for three stores continually requeuing.
//! Registration order is controlled before the first permit is released.
use pulsedb::{Database, ReclaimOptions, Result};
use serde_json::{Value, json};
use std::{
    fs::File,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const STORES: usize = 3;
const ROUNDS: usize = 12;
fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let mut stores = Vec::new();
    for i in 0..STORES {
        let path = dir.path().join(format!("store-{i}"));
        let db = Database::create(&path, &pw)?.with_maintenance_dir(dir.path(), 10000)?;
        let mut s = db.login("admin", &pw)?;
        s.sql("create database d", Value::Null)?;
        s.sql("create table d.t (id int primary key, v text)", Value::Null)?;
        s.sql("begin", Value::Null)?;
        for j in 0..16 {
            s.run(json!({"op":"insert","table":"d.t","row":{"id":j,"v":"v".repeat(8192)}}))?;
        }
        s.sql("commit", Value::Null)?;
        s.checkpoint()?;
        s.run(json!({"op":"insert","table":"d.t","row":{"id":17,"v":"b".repeat(35000)}}))?;
        s.checkpoint()?;
        stores.push((db, s));
    }
    let lock = File::options()
        .read(true)
        .write(true)
        .open(dir.path().join("pulse-maintenance.lock"))?;
    lock.lock()?;
    let turns = Mutex::new(Vec::new());
    let elapsed = thread::scope(|scope| -> Result<_> {
        let mut tasks = Vec::new();
        for (i, (db, s)) in stores.iter().enumerate() {
            let history = &turns;
            tasks.push(scope.spawn(move || -> Result<()> {
                for _ in 0..ROUNDS {
                    let r = s.reclaim_with_options(ReclaimOptions {
                        blobs: true,
                        io_mib_per_sec: Some(32),
                        ..Default::default()
                    })?;
                    assert_eq!(r["blobs"]["referenced"], 1);
                    assert_eq!(r["removed_bytes"], 0);
                    history.lock().unwrap().push(i);
                }
                Ok(())
            }));
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                let stats = db.write_stats()?;
                let m = &stats["maintenance"];
                if m.get("queued").unwrap_or(&m["waiting"]) == true {
                    break;
                }
                assert!(Instant::now() < until);
                thread::sleep(Duration::from_millis(1));
            }
        }
        let start = Instant::now();
        drop(lock);
        for task in tasks {
            task.join().unwrap()?;
        }
        Ok(start.elapsed().as_micros())
    })?;
    let order = turns.into_inner().unwrap();
    let mut progress = [0usize; STORES];
    let mut lead = 0;
    for &i in &order {
        progress[i] += 1;
        lead = lead.max(progress.iter().max().unwrap() - progress.iter().min().unwrap());
    }
    assert_eq!(progress, [ROUNDS; STORES]);
    let mut stats = Vec::new();
    for (db, s) in stores {
        assert_eq!(s.integrity()?["live_blobs"], 1);
        let m = db.write_stats()?["maintenance"].take();
        assert_eq!(m["timeouts"], 0);
        stats.push(m);
    }
    println!(
        "{}",
        json!({"order":order,"max_lead":lead,"elapsed_us":elapsed,"stores":stats})
    );
    Ok(())
}

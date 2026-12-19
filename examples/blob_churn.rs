//! Measure directory traffic with real external writes, rolled-back payloads
//! and optional short files that stress enumeration without inflating the data.
use pulsedb::{Database, PageOptions, Result, Session};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{fs, time::Instant};

fn insert(s: &mut Session, id: usize) -> Result<()> {
    let body = format!("{id:08}{}", "x".repeat(33000));
    s.run(json!({"op":"insert","table":"d.t","row":{"id":id,"body":body}}))?;
    Ok(())
}

fn main() -> Result<()> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "batch".into());
    let target: Option<u32> = std::env::args()
        .nth(2)
        .map(|s| s.parse().expect("target ms"))
        .filter(|v| *v != 0);
    let rate: Option<u32> = std::env::args()
        .nth(3)
        .map(|s| s.parse().expect("MiB/s"))
        .filter(|v| *v != 0);
    let (live, dead, extra, batch, writers) = match mode.as_str() {
        "batch" => (128, 128, 0, 4, 0),
        "batch8" => (128, 128, 0, 8, 0),
        "batch32" => (128, 128, 0, 32, 0),
        "batch128" => (128, 128, 0, 128, 0),
        "busy" => (128, 128, 4096, 128, 32),
        "churn" => (64, 64, 32768, 256, 64),
        _ => pulsedb::fail!("expected batch, batch8, batch32, batch128, busy or churn"),
    };
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let options = PageOptions {
        cache_bytes: 2 << 20,
        dirty_bytes: 2 << 20,
    };
    let db = Database::create_with_pages(&path, &pw, options)?;
    let mut s = db.login("admin", &pw)?;
    let mut writer = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.t (id int primary key,body text)", V::Null)?;
    let start = Instant::now();
    for base in (0..live).step_by(32) {
        s.sql("begin", V::Null)?;
        for id in base..base + 32 {
            insert(&mut s, id)?;
        }
        s.sql("commit", V::Null)?;
    }
    let insert_us = start.elapsed().as_micros();
    let writes = db.write_stats()?["blob_directory"].clone();
    s.checkpoint()?;
    s.sql("create table d.other (id int primary key)", V::Null)?;
    s.checkpoint()?;
    s.sql("begin", V::Null)?;
    for id in live..live + dead {
        insert(&mut s, id)?;
    }
    s.sql("rollback", V::Null)?;
    for n in 0..extra {
        let name = hex::encode(Sha256::digest(format!("marker-{n}")));
        fs::File::create_new(path.join(name))?;
    }
    let mut opts =
        json!({"op":"reclaim","apply":true,"blobs":true,"max_blobs":batch,"io_mib_per_sec":rate});
    if let Some(ms) = target {
        opts["blob_target_ms"] = json!(ms);
    }
    let mut limits = Vec::new();
    let mut completed = 0;
    let mut removed = 0;
    let mut deferred = 0;
    let mut io = json!({});
    let mut times = Vec::new();
    let mut writer_us = Vec::new();
    let start = Instant::now();
    loop {
        let write = |w: &mut Session| -> Result<u64> {
            let begin = Instant::now();
            insert(w, live + dead + completed)?;
            Ok(begin.elapsed().as_micros() as u64)
        };
        let concurrent = completed < writers && completed % 2 == 1;
        if completed < writers && !concurrent {
            writer_us.push(write(&mut writer)?);
        }
        let (r, us) = std::thread::scope(|scope| -> Result<_> {
            let handle = concurrent.then(|| scope.spawn(|| write(&mut writer)));
            let t = Instant::now();
            let report = s.run(opts.clone())?;
            let elapsed = t.elapsed().as_micros() as u64;
            if let Some(h) = handle {
                writer_us.push(h.join().unwrap()?);
            }
            Ok((report, elapsed))
        })?;
        completed = writer_us.len();
        times.push(us);
        limits.push(r["blobs"]["batch_limit"].as_u64().unwrap_or(batch));
        for key in [
            "verified_bytes",
            "directory_entries",
            "directory_scans",
            "directory_hits",
            "directory_merged",
            "directory_barriers",
            "directory_sync_us",
            "wal_hits",
        ] {
            if let Some(v) = r["io"][key].as_u64() {
                io[key] = json!(io[key].as_u64().unwrap_or(0) + v);
            }
        }
        let peak = io["peak_window_bytes"]
            .as_u64()
            .unwrap_or(0)
            .max(r["io"]["directory_bytes"].as_u64().unwrap());
        io["peak_window_bytes"] = json!(peak);
        removed += r["blobs"]["eligible_files"].as_u64().unwrap();
        if !r["blobs"]["deferred"].is_null() {
            deferred += 1;
            assert!(deferred <= writers);
            continue;
        }
        let Some(next) = r["blobs"]["next_after"].as_str() else {
            break;
        };
        assert!(opts["after_blob"].as_str().is_none_or(|a| a < next));
        opts["after_blob"] = json!(next);
    }
    let wall = start.elapsed().as_micros();
    assert_eq!(removed as usize, dead);
    assert_eq!(completed, writers);
    drop((writer, s, db));
    let db = Database::open_with_pages(&path, options)?;
    let s = db.login("admin", &pw)?;
    let check = s.integrity()?;
    assert_eq!(check["live_blobs"], live + writers);
    assert_eq!(check["historical_blobs"], extra);
    assert_eq!(check["rows"], live + writers);
    println!(
        "{}",
        json!({"mode":mode,"live":live,"removed":removed,"extra":extra,"batch":batch,
        "target_ms":target,"rate_mib_s":rate,"batch_limits":limits,
        "insert_us":insert_us,"write_sync":writes,"calls":times.len(),"deferred":deferred,
        "cleanup_us":times.iter().sum::<u64>(),"wall_us":wall,"io":io,"page_us":times,"writer_us":writer_us,
        "verified_rows":live+writers})
    );
    Ok(())
}

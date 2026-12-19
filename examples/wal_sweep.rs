//! Measure paged cleanup with fresh commits between pages on a disposable store.
use pulsedb::{Database, PageOptions, ReclaimOptions, Result, Session};
use serde_json::{Value, json};
use std::time::Instant;

fn rows(s: &mut Session, start: usize, count: usize, width: usize, rollback: bool) -> Result<()> {
    for chunk in (start..start + count).step_by(64) {
        s.sql("begin", Value::Null)?;
        for id in chunk..(chunk + 64).min(start + count) {
            let body = format!("{id:08}{}", "z".repeat(width));
            s.run(json!({"op":"insert","table":"d.t","row":{"id":id,"body":body,"tag":0}}))?;
        }
        s.sql(if rollback { "rollback" } else { "commit" }, Value::Null)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let kind = std::env::args().nth(1).unwrap_or_else(|| "wal".into());
    let (live, inline, batch) = match kind.as_str() {
        "wal" => (256, 1024, 16),
        "directory" => (2048, 0, 32),
        _ => pulsedb::fail!("expected wal or directory"),
    };
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let opts = PageOptions {
        cache_bytes: 4 << 20,
        dirty_bytes: 4 << 20,
    };
    let db = Database::create_with_pages(&path, &pw, opts)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", Value::Null)?;
    s.sql(
        "create table d.t (id int primary key, body text, tag int)",
        Value::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
    rows(&mut s, 0, live / 2, 33000, false)?;
    s.checkpoint()?;
    rows(&mut s, live, inline, 8192, false)?;
    rows(&mut s, live / 2, live / 4, 33000, false)?;
    s.checkpoint()?;
    rows(&mut s, live + inline, inline, 8192, false)?;
    rows(&mut s, 3 * live / 4, live / 4, 33000, false)?;
    rows(&mut s, live + 2 * inline, batch, 33000, true)?;
    let mut cursor = None;
    let mut us = Vec::new();
    let mut totals = json!({});
    let mut removed = 0;
    let mut referenced = 0;
    loop {
        let start = Instant::now();
        let report = s.reclaim_with_options(ReclaimOptions {
            apply: true,
            blobs: true,
            after_blob: cursor,
            max_blobs: batch,
            ..Default::default()
        })?;
        us.push(start.elapsed().as_micros() as u64);
        assert!(report["blobs"]["deferred"].is_null());
        for key in [
            "verified_bytes",
            "wal_verified_bytes",
            "wal_skipped_bytes",
            "wal_frames",
            "wal_hits",
            "directory_scans",
            "directory_hits",
            "directory_entries",
            "summary_hits",
        ] {
            if let Some(value) = report["io"][key].as_u64() {
                totals[key] = json!(totals[key].as_u64().unwrap_or_default() + value);
            }
        }
        removed += report["blobs"]["eligible_files"].as_u64().unwrap();
        referenced += report["blobs"]["referenced"].as_u64().unwrap();
        cursor = report["blobs"]["next_after"].as_str().map(String::from);
        if cursor.is_none() {
            break;
        }
        s.sql("update d.t set tag=@i where id=0", json!({"i":us.len()}))?;
    }
    assert_eq!(removed as usize, batch);
    assert_eq!(referenced as usize, live);
    assert_eq!(us.len(), live / batch + 1);
    drop((s, db));
    let db = Database::open_with_pages(&path, opts)?;
    let mut s = db.login("admin", &pw)?;
    let integrity = s.integrity()?;
    assert_eq!(integrity["live_blobs"], live);
    assert_eq!(integrity["rows"], live + inline * 2);
    assert_eq!(
        s.sql("select tag from d.t where id=0", Value::Null)?,
        json!([{"tag":us.len()-1}])
    );
    println!(
        "{}",
        json!({"kind":kind,"live":live,"removed":removed,"batch":batch,"io":totals,
        "pages":us.len(),"total_us":us.iter().sum::<u64>(),"page_us":us})
    );
    Ok(())
}

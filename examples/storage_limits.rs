//! Measure online cleanup with an old reader and a concurrent point reader.
//! Uses a new temporary directory and synthetic rows on every run.
use pulsedb::{Database, PageOptions, Result, Session, StorageLimits};
use serde_json::{Value as V, json};
use std::{
    fs,
    path::Path,
    sync::{
        Barrier,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Instant,
};

fn total(path: &Path) -> Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(path)? {
        let file = entry?.metadata()?;
        if file.is_file() {
            bytes += file.len();
        }
    }
    Ok(bytes)
}
fn during_cleanup(admin: &Session, mut reader: Session) -> Result<(V, V)> {
    let done = AtomicBool::new(false);
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let worker = scope.spawn(|| -> Result<V> {
            let mut max = 0;
            let mut count = 0u64;
            ready.wait();
            loop {
                let t = Instant::now();
                let row = reader.run(json!({"op":"get","table":"d.items","id":0}))?;
                max = max.max(t.elapsed().as_nanos());
                assert_eq!(row["revision"], 12);
                count += 1;
                if done.load(Relaxed) {
                    break;
                }
            }
            Ok(json!({"count":count,"max_ns":max}))
        });
        ready.wait();
        let start = Instant::now();
        let result = admin.reclaim(true);
        let elapsed = start.elapsed().as_micros();
        done.store(true, Relaxed);
        let reads = worker.join().unwrap()?;
        let mut applied = result?;
        applied["elapsed_us"] = json!(elapsed);
        Ok((applied, reads))
    })
}

fn main() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let pages = PageOptions {
        cache_bytes: 1 << 20,
        dirty_bytes: 0,
    };
    let limits = StorageLimits {
        temp_bytes: Some(8 << 20),
        metadata_bytes: Some(2 << 20),
    };
    let db = Database::create_with_limits(&path, &pw, pages, limits)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.items(id int primary key, label text, body text, revision int)",
        V::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
    let mut x = 1729u32;
    let body = "s".repeat(1024);
    for id in 0..2048 {
        if id % 128 == 0 {
            s.sql("begin", V::Null)?;
        }
        let label: String = (0..256)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (b'A' + (x % 26) as u8) as char
            })
            .collect();
        s.run(json!({"op":"insert","table":"d.items","row":{"id":id,"label":label,"body":body,"revision":0}}))?;
        if id % 128 == 127 {
            s.sql("commit", V::Null)?;
        }
    }
    s.sql("create index ix on d.items(label)", V::Null)?;
    let built = db.page_stats()?;
    s.checkpoint()?;
    let mut old = db.login("admin", &pw)?;
    old.sql("begin", V::Null)?;
    for v in 1..=12 {
        s.sql("update d.items set revision=@v where id=0", json!({"v":v}))?;
        s.checkpoint()?;
    }
    let before = total(&path)?;
    let preview = s.reclaim(false)?;
    assert_eq!(before, total(&path)?);
    let (applied, reads) = during_cleanup(&s, db.login("admin", &pw)?)?;
    assert_eq!(applied["removed_bytes"], preview["eligible_bytes"]);
    assert_eq!(
        old.run(json!({"op":"get","table":"d.items","id":0}))?["revision"],
        0
    );
    let pinned = total(&path)?;
    assert_eq!(applied["removed_bytes"], before - pinned);
    drop(old);
    let start = Instant::now();
    let released = s.reclaim(true)?;
    let us = start.elapsed().as_micros();
    let after = total(&path)?;
    assert_eq!(released["removed_bytes"], pinned - after);
    assert_eq!(released["removed_bytes"], preview["pinned_bytes"]);
    assert!(after < pinned && pinned < before);
    assert_eq!(s.reclaim(true)?["removed_bytes"], 0);
    let usage = db.page_stats()?;
    for key in ["temp", "metadata"] {
        assert!(
            usage[key]["peak_bytes"].as_u64().unwrap()
                <= usage[key]["limit_bytes"].as_u64().unwrap()
        );
        assert_eq!(usage[key]["rejected"], 0);
    }
    assert_eq!(usage["temp"]["used_bytes"], 0);
    drop((s, db));
    let db = Database::open_with_limits(&path, pages, limits)?;
    let mut reader = db.login("admin", &pw)?;
    let verified = reader.integrity()?["rows"].clone();
    assert_eq!(verified, 2048);
    assert_eq!(
        reader.sql("select revision from d.items where id=0", V::Null)?,
        json!([{"revision":12}])
    );
    println!(
        "{}",
        json!({"before_bytes":before,"pinned_bytes":pinned,"after_bytes":after,
        "with_reader":applied,"reads":reads,"after_reader":released,"released_us":us,
        "built_temp":built["temp"],"built_metadata":built["metadata"],
        "temp":usage["temp"],"metadata":usage["metadata"],"verified":verified})
    );
    Ok(())
}

//! Synthetic, single-process spill, recovery and scan benchmark.
//! Give the entire process an address-space limit in the launching shell.
use pulsedb::{Database, PageOptions};
use serde_json::{Value, json};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rows = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(49152);
    assert!((1024..=131072).contains(&rows));
    let path = tempfile::tempdir()?;
    let store = path.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    const SIZE: usize = 8192;
    let options = PageOptions {
        cache_bytes: 2 << 20,
        dirty_bytes: 4 << 20,
    };
    let read = |id| json!({"op":"get","table":"work.items","id":id});
    let body = |id: usize| format!("{id:016x}").repeat(SIZE / 16);
    let insert = Instant::now();
    let db = Database::create_with_pages(&store, &pw, options)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database work", Value::Null)?;
    s.sql(
        "create table work.items (id bigint primary key, payload text, rev int)",
        Value::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":1024,"expire_slow":true}))?;
    for id in 0..rows {
        if id % 128 == 0 {
            s.sql("begin", Value::Null)?;
        }
        s.run(
            json!({"op":"insert","table":"work.items","row":{"id":id,"payload":body(id),"rev":0}}),
        )?;
        if id % 128 == 127 || id + 1 == rows {
            s.sql("commit", Value::Null)?;
        }
    }
    let ingest_ms = insert.elapsed().as_millis();
    let before = db.page_stats()?;
    assert!(before["spill_write_bytes"].as_u64().unwrap() > 0);
    drop(s);
    drop(db);
    let wal = Instant::now();
    let db = Database::open_with_pages(&store, options)?;
    let wal_replay_ms = wal.elapsed().as_millis();
    let s = db.login("admin", &pw)?;
    let cp = Instant::now();
    s.checkpoint()?;
    let checkpoint_ms = cp.elapsed().as_millis();
    let bytes = db.write_stats()?["checkpoint"]["segment_bytes"]
        .as_u64()
        .unwrap();
    assert!(bytes >= (rows * SIZE) as u64);
    assert_eq!(db.page_stats()?["scratch_bytes"], 0);
    drop(s);
    drop(db);
    let started = Instant::now();
    let db = Database::open_with_pages(&store, options)?;
    let reopen_ms = started.elapsed().as_millis();
    assert_eq!(db.page_stats()?["page_read_bytes"], 0);
    let mut s = db.login("admin", &pw)?;
    let start = Instant::now();
    for i in 0..1024 {
        let id = (i * 7919) % rows;
        let row = s.run(read(id))?;
        assert_eq!(row["payload"], body(id));
        assert_eq!(row["rev"], 0);
    }
    let point_ms = start.elapsed().as_millis();
    let mut reader = db.login("admin", &pw)?;
    reader.sql("begin", Value::Null)?;
    s.sql("update work.items set rev=1 where id=0", Value::Null)?;
    s.sql("delete from work.items where id=1", Value::Null)?;
    assert_eq!(reader.run(read(0))?["rev"], 0);
    assert_eq!(reader.run(read(1))?["payload"], body(1));
    let scan = Instant::now();
    let totals = s.sql(
        "select count(*) as n, sum(rev) as rev from work.items",
        Value::Null,
    )?;
    assert_eq!(totals, json!([{"n":rows-1,"rev":1}]));
    let scan_ms = scan.elapsed().as_millis();
    let after = db.page_stats()?;
    assert!(after["cached_bytes"].as_u64().unwrap() <= options.cache_bytes as u64);
    assert!(after["evictions"].as_u64().unwrap() > 0);
    drop(reader);
    drop(s);
    drop(db);
    let db = Database::inspect_with_pages(&store, options)?;
    let mut s = db.login("admin", &pw)?;
    assert_eq!(s.run(read(0))?["rev"], 1);
    assert_eq!(s.run(read(0))?["payload"], body(0));
    assert!(s.run(read(1))?.is_null());
    assert_eq!(s.integrity()?["rows"], rows - 1);
    let dest = path.path().join("compacted");
    let compact = Instant::now();
    let result = s.compact(&dest)?;
    let compact_ms = compact.elapsed().as_millis();
    assert_eq!(result["after"]["rows"], rows - 1);
    let mut copy = Database::inspect_with_pages(&dest, options)?.login("admin", &pw)?;
    assert_eq!(copy.run(read(0))?["rev"], 1);
    assert!(copy.run(read(1))?.is_null());
    let peak_kib = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|line| line.starts_with("VmHWM:"))?
                .split_whitespace()
                .nth(1)?
                .parse::<u64>()
                .ok()
        });
    let limit_bytes = std::fs::read_to_string("/proc/self/limits")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|line| line.strip_prefix("Max address space"))?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        });
    println!(
        "{}",
        json!({"rows":rows,"payload_bytes":SIZE,"segment_bytes":bytes,"address_space_limit_bytes":limit_bytes,
        "peak_rss_kib":peak_kib,"ingest_ms":ingest_ms,"wal_replay_ms":wal_replay_ms,"checkpoint_ms":checkpoint_ms,
        "reopen_ms":reopen_ms,"point_reads":1024,"point_ms":point_ms,"scan_ms":scan_ms,
        "compact_ms":compact_ms,"verified_rows":rows-1,"before":before,"after":after})
    );
    Ok(())
}

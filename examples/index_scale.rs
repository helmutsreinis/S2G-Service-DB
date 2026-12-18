//! Build a secondary index larger than the Linux process address-space limit.
//! The caller supplies the limit. Use a disposable disk-backed temp volume.
use pulsedb::{Database, PageOptions};
use serde_json::{Value as V, json};
use std::time::Instant;

fn proc_number(path: &str, key: &str) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|s| s.strip_prefix(key))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const CHUNK: usize = 8192;
    const ROWS: usize = CHUNK * 33;
    const BASE: usize = 1_000_000;
    let limit = proc_number("/proc/self/limits", "Max address space");
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let options = PageOptions {
        cache_bytes: 2 << 20,
        dirty_bytes: 2 << 20,
    };
    let db = Database::create_with_pages(&path, &pw, options)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database work", V::Null)?;
    s.sql(
        "create table work.items (id int primary key,sku text unique)",
        V::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":1024,"expire_slow":true}))?;
    let padding = "p".repeat(520);
    let sku = |id: usize| format!("{id}-{padding}");
    let mut full = Vec::new();
    let mut incremental = 0;
    let mut written = 0;
    let start = Instant::now();
    for n in 0..ROWS {
        if n % 256 == 0 {
            s.sql("begin", V::Null)?;
        }
        let id = BASE + n;
        s.run(json!({"op":"insert","table":"work.items","row":{"id":id,"sku":sku(id)}}))?;
        if n % 256 == 255 {
            s.sql("commit", V::Null)?;
        }
        if (n + 1) % CHUNK == 0 {
            s.checkpoint()?;
            let cp = &db.write_stats()?["checkpoint"];
            written += cp["segment_bytes"].as_u64().unwrap();
            if cp["pages"]["depth"] == 0 {
                full.push(json!({"rows":n+1,"segment_bytes":cp["segment_bytes"],"index_bytes":cp["pages"]["index_bytes"]}));
            } else {
                incremental += 1;
            }
        }
    }
    let build_ms = start.elapsed().as_millis();
    assert_eq!(incremental, 28);
    // Each membership encodes two JSON keys, a separator and a length.
    assert_eq!(
        full.last().unwrap()["index_bytes"],
        ROWS * (528 + 2 + 1 + 7 + 4)
    );
    drop(s);
    drop(db);
    let start = Instant::now();
    let db = Database::inspect_with_pages(&path, options)?;
    let open_ms = start.elapsed().as_millis();
    let initial = db.page_stats()?;
    assert_eq!(initial["index_overlay_keys"], 0);
    assert_eq!(initial["index_memberships"], ROWS);
    assert_eq!(initial["page_read_bytes"], 0);
    let mut s = db.login("admin", &pw)?;
    let start = Instant::now();
    for i in 0..1024 {
        let id = BASE + (i * 7919) % ROWS;
        assert_eq!(
            s.sql(
                "select id from work.items where sku=@v",
                json!({"v":sku(id)})
            )?,
            json!([{"id":id}])
        );
    }
    let lookup_ms = start.elapsed().as_millis();
    let after = db.page_stats()?;
    assert!(after["evictions"].as_u64().unwrap() > 0);
    assert!(after["cached_bytes"].as_u64().unwrap() <= options.cache_bytes as u64);
    let start = Instant::now();
    assert_eq!(s.integrity()?["rows"], ROWS);
    let integrity_ms = start.elapsed().as_millis();
    let peak = proc_number("/proc/self/status", "VmHWM:");
    println!(
        "{}",
        json!({"address_space_limit_bytes":limit,"peak_rss_kib":peak,"build_ms":build_ms,
        "incremental":incremental,"full":full,"all_segment_bytes":written,"open_ms":open_ms,
        "lookup_ms":lookup_ms,"lookups":1024,"initial":initial,"after":after,"integrity_ms":integrity_ms,"verified_rows":ROWS})
    );
    Ok(())
}

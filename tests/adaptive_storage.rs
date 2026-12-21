use pulsedb::{Database, Error, MemoryGroup, Result, RowLayout, Session, StorageProfile};
use serde_json::{Value as V, json};
use std::path::Path;
use std::time::Instant;

const PW: &str = "isolated fixture only";

fn setup(
    path: &Path,
    layout: RowLayout,
    memory: Option<MemoryGroup>,
) -> Result<(Database, Session)> {
    let db = Database::create_with_profile(
        path,
        PW,
        StorageProfile {
            memory,
            layout,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t(id int primary key,n int,body text)",
        V::Null,
    )?;
    Ok((db, s))
}
fn seed(s: &mut Session, start: i32, n: i32) -> Result<()> {
    let rows = (start..start + n)
        .map(|id| json!([id, 0, "z".repeat(1024)]))
        .collect::<Vec<_>>();
    s.sql(
        "bulk insert into d.t(id,n,body) values @rows",
        json!({"rows":rows}),
    )?;
    Ok(())
}
fn update(s: &mut Session, id: i32, n: i32) -> Result<()> {
    s.sql("update d.t set n=@n where id=@id", json!({"id":id,"n":n}))?;
    Ok(())
}
fn read(s: &mut Session, id: i32) -> Result<V> {
    s.run(json!({"op":"get","table":"d.t","id":id}))
}
#[test]
fn shared_memory_follows_snapshots_and_stores() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let memory = MemoryGroup::new(1500, 1500, 65536);
    let (a, mut sa) = setup(
        &dir.path().join("a"),
        RowLayout::Standard,
        Some(memory.clone()),
    )?;
    let (b, mut sb) = setup(
        &dir.path().join("b"),
        RowLayout::Standard,
        Some(memory.clone()),
    )?;
    seed(&mut sa, 1, 1)?;
    let mut pinned = a.login("admin", PW)?;
    pinned.sql("begin", V::Null)?;
    sa.checkpoint()?;
    seed(&mut sb, 1, 1)?;
    assert_eq!(b.page_stats()?["dirty_bytes"], 0);
    assert!(b.page_stats()?["spill_write_bytes"].as_u64().unwrap() > 1024);
    assert_eq!(read(&mut pinned, 1)?["n"], 0);
    drop(pinned);
    assert_eq!(memory.stats()["dirty"]["used_bytes"], 0);
    sb.checkpoint()?;
    assert_eq!(read(&mut sa, 1)?["n"], 0);
    assert!(a.page_stats()?["cached_bytes"].as_u64().unwrap() > 1024);
    assert_eq!(read(&mut sb, 1)?["n"], 0);
    assert_eq!(a.page_stats()?["cached_bytes"], 0);
    assert!(b.page_stats()?["cached_bytes"].as_u64().unwrap() > 1024);
    assert!(memory.stats()["redistributed_bytes"].as_u64().unwrap() > 1024);
    assert_eq!(read(&mut sa, 1)?["n"], 0);
    assert_eq!(b.page_stats()?["cached_bytes"], 0);
    drop((sa, a));
    assert_eq!(read(&mut sb, 1)?["n"], 0);
    assert!(b.page_stats()?["cached_bytes"].as_u64().unwrap() > 1024);
    drop((sb, b));
    for name in ["metadata", "dirty", "cache"] {
        let stats = &memory.stats()[name];
        assert_eq!(stats["used_bytes"], 0);
        assert!(stats["peak_bytes"].as_u64().unwrap() <= stats["limit_bytes"].as_u64().unwrap());
    }
    Ok(())
}
#[test]
fn concurrent_store_probes_respect_group_ceiling() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let memory = MemoryGroup::new(2400, 65536, 1 << 20);
    let mut stores = Vec::new();
    for id in 0..4 {
        let (db, mut s) = setup(
            &dir.path().join(id.to_string()),
            RowLayout::Standard,
            Some(memory.clone()),
        )?;
        seed(&mut s, 1, 1)?;
        update(&mut s, 1, id)?;
        s.checkpoint()?;
        stores.push((db, s));
    }
    let barrier = std::sync::Barrier::new(stores.len());
    std::thread::scope(|scope| {
        for (id, (_, s)) in stores.iter_mut().enumerate() {
            let gate = &barrier;
            scope.spawn(move || {
                gate.wait();
                for _ in 0..400 {
                    assert_eq!(read(s, 1).unwrap()["n"], id);
                }
            });
        }
    });
    assert!(memory.stats()["cache"]["peak_bytes"].as_u64().unwrap() <= 2400);
    drop(stores);
    assert_eq!(memory.stats()["cache"]["used_bytes"], 0);
    Ok(())
}
#[test]
fn shared_metadata_exhaustion_is_atomic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let memory = MemoryGroup::new(0, 0, 0);
    let (db, mut s) = setup(
        &dir.path().join("store"),
        RowLayout::Adaptive,
        Some(memory.clone()),
    )?;
    assert!(matches!(seed(&mut s, 100, 1), Err(Error::MetadataLimit)));
    assert_eq!(db.stats()?["rows"], 0);
    assert_eq!(db.page_stats()?["metadata"]["used_bytes"], 0);
    assert_eq!(memory.stats()["metadata"]["rejected"], 1);
    Ok(())
}
#[test]
fn sparse_layout_ages_across_restart_and_coalesces_dense_updates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, RowLayout::Adaptive, None)?;
    seed(&mut s, 1000, 256)?;
    let body = "x".repeat(100 << 10);
    s.sql("update d.t set body=@b where id=1000", json!({"b":body}))?;
    s.checkpoint()?;
    let standard = db.page_stats()?["directory_pages"].clone();
    update(&mut s, 1000, 1)?;
    s.checkpoint()?;
    assert_eq!(db.page_stats()?["small_page_tables"], 0);
    drop((db, s));
    let db = Database::open_with_profile(
        &path,
        StorageProfile {
            layout: RowLayout::Adaptive,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    let mut pinned = db.login("admin", PW)?;
    pinned.sql("begin", V::Null)?;
    let before = db.stats()?["wal_bytes"].as_u64().unwrap();
    update(&mut s, 1000, 2)?;
    assert!(db.stats()?["wal_bytes"].as_u64().unwrap() - before < 1024);
    s.checkpoint()?;
    assert_eq!(db.page_stats()?["small_page_tables"], 1);
    assert_eq!(
        db.write_stats()?["checkpoint"]["pages"]["layout_switches"],
        1
    );
    assert!(
        db.write_stats()?["checkpoint"]["pages"]["reused_pages"]
            .as_u64()
            .unwrap()
            > 0
    );
    for pass in 3..=4 {
        s.sql("begin", V::Null)?;
        for id in 1000..1256 {
            update(&mut s, id, pass)?;
        }
        s.sql("commit", V::Null)?;
        s.checkpoint()?;
        assert_eq!(
            db.page_stats()?["small_page_tables"],
            if pass == 3 { 1 } else { 0 }
        );
    }
    assert_eq!(db.page_stats()?["directory_pages"], standard);
    for (session, n) in [(&mut pinned, 1), (&mut s, 4)] {
        let row = read(session, 1000)?;
        assert_eq!(row["n"], n);
        assert_eq!(row["body"], body);
    }
    drop((pinned, s, db));
    let copy = dir.path().join("copy");
    Database::inspect(&path)?
        .login("admin", PW)?
        .compact(&copy)?;
    let mut s = Database::open(copy)?.login("admin", PW)?;
    let row = read(&mut s, 1000)?;
    assert_eq!(row["n"], 4);
    assert_eq!(row["body"], body);
    Ok(())
}

#[test]
fn concurrent_stores_share_limits_under_checkpoint_load() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let group = MemoryGroup::new(70000, 64000, 4 << 20);
    let barrier = std::sync::Barrier::new(3);
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        for i in 0..3 {
            let path = dir.path().join(i.to_string());
            let memory = group.clone();
            let start = &barrier;
            jobs.push(scope.spawn(move || -> Result<()> {
                start.wait();
                let (db, mut s) = setup(&path, RowLayout::Small, Some(memory))?;
                seed(&mut s, 1000, 192)?;
                s.checkpoint()?;
                for id in 1000..1192 {
                    assert_eq!(read(&mut s, id)?["n"], 0);
                }
                assert_eq!(db.stats()?["rows"], 192);
                Ok(())
            }));
        }
        for job in jobs {
            job.join().unwrap()?;
        }
        Ok(())
    })?;
    for name in ["metadata", "dirty", "cache"] {
        let stats = &group.stats()[name];
        assert_eq!(stats["used_bytes"], 0);
        let peak = stats["peak_bytes"].as_u64().unwrap();
        assert!(peak > 0 && peak <= stats["limit_bytes"].as_u64().unwrap());
    }
    Ok(())
}

#[test]
#[ignore = "release layout comparison"]
fn layout_benchmark() -> Result<()> {
    for moving in [false, true] {
        for repeat in 0..3 {
            let mut policies = [RowLayout::Standard, RowLayout::Small, RowLayout::Adaptive];
            policies.rotate_left(repeat);
            for layout in policies {
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("store");
                let (db, mut s) = setup(&path, layout, None)?;
                seed(&mut s, 10000, 2048)?;
                s.checkpoint()?;
                let mut wal = 0;
                let mut checkpoints = 0;
                let mut row_bytes = 0;
                let mut incremental = 0;
                let mut switches = 0;
                let mut switch_bytes = 0;
                let start = Instant::now();
                for pass in 1..=12 {
                    let before = db.stats()?["wal_bytes"].as_u64().unwrap();
                    s.sql("begin", V::Null)?;
                    for i in 0..8 {
                        let offset = if moving { (pass * 79) % 256 } else { 0 };
                        update(&mut s, 10000 + i * 256 + offset, pass)?;
                    }
                    s.sql("commit", V::Null)?;
                    wal += db.stats()?["wal_bytes"].as_u64().unwrap() - before;
                    s.checkpoint()?;
                    let cp = &db.write_stats()?["checkpoint"];
                    let size = cp["segment_bytes"].as_u64().unwrap();
                    checkpoints += size;
                    row_bytes += cp["pages"]["row_bytes"].as_u64().unwrap();
                    if cp["pages"]["depth"] != 0 {
                        incremental += size;
                    }
                    if cp["pages"]["layout_switches"] != 0 {
                        switches += 1;
                        switch_bytes += size;
                    }
                }
                let us = start.elapsed().as_micros() as u64;
                let pages = db.page_stats()?;
                drop((db, s));
                let db = Database::open(&path)?;
                let mut s = db.login("admin", PW)?;
                assert_eq!(s.integrity()?["rows"], 2048);
                for i in 0..8 {
                    for pass in 1..=12 {
                        let offset = if moving { (pass * 79) % 256 } else { 0 };
                        assert_eq!(
                            read(&mut s, 10000 + i * 256 + offset)?["n"],
                            if moving { pass } else { 12 }
                        );
                    }
                }
                println!(
                    "LAYOUT {}",
                    json!({
                        "moving":moving,"repeat":repeat,"layout":layout,"wal":wal,
                        "segments":checkpoints,"row_bytes":row_bytes,"incremental":incremental,
                        "switches":switches,"switch_segment_bytes":switch_bytes,"elapsed_us":us,
                        "page_reads":pages["page_read_bytes"],"metadata":pages["metadata"]["used_bytes"],
                        "directory_pages":pages["directory_pages"]
                    })
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "release shared memory comparison"]
fn shared_budget_benchmark() -> Result<()> {
    for repeat in 0..3 {
        for constrained in [repeat % 2 == 0, repeat % 2 != 0] {
            let dir = tempfile::tempdir()?;
            let group = if constrained {
                MemoryGroup::new(128 << 10, 256 << 10, 2 << 20)
            } else {
                MemoryGroup::new(8 << 20, 8 << 20, 2 << 20)
            };
            let mut stores = Vec::new();
            for i in 0..3 {
                stores.push(setup(
                    &dir.path().join(i.to_string()),
                    RowLayout::Standard,
                    Some(group.clone()),
                )?);
            }
            let start = Instant::now();
            let mut spilled = 0;
            let mut reads = 0;
            for (_, s) in &mut stores {
                seed(s, 10000, 512)?;
            }
            for (db, s) in &mut stores {
                s.checkpoint()?;
                for _ in 0..2 {
                    for i in (0..512).step_by(8) {
                        assert_eq!(read(s, 10000 + i)?["n"], 0);
                    }
                }
                let stats = db.page_stats()?;
                spilled += stats["spill_write_bytes"].as_u64().unwrap();
                reads += stats["page_read_bytes"].as_u64().unwrap();
            }
            let us = start.elapsed().as_micros() as u64;
            let counters = group.stats();
            assert_eq!(spilled > 0, constrained);
            println!(
                "MEMORY {}",
                json!({"repeat":repeat,"constrained":constrained,"elapsed_us":us,"page_reads":reads,"spill_bytes":spilled,"group":counters})
            );
        }
    }
    Ok(())
}

#[cfg(feature = "network")]
#[test]
fn cli_selects_layout_per_table_and_rejects_unknown_mode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, RowLayout::Standard, None)?;
    seed(&mut s, 1000, 128)?;
    s.sql("create table d.dense(id int primary key,n int)", V::Null)?;
    s.sql("insert into d.dense(id,n) values(1,0),(2,0)", V::Null)?;
    drop((db, s));
    let checkpoint = |mode: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_pulsedb"))
            .env_remove("DATABASE_URL")
            .env("PULSE_PASSWORD", PW)
            .env("PULSE_ROW_LAYOUT", mode)
            .arg("checkpoint")
            .arg(&path)
            .output()
    };
    assert!(!checkpoint("typo")?.status.success());
    for pass in 1..=3 {
        let mut s = Database::open(&path)?.login("admin", PW)?;
        update(&mut s, 1000, pass)?;
        s.sql("update d.dense set n=@n where id=1", json!({"n":pass}))?;
        drop(s);
        let result = checkpoint("adaptive")?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let db = Database::open(&path)?;
    assert_eq!(db.page_stats()?["small_page_tables"], 1);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 130);
    Ok(())
}

use pulsedb::{Database, MemoryGroup, ReclaimOptions, Result, RowLayout, Session, StorageProfile};
use serde_json::{Value as V, json};
use std::path::Path;
use std::time::Instant;

const PW: &str = "isolated fixture only";
fn profile(layout: RowLayout) -> StorageProfile {
    StorageProfile {
        layout,
        ..Default::default()
    }
}
fn setup(path: &Path, profile: StorageProfile) -> Result<(Database, Session)> {
    let db = Database::create_with_profile(path, PW, profile)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t(id int primary key,n int,body text,doc json)",
        V::Null,
    )?;
    Ok((db, s))
}
fn sweep(s: &Session) -> Result<()> {
    for _ in 0..4 {
        s.reclaim_with_options(ReclaimOptions {
            apply: true,
            blobs: true,
            ..Default::default()
        })?;
    }
    Ok(())
}
fn old_reader(path: &Path, ok: bool) {
    if let Some(binary) = std::env::var_os("PULSE_PREVIOUS_SERVER") {
        let output = std::process::Command::new(binary)
            .env_remove("DATABASE_URL")
            .env("PULSE_PASSWORD", PW)
            .arg("check")
            .arg(path)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), ok, "{:?}", output);
        if !ok {
            assert!(String::from_utf8_lossy(&output.stderr).contains("invalid manifest"));
        }
    }
}

#[test]
fn split_fields_preserve_indexes_recovery_and_old_snapshots() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    let body = "Ē".repeat(4096);
    let doc = json!({"name":"Rīga","list":["x".repeat(6000),42]});
    s.sql(
        "insert into d.t(id,n,body,doc) values(1,0,@b,@d)",
        json!({"b":body,"d":doc}),
    )?;
    s.checkpoint()?;
    drop((s, db));
    old_reader(&path, true);
    let db = Database::open_with_profile(&path, profile(RowLayout::Adaptive))?;
    let mut s = db.login("admin", PW)?;
    s.sql("update d.t set n=1 where id=1", V::Null)?;
    s.checkpoint()?;
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["split_fields"], 2);
    assert_eq!(s.integrity()?["live_blobs"], 2);
    drop((db, s));
    old_reader(&path, false);
    let db = Database::open_with_profile(&path, profile(RowLayout::Adaptive))?;
    let mut s = db.login("admin", PW)?;
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    let get = json!({"op":"get","table":"d.t","id":1});
    assert_eq!(reader.run(get.clone())?["doc"], doc);
    s.sql("create index ix on d.t(body)", V::Null)?;
    assert_eq!(
        s.sql("select n from d.t where body=@b", json!({"b":body}))?,
        json!([{"n":1}])
    );
    s.run(json!({"op":"patch","table":"d.t","id":1,"path":"doc/name","value":"Liepāja"}))?;
    s.checkpoint()?;
    let pages = &db.write_stats()?["checkpoint"]["pages"];
    assert_eq!(pages["carried_fields"], 1);
    assert_eq!(pages["split_fields"], 0);
    let backup = dir.path().join("backup");
    s.backup(&backup)?;
    old_reader(&backup, true);
    let mut restored = Database::open(&backup)?.login("admin", PW)?;
    assert_eq!(restored.run(get.clone())?["doc"]["name"], "Liepāja");
    assert_eq!(restored.run(get.clone())?["body"], body);
    assert_eq!(restored.integrity()?["live_blobs"], 0);
    for n in 2..6 {
        s.sql("update d.t set n=@n where id=1", json!({"n":n}))?;
        s.checkpoint()?;
    }
    sweep(&s)?;
    assert_eq!(reader.run(get.clone())?["doc"], doc);
    drop(reader);
    sweep(&s)?;
    assert_eq!(s.integrity()?["live_blobs"], 2);
    s.sql("update d.t set n=12 where id=1", V::Null)?;
    drop((db, s));
    let mut s = Database::open(&path)?.login("admin", PW)?;
    let row = s.run(get)?;
    assert_eq!(row["n"], 12);
    assert_eq!(row["doc"]["name"], "Liepāja");
    assert_eq!(row["body"], body);
    assert_eq!(s.integrity()?["rows"], 1);
    Ok(())
}

#[test]
fn metadata_projection_skips_missing_split_but_full_read_fails() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (_db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    s.sql(
        "insert into d.t(id,n,body) values(1,1,@b)",
        json!({"b":"z".repeat(8192)}),
    )?;
    s.checkpoint()?;
    s.sql("update d.t set n=2 where id=1", V::Null)?;
    s.checkpoint()?;
    let blob = std::fs::read_dir(&path)?
        .flatten()
        .find(|f| f.file_name().len() == 64)
        .unwrap()
        .path();
    std::fs::rename(blob, dir.path().join("withheld"))?;
    assert_eq!(
        s.run(json!({"op":"get","table":"d.t","id":1,"select":["n"]}))?,
        json!({"n":2})
    );
    assert!(s.run(json!({"op":"get","table":"d.t","id":1})).is_err());
    assert!(s.integrity().is_err());
    Ok(())
}

#[test]
fn metadata_headroom_can_veto_small_pages() -> Result<()> {
    for tight in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut p = profile(RowLayout::Adaptive);
        p.memory = Some(MemoryGroup::new(
            16384,
            1 << 20,
            if tight { 16000 } else { 1 << 20 },
        ));
        let (db, mut s) = setup(&dir.path().join("store"), p)?;
        let rows = (0..128)
            .map(|i| json!([i, "x".repeat(1024)]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into d.t(id,body) values @rows",
            json!({"rows":rows}),
        )?;
        s.checkpoint()?;
        let cp = &db.write_stats()?["checkpoint"]["pages"];
        assert_eq!(cp["cache_adjustments"], 1);
        assert_eq!(cp["metadata_vetoes"], u64::from(tight));
        assert_eq!(db.page_stats()?["small_page_tables"], u64::from(!tight));
    }
    Ok(())
}

#[test]
#[ignore = "measure placement and page sizing"]
fn field_benchmark() -> Result<()> {
    for repeat in 0..3 {
        let mut policies = [RowLayout::Standard, RowLayout::Small, RowLayout::Adaptive];
        policies.rotate_left(repeat);
        for layout in policies {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("store");
            let mut profile = profile(layout);
            profile.memory = Some(MemoryGroup::new(32 << 10, 4 << 20, 2 << 20));
            let (db, mut s) = setup(&path, profile)?;
            let rows = (0..48)
                .map(|i| json!([i, 0, format!("{i:02}{}", "v".repeat(12286))]))
                .collect::<Vec<_>>();
            s.sql(
                "bulk insert into d.t(id,n,body) values @rows",
                json!({"rows":rows}),
            )?;
            s.checkpoint()?;
            let mut segments = 0;
            let mut wal = 0;
            let mut installed = 0;
            let mut first = 0;
            let mut first_us = 0;
            let start = Instant::now();
            for pass in 1..=8 {
                let before = db.stats()?["wal_bytes"].as_u64().unwrap();
                s.sql("begin", V::Null)?;
                for id in 0..48 {
                    s.sql(
                        "update d.t set n=@n where id=@id",
                        json!({"n":pass,"id":id}),
                    )?;
                }
                s.sql("commit", V::Null)?;
                wal += db.stats()?["wal_bytes"].as_u64().unwrap() - before;
                s.checkpoint()?;
                let cp = &db.write_stats()?["checkpoint"];
                segments += cp["segment_bytes"].as_u64().unwrap();
                installed += cp["pages"]["split_bytes"].as_u64().unwrap();
                if pass == 1 {
                    first = segments + installed;
                    first_us = start.elapsed().as_micros() as u64;
                }
            }
            let us = start.elapsed().as_micros() as u64;
            let before = db.page_stats()?["page_read_bytes"].as_u64().unwrap();
            let start = Instant::now();
            for i in 0..480 {
                let r = s.run(json!({"op":"get","table":"d.t","id":i%48,"select":["n"]}))?;
                assert_eq!(r["n"], 8);
            }
            let point_us = start.elapsed().as_micros() as u64;
            let stats = db.page_stats()?;
            let read_bytes = stats["page_read_bytes"].as_u64().unwrap() - before;
            assert_eq!(s.integrity()?["rows"], 48);
            assert_eq!(
                s.integrity()?["live_blobs"],
                if layout == RowLayout::Adaptive { 48 } else { 0 }
            );
            println!(
                "FIELDS {}",
                json!({
                    "repeat":repeat,"layout":layout,"write_us":us,"first_us":first_us,"first_bytes":first,
                    "segments":segments,"new_blob_bytes":installed,"wal":wal,"point_us":point_us,
                    "point_bytes":read_bytes,"pages":stats["directory_pages"]
                })
            );
        }
    }
    Ok(())
}

#[test]
fn placement_limits_and_shared_payload_lifetime() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    let rows = (100..230)
        .map(|id| json!([id, 0, "h".repeat(4094)]))
        .collect::<Vec<_>>();
    s.sql(
        "bulk insert into d.t(id,n,body) values @rows",
        json!({"rows":rows}),
    )?;
    s.checkpoint()?;
    for pass in 1..=2 {
        s.sql("begin", V::Null)?;
        for id in 100..230 {
            s.sql(
                "update d.t set n=@n where id=@id",
                json!({"n":pass,"id":id}),
            )?;
        }
        s.sql("commit", V::Null)?;
        s.checkpoint()?;
        let cp = &db.write_stats()?["checkpoint"]["pages"];
        assert_eq!(cp["split_fields"], if pass == 1 { 128 } else { 2 });
        assert_eq!(cp["carried_fields"], if pass == 1 { 0 } else { 128 });
        assert_eq!(s.integrity()?["live_blobs"], 1);
    }
    let mut pinned = db.login("admin", PW)?;
    pinned.sql("begin", V::Null)?;
    for pass in 0..3 {
        s.sql("begin", V::Null)?;
        for id in 100..230 {
            s.sql(
                "update d.t set body=@b where id=@id",
                json!({"b":format!("tiny-{pass}"),"id":id}),
            )?;
        }
        s.sql("commit", V::Null)?;
        s.checkpoint()?;
    }
    sweep(&s)?;
    assert_eq!(
        pinned.run(json!({"op":"get","table":"d.t","id":101}))?["body"],
        "h".repeat(4094)
    );
    drop(pinned);
    sweep(&s)?;
    let report = s.integrity()?;
    assert_eq!(report["live_blobs"], 0);
    assert_eq!(report["historical_blobs"], 0);
    Ok(())
}

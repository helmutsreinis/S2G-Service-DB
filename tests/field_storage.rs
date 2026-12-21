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
    assert_eq!(s.integrity()?["live_blobs"], 1);
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["packed_fields"], 2);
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
    assert_eq!(s.integrity()?["live_blobs"], 1);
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
                installed += cp["pages"]["staged_bytes"].as_u64().unwrap();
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
                if layout == RowLayout::Adaptive { 3 } else { 0 }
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
        assert_eq!(cp["staged_payloads"], 1);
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

#[test]
fn partition_hints_follow_changes_in_projection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (db, mut s) = setup(&dir.path().join("store"), profile(RowLayout::Adaptive))?;
    let part = |id: i32| crc32fast::hash(id.to_string().as_bytes()) % 16;
    let same = (2..1000).find(|&x| part(x) == part(1)).unwrap();
    let other = (2..1000).find(|&x| part(x) != part(1)).unwrap();
    for id in [1, same, other] {
        s.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":"a".repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for pass in 1..=2 {
        for id in [1, other] {
            let col = if (id == 1) == (pass == 1) {
                "body"
            } else {
                "n"
            };
            for _ in 0..256 {
                let result = s.run(json!({"op":"get","table":"d.t","id":id,"select":[col]}))?;
                assert!(result.get(col).is_some());
            }
        }
        for id in [1, same, other] {
            s.sql(
                "update d.t set n=@n where id=@id",
                json!({"id":id,"n":pass}),
            )?;
        }
        s.checkpoint()?;
        let cp = &db.write_stats()?["checkpoint"]["pages"];
        assert_eq!(cp["sampled_inline"], 3 - pass);
        assert_eq!(cp["split_fields"], pass);
        assert_eq!(cp["staged_payloads"], 1);
        assert_eq!(s.integrity()?["rows"], 3);
    }
    assert_eq!(db.page_stats()?["field_sample_entries"], 2);
    Ok(())
}

#[test]
fn rejected_results_release_shared_query_charges() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let group = MemoryGroup::new(1 << 20, 1 << 20, 1 << 20).with_query_bytes(6000);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    let (_a, mut a) = setup(&dir.path().join("a"), p.clone())?;
    let (_b, mut b) = setup(&dir.path().join("b"), p)?;
    for s in [&mut a, &mut b] {
        for id in 1..=3 {
            s.sql(
                "insert into d.t(id,n,body) values(@id,1,@b)",
                json!({"id":id,"b":"a".repeat(3200)}),
            )?;
        }
        for result in [
            s.run(json!({"op":"get_many","table":"d.t","ids":[1,2]})),
            s.sql("select body from d.t", V::Null),
            s.sql("select distinct body from d.t", V::Null),
        ] {
            assert_eq!(result.unwrap_err().code(), "QUERY_LIMIT");
            assert_eq!(group.stats()["query"]["used_bytes"], 0);
        }
        assert_eq!(
            s.sql("select n from d.t where id=1", V::Null)?,
            json!([{"n":1}])
        );
    }
    let q = &group.stats()["query"];
    assert!(q["peak_bytes"].as_u64().unwrap() <= 6000);
    assert!(q["rejected"].as_u64().unwrap() >= 6);
    assert_eq!(q["used_bytes"], 0);
    Ok(())
}

#[test]
fn worker_failure_does_not_publish_incomplete_checkpoint() -> Result<()> {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    for id in 0..8 {
        s.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":id.to_string().repeat(5000)}),
        )?;
    }
    s.checkpoint()?;
    for id in 0..8 {
        s.sql("update d.t set n=1 where id=@id", json!({"id":id}))?;
    }
    let mut members: Vec<_> = (0..8).map(|id| id.to_string().repeat(5000)).collect();
    members.sort_by_key(|s| hex::encode(Sha256::digest(serde_json::to_vec(s).unwrap())));
    let bad = path.join(hex::encode(Sha256::digest(serde_json::to_vec(&members)?)));
    std::fs::write(&bad, b"corrupt")?;
    assert!(s.checkpoint().is_err());
    drop((s, db));
    std::fs::remove_file(bad)?;
    let db = Database::open_with_profile(&path, profile(RowLayout::Adaptive))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["live_blobs"], 0);
    assert_eq!(
        s.sql("select n from d.t where id=4", V::Null)?,
        json!([{"n":1}])
    );
    s.checkpoint()?;
    assert_eq!(s.integrity()?["live_blobs"], 1);
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["packed_fields"], 8);
    Ok(())
}

#[test]
#[ignore = "mixed point reads, scalar writes and full replacements"]
fn mixed_partition_benchmark() -> Result<()> {
    for repeat in 0..3 {
        for reads in [95, 50, 10] {
            for hot in [false, true] {
                let mut modes = [RowLayout::Standard, RowLayout::Adaptive];
                modes.rotate_left(repeat % 2);
                for layout in modes {
                    let dir = tempfile::tempdir()?;
                    let group = MemoryGroup::new(32 << 10, 4 << 20, 2 << 20)
                        .with_query_bytes(1 << 20)
                        .with_transient_bytes(4 << 20)
                        .with_temp_bytes(8 << 20);
                    let mut p = profile(layout);
                    p.memory = Some(group.clone());
                    let (db, mut s) = setup(&dir.path().join("store"), p)?;
                    let mut bodies: Vec<_> = (0..32)
                        .map(|id| format!("{id:02}{}", "v".repeat(8190)))
                        .collect();
                    let rows: Vec<_> = bodies
                        .iter()
                        .enumerate()
                        .map(|(i, b)| json!([i, 0, b]))
                        .collect();
                    s.sql(
                        "bulk insert into d.t(id,n,body) values @rows",
                        json!({"rows":rows}),
                    )?;
                    s.checkpoint()?;
                    let mut values = [0; 32];
                    let mut writes = 0;
                    let mut segments = 0;
                    let mut split = 0;
                    let mut sampled_inline = 0;
                    let mut checkpoint_us = 0;
                    let mut replaced = 0;
                    let start = Instant::now();
                    let mut files = 0;
                    let mut deferred = 0;
                    let mut timings = Vec::new();
                    for pass in 0..40 {
                        s.sql("begin", V::Null)?;
                        for i in 0..100 {
                            let seq: usize = pass * 100 + i;
                            let id =
                                (seq * 17) % if hot && !seq.is_multiple_of(5) { 4 } else { 32 };
                            if (i * 37 + pass * 11) % 100 < reads {
                                let field = if id < 4 { "body" } else { "n" };
                                let r = s.run(
                                    json!({"op":"get","table":"d.t","id":id,"select":[field]}),
                                )?;
                                if id < 4 {
                                    assert_eq!(r["body"], bodies[id]);
                                } else {
                                    assert_eq!(r["n"], values[id]);
                                }
                            } else {
                                writes += 1;
                                values[id] += 1;
                                if writes % 10 == 0 {
                                    replaced += 1;
                                    bodies[id] = format!("{seq:04}{}", "w".repeat(8188));
                                    s.sql(
                                        "update d.t set n=@n,body=@b where id=@id",
                                        json!({"id":id,"n":values[id],"b":bodies[id]}),
                                    )?;
                                } else {
                                    s.sql(
                                        "update d.t set n=@n where id=@id",
                                        json!({"id":id,"n":values[id]}),
                                    )?;
                                }
                            }
                        }
                        s.sql("commit", V::Null)?;
                        let timer = Instant::now();
                        s.checkpoint()?;
                        let duration = timer.elapsed().as_micros() as u64;
                        checkpoint_us += duration;
                        timings.push(duration);
                        let cp = &db.write_stats()?["checkpoint"];
                        segments += cp["segment_bytes"].as_u64().unwrap();
                        split += cp["pages"]["staged_bytes"].as_u64().unwrap();
                        files += cp["pages"]["staged_payloads"].as_u64().unwrap();
                        deferred += cp["pages"]["cost_deferred"].as_u64().unwrap();
                        sampled_inline += cp["pages"]["sampled_inline"].as_u64().unwrap();
                    }
                    let elapsed_us = start.elapsed().as_micros() as u64;
                    timings.sort_unstable();
                    assert_eq!(group.stats()["transient"]["used_bytes"], 0);
                    assert_eq!(group.stats()["temp"]["used_bytes"], 0);
                    assert_eq!(s.integrity()?["rows"], 32);
                    for id in 0..32 {
                        let row = s.run(json!({"op":"get","table":"d.t","id":id}))?;
                        assert_eq!(row["n"], values[id]);
                        assert_eq!(row["body"], bodies[id]);
                    }
                    assert_eq!(group.stats()["query"]["used_bytes"], 0);
                    println!(
                        "MIXED {}",
                        json!({"repeat":repeat,"reads_pct":reads,"hot":hot,"layout":layout,"writes":writes,"replacements":replaced,"elapsed_us":elapsed_us,"checkpoint_us":checkpoint_us,"segments":segments,"new_blob_bytes":split,"sampled_inline":sampled_inline,"peak_query":group.stats()["query"]["peak_bytes"],"peak_transient":group.stats()["transient"]["peak_bytes"],"files":files,"cost_deferred":deferred,"checkpoint_p95_us":timings[37],"checkpoint_max_us":timings[39]})
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn suspended_sort_competes_with_another_store_until_rollback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let group = MemoryGroup::new(1 << 20, 1 << 20, 1 << 20).with_query_bytes(16000);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    let (_a, mut a) = setup(&dir.path().join("a"), p.clone())?;
    let (_b, mut b) = setup(&dir.path().join("b"), p)?;
    for s in [&mut a, &mut b] {
        for id in 1..=3 {
            s.sql(
                "insert into d.t(id,n,body) values(@id,1,@b)",
                json!({"id":id,"b":"a".repeat(3200)}),
            )?;
        }
    }
    let read = json!({"op":"get_many","table":"d.t","ids":[1,2,3]});
    a.sql("begin", V::Null)?;
    let page = a.run(json!({
        "op":"stream_page","sql":"select id,n,body from d.t order by n,id","page":{"size":1}
    }))?;
    assert!(!page["next"].is_null());
    assert!(group.stats()["query"]["used_bytes"].as_u64().unwrap() >= 9600);
    assert_eq!(b.run(read.clone()).unwrap_err().code(), "QUERY_LIMIT");
    a.sql("rollback", V::Null)?;
    assert_eq!(group.stats()["query"]["used_bytes"], 0);
    assert_eq!(b.run(read)?.as_array().unwrap().len(), 3);
    Ok(())
}

#[test]
fn sparse_rewrite_waits_for_projection_savings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (db, mut s) = setup(&dir.path().join("store"), profile(RowLayout::Adaptive))?;
    let rows: Vec<_> = (0..32).map(|id| json!([id, 0, "z".repeat(8192)])).collect();
    s.sql(
        "bulk insert into d.t(id,n,body) values @rows",
        json!({"rows":rows}),
    )?;
    s.checkpoint()?;
    s.sql("update d.t set n=1 where id=0", V::Null)?;
    s.checkpoint()?;
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["cost_deferred"], 1);
    assert_eq!(s.integrity()?["live_blobs"], 0);
    for _ in 0..80 {
        assert_eq!(
            s.run(json!({"op":"get","table":"d.t","id":0,"select":["n"]}))?["n"],
            1
        );
    }
    s.sql("update d.t set n=2 where id=0", V::Null)?;
    s.checkpoint()?;
    assert_eq!(s.integrity()?["live_blobs"], 1);
    Ok(())
}

#[test]
fn shared_spill_limit_recovers_after_other_store_closes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let group = MemoryGroup::new(0, 0, 1 << 20)
        .with_temp_bytes(6000)
        .with_transient_bytes(1 << 20);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    p.limits.temp_bytes = Some(5500);
    let (a, mut sa) = setup(&dir.path().join("a"), p.clone())?;
    let (b, mut sb) = setup(&dir.path().join("b"), p)?;
    let sql = "insert into d.t(id,n,body) values(1,1,@b)";
    let params = json!({"b":"x".repeat(4000)});
    sa.sql(sql, params.clone())?;
    assert_eq!(
        sb.sql(sql, params.clone()).unwrap_err().code(),
        "TEMP_LIMIT"
    );
    assert_eq!(b.page_stats()?["temp"]["used_bytes"], 0);
    assert!(group.stats()["temp"]["rejected"].as_u64().unwrap() > 0);
    drop((sa, a));
    assert_eq!(group.stats()["temp"]["used_bytes"], 0);
    sb.sql(sql, params)?;
    assert_eq!(sb.sql("select n from d.t", V::Null)?, json!([{"n":1}]));
    assert_eq!(group.stats()["transient"]["used_bytes"], 0);
    Ok(())
}

#[test]
fn page_and_checkpoint_reservations_fail_cleanly() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Standard))?;
    s.sql(
        "insert into d.t(id,n,body) values(1,0,@b)",
        json!({"b":"z".repeat(8192)}),
    )?;
    s.checkpoint()?;
    drop((db, s));
    let group = MemoryGroup::new(0, 1 << 20, 1 << 20).with_transient_bytes(4096);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    let db = Database::open_with_profile(&path, p)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.run(json!({"op":"get","table":"d.t","id":1}))
            .unwrap_err()
            .code(),
        "TRANSIENT_LIMIT"
    );
    assert_eq!(group.stats()["transient"]["used_bytes"], 0);
    drop((db, s));
    let group = MemoryGroup::new(0, 1 << 20, 1 << 20).with_transient_bytes(150000);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    let db = Database::open_with_profile(&path, p)?;
    let mut s = db.login("admin", PW)?;
    s.sql("update d.t set n=2 where id=1", V::Null)?;
    assert_eq!(s.checkpoint().unwrap_err().code(), "TRANSIENT_LIMIT");
    assert_eq!(group.stats()["transient"]["used_bytes"], 0);
    drop((db, s));
    let mut s = Database::open(&path)?.login("admin", PW)?;
    assert_eq!(s.sql("select n from d.t", V::Null)?, json!([{"n":2}]));
    Ok(())
}

#[test]
fn packed_member_reads_and_whole_file_integrity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    for id in 1..=4 {
        s.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":id.to_string().repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for id in 1..=4 {
        s.sql("update d.t set n=1 where id=@id", json!({"id":id}))?;
    }
    s.checkpoint()?;
    assert_eq!(
        db.write_stats()?["checkpoint"]["pages"]["staged_payloads"],
        1
    );
    let file = std::fs::read_dir(&path)?
        .flatten()
        .find(|f| f.file_name().len() == 64)
        .unwrap()
        .path();
    let mut data = std::fs::read(&file)?;
    let pos = data.windows(5).position(|w| w == b"22222").unwrap();
    data[pos] = b'9';
    std::fs::write(&file, &data)?;
    let get = |id| json!({"op":"get","table":"d.t","id":id});
    assert_eq!(s.run(get(1))?["body"], "1".repeat(8192));
    assert!(s.run(get(2)).is_err());
    assert!(s.integrity().is_err());
    data[pos] = b'2';
    data[0] = b' ';
    std::fs::write(&file, &data)?;
    assert!(s.integrity().is_err());
    data[0] = b'[';
    std::fs::write(&file, &data)?;
    assert_eq!(s.integrity()?["live_blobs"], 1);
    let mut pinned = db.login("admin", PW)?;
    pinned.sql("begin", V::Null)?;
    for pass in 0..3 {
        for id in 1..=4 {
            s.sql(
                "update d.t set body=@b where id=@id",
                json!({"id":id,"b":format!("tiny-{pass}")}),
            )?;
        }
        s.checkpoint()?;
    }
    sweep(&s)?;
    assert_eq!(pinned.run(get(3))?["body"], "3".repeat(8192));
    drop(pinned);
    sweep(&s)?;
    assert!(!file.exists());
    Ok(())
}

#[test]
fn pc16_upgrade_preserves_existing_digests() -> Result<()> {
    let Some(server) = std::env::var_os("PULSE_PC16_SERVER") else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Standard))?;
    for id in 1..=4 {
        s.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":id.to_string().repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for id in 1..=4 {
        s.sql("update d.t set n=1 where id=@id", json!({"id":id}))?;
    }
    drop((s, db));
    let output = std::process::Command::new(server)
        .env_remove("DATABASE_URL")
        .env("PULSE_PASSWORD", PW)
        .env("PULSE_ROW_LAYOUT", "adaptive")
        .arg("checkpoint")
        .arg(&path)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let db = Database::open_with_profile(&path, profile(RowLayout::Adaptive))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["live_blobs"], 4);
    s.sql("update d.t set n=2 where id=1", V::Null)?;
    s.checkpoint()?;
    assert_eq!(
        db.write_stats()?["checkpoint"]["pages"]["carried_fields"],
        1
    );
    drop((s, db));
    old_reader(&path, false);
    let mut s = Database::open(&path)?.login("admin", PW)?;
    assert_eq!(s.integrity()?["live_blobs"], 4);
    assert_eq!(
        s.run(json!({"op":"get","table":"d.t","id":1}))?["body"],
        "1".repeat(8192)
    );
    Ok(())
}

#[test]
fn automatic_pack_compaction_preserves_pinned_and_carried_members() -> Result<()> {
    compact_fixture(0)
}

#[test]
fn large_pack_compaction_reuses_unrelated_pages() -> Result<()> {
    compact_fixture(4500)
}

#[test]
fn partitioned_compaction_above_65536_rows() -> Result<()> {
    compact_fixture(65_750)
}

fn compact_fixture(extra: usize) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, profile(RowLayout::Adaptive))?;
    for id in 0..8 {
        s.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":id.to_string().repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for id in 0..8 {
        s.sql("update d.t set n=1 where id=@id", json!({"id":id}))?;
    }
    s.checkpoint()?;
    assert_eq!(s.integrity()?["live_blobs"], 1);
    let first = &db.write_stats()?["checkpoint"]["pages"];
    assert_eq!(first["packed_fields"], 8);
    let us = first["payload_stage_us"].as_u64().unwrap();
    let expected = (7 * 8192
        + (us * 16).clamp(2048, 131072)
        + ((us * 16).saturating_sub(131072) / 4).min(393216))
        / 8;
    s.sql("update d.t set n=2 where id=0", V::Null)?;
    s.checkpoint()?;
    assert_eq!(
        db.write_stats()?["checkpoint"]["pages"]["sync_cost_bytes"],
        expected
    );
    for start in (0..extra).step_by(250) {
        let rows: Vec<_> = (start..start + 250)
            .map(|id| json!([id + 100, 0, "z".repeat(160)]))
            .collect();
        s.sql(
            "bulk insert into d.t(id,n,body) values @rows",
            json!({"rows":rows}),
        )?;
    }
    if extra > 0 {
        s.checkpoint()?;
    }
    drop((s, db));
    let old = std::fs::read_dir(&path)?
        .flatten()
        .find(|f| f.file_name().len() == 64)
        .unwrap()
        .path();
    let db = Database::open_with_profile(&path, profile(RowLayout::Adaptive))?
        .with_automatic_maintenance(pulsedb::AutomaticMaintenance {
            wal_bytes: Some(4096),
            reclaim: true,
            blobs: true,
            ..Default::default()
        })?;
    let mut s = db.login("admin", PW)?;
    let mut pin = db.login("admin", PW)?;
    pin.sql("begin", V::Null)?;
    let partitioned = extra > 65536;
    for id in 2..if partitioned { 7 } else { 8 } {
        s.sql(
            "update d.t set body=@b where id=@id",
            json!({"id":id,"b":"q".repeat(1024)}),
        )?;
    }
    s.sql("update d.t set n=3 where id=0", V::Null)?;
    db.maintenance_step()?;
    let stats = &db.write_stats()?["checkpoint"]["pages"];
    assert_eq!(stats["compacted_packs"], 1);
    if extra > 0 {
        assert!(stats["reused_pages"].as_u64().unwrap() > 0);
        assert!(stats["repack_pages"].as_u64().unwrap() > 0);
    }
    assert!(stats["pack_local_unused_bytes"].as_u64().unwrap() >= 6 * 8192);
    if extra > 65536 {
        assert!(stats["pack_partitions"].as_u64().unwrap() > 1);
        assert_eq!(stats["pack_partition"], 0);
        assert!((1..=128).contains(&stats["pack_scan_pages"].as_u64().unwrap()));
        assert_eq!(stats["pack_dead_bytes"], 0);
    } else {
        assert!(stats["pack_dead_bytes"].as_u64().unwrap() >= 6 * 8192);
    }
    let get = |id| json!({"op":"get","table":"d.t","id":id});
    if partitioned {
        // Key 7 sorts beyond the filler keys, outside the selected window.
        assert_eq!(s.integrity()?["live_blobs"], 2);
        assert_eq!(s.run(get(7))?["body"], "7".repeat(8192));
        s.sql("update d.t set body='released' where id=7", V::Null)?;
    }
    assert_eq!(s.integrity()?["live_blobs"], 1);
    assert_eq!(s.run(get(0))?["n"], 3);
    assert_eq!(s.run(get(1))?["body"], "1".repeat(8192));
    // A reused page protects its entire parent segment, including
    // obsolete roots. Cross a full consolidation and rotate past it
    // before testing that the pinned reader alone protects the pack.
    for n in 4..if extra > 0 { 14 } else { 7 } {
        s.sql("update d.t set n=@n where id=0", json!({"n":n}))?;
        s.checkpoint()?;
    }
    sweep(&s)?;
    assert!(old.exists());
    assert_eq!(pin.run(get(2))?["body"], "2".repeat(8192));
    drop(pin);
    sweep(&s)?;
    assert!(!old.exists());
    drop((db, s));
    let mut s = Database::open(&path)?.login("admin", PW)?;
    assert_eq!(s.run(get(0))?["body"], "0".repeat(8192));
    assert_eq!(s.run(get(2))?["body"], "q".repeat(1024));
    assert_eq!(s.integrity()?["rows"], 8 + extra);
    Ok(())
}

#[test]
fn decoded_budget_counts_nested_values_and_releases_on_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let group = MemoryGroup::new(1 << 20, 1 << 20, 1 << 20).with_decoded_bytes(6000);
    let mut p = profile(RowLayout::Standard);
    p.memory = Some(group.clone());
    let (_db, mut s) = setup(&path, p)?;
    s.sql(
        "insert into d.t(id,n,doc) values(1,1,@d)",
        json!({"d":{"nested":vec![1;512]}}),
    )?;
    s.sql(
        "insert into d.t(id,n,body) values(2,2,@b)",
        json!({"b":"x".repeat(1800)}),
    )?;
    s.checkpoint()?;
    assert_eq!(
        s.run(json!({"op":"get","table":"d.t","id":1}))
            .unwrap_err()
            .code(),
        "DECODED_LIMIT"
    );
    assert_eq!(group.stats()["decoded"]["used_bytes"], 0);
    assert_eq!(
        s.run(json!({"op":"get_many","table":"d.t","ids":[2,2,2]}))
            .unwrap_err()
            .code(),
        "DECODED_LIMIT"
    );
    assert_eq!(s.run(json!({"op":"get","table":"d.t","id":2}))?["n"], 2);
    let stats = &group.stats()["decoded"];
    assert_eq!(stats["used_bytes"], 0);
    assert!(stats["peak_bytes"].as_u64().unwrap() <= 6000);
    assert!(stats["rejected"].as_u64().unwrap() >= 2);
    Ok(())
}

#[test]
fn dirty_pressure_sheds_shared_cache_then_readmits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let group = MemoryGroup::new(1 << 20, 9000, 4 << 20);
    let config = || StorageProfile {
        memory: Some(group.clone()),
        ..Default::default()
    };
    let (_db, mut reader) = setup(&dir.path().join("reader"), config())?;
    let (_other, mut writer) = setup(&dir.path().join("writer"), config())?;
    for id in 0..4 {
        reader.sql(
            "insert into d.t(id,n,body) values(@id,0,@b)",
            json!({"id":id,"b":"a".repeat(8192)}),
        )?;
    }
    reader.checkpoint()?;
    let get = json!({"op":"get","table":"d.t","id":0});
    assert_eq!(reader.run(get.clone())?["n"], 0);
    assert!(group.stats()["cache"]["used_bytes"].as_u64().unwrap() > 0);
    writer.sql(
        "insert into d.t(id,n,body) values(1,1,@b)",
        json!({"b":"b".repeat(8192)}),
    )?;
    assert_eq!(group.stats()["pressure"], true);
    assert_eq!(reader.integrity()?["rows"], 4);
    assert!(group.stats()["pressure_evictions"].as_u64().unwrap() > 0);
    writer.checkpoint()?;
    assert_eq!(group.stats()["pressure"], false);
    assert_eq!(reader.run(get)?["n"], 0);
    assert!(group.stats()["cache"]["used_bytes"].as_u64().unwrap() > 0);
    Ok(())
}

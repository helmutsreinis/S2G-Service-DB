use super::*;
use std::thread;

const PW: &str = "isolated fixture only";
#[test]
fn rewrite_drains_large_suffix_and_preserves_rows() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql(
        "insert into test.items(id,label,body) values(1,'one','old'),(2,'two','delete')",
        V::Null,
    )?;
    s.checkpoint()?;
    let stage = |sql: &str| -> Result<Txn> {
        let mut tx = db.begin("admin".into(), String::new(), false);
        tx.execute(&crate::sql::parse(sql, &V::Null)?)?;
        Ok(tx)
    };
    let mut tx = stage("alter table test.items add column tax int default 7")?;
    s.sql(
        "bulk insert into test.items(id,label,body) values @rows",
        json!({"rows":(3..1027).map(|id|json!([id,id.to_string(),"new"])).collect::<Vec<_>>()}),
    )?;
    tx.prepare_schema(&db)?;
    s.sql("update test.items set body='fresh' where id=1", V::Null)?;
    s.sql("delete from test.items where id=2", V::Null)?;
    db.publish(tx)?;
    let tx = stage("alter table test.items rename column body to memo")?;
    s.sql(
        "update test.items set body='final',tax=9 where id=1",
        V::Null,
    )?;
    db.publish(tx)?;
    let tx = stage("alter table test.items drop column memo")?;
    s.checkpoint()?;
    assert!(matches!(db.publish(tx), Err(Error::Conflict)));
    let check = |s: &mut Session| -> Result<()> {
        assert_eq!(
            s.sql("select memo,tax from test.items where id=1", V::Null)?,
            json!([{"memo":"final","tax":9}])
        );
        assert_eq!(
            s.sql("select count(*) as n from test.items where tax=7", V::Null)?[0]["n"],
            1024
        );
        Ok(())
    };
    check(&mut s)?;
    let tx = stage("alter table test.items drop column memo")?;
    s.sql(
        "insert into test.items(id,label,memo,tax) values(2000,'last','gone',12)",
        V::Null,
    )?;
    db.publish(tx)?;
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert!(s.sql("select memo from test.items", V::Null).is_err());
    assert_eq!(
        s.sql("select tax from test.items where id=2000", V::Null)?,
        json!([{"tax":12}])
    );
    assert_eq!(
        s.sql("select count(*) as n from test.items", V::Null)?[0]["n"],
        1026
    );
    Ok(())
}

#[test]
fn interrupted_jobs_resume_once_and_reject_stale_schema() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql("insert into test.items(id,label) values(1,'a')", V::Null)?;
    // Simulate process loss after durable admission, before the worker publishes.
    for id in 1..=2 {
        let mut tx = db.begin("admin".into(), String::new(), false);
        let job = StoredJob {
            auto_resume: false,
            catch_up_rounds: 0,
            kind: "start_alter".into(),
            owner: "admin".into(),
            generation: tx.user().generation,
            revision: tx.base.revision(),
            epoch: tx.base.schema_epoch(),
            command: Some(crate::sql::parse(
                "alter table test.items add column tax int default 7",
                &V::Null,
            )?),
            error: None,
        };
        tx.put(Change::Job(id, job))?;
        db.publish(tx)?;
        if id == 1 {
            s.checkpoint()?;
        }
    }
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    let list = s.run(json!({"op":"list_jobs"}))?;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["state"], "interrupted");
    assert!(!list.to_string().contains("tax"));
    let resume = json!({"op":"resume_job","job":1});
    s.run(resume.clone())?;
    for _ in 0..500 {
        if s.run(json!({"op":"schema_job","job":1}))?["state"] != "running" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        s.run(json!({"op":"schema_job","job":1}))?["state"],
        "completed"
    );
    assert!(matches!(
        s.run(json!({"op":"resume_job","job":2})),
        Err(Error::Conflict)
    ));
    s.run(json!({"op":"cancel_schema","job":2}))?;
    db.shutdown()?;
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select tax from test.items", V::Null)?,
        json!([{"tax":7}])
    );
    assert!(s.run(resume).is_err());
    assert_eq!(
        s.run(json!({"op":"schema_job","job":2}))?["error"],
        "CANCELLED"
    );
    assert_eq!(
        s.run(json!({"op":"schema_job","job":1}))?["state"],
        "completed"
    );
    Ok(())
}

#[cfg(feature = "network")]
#[test]
fn online_schema_rechecks_suffix_before_publication() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    let stage = |sql: &str| -> Result<Txn> {
        let mut tx = db.begin("admin".into(), String::new(), false);
        tx.execute(&crate::sql::parse(sql, &V::Null)?)?;
        Ok(tx)
    };
    let required = "alter table test.items alter column body set not null";
    let tx = stage(required)?;
    s.sql("insert into test.items(id,label) values(1,'one')", V::Null)?;
    assert!(matches!(db.publish(tx), Err(Error::NotNull)));
    s.sql("update test.items set body='ok' where id=1", V::Null)?;
    let tx = stage("alter table test.items alter column body type varchar(2)")?;
    s.sql("update test.items set body='long' where id=1", V::Null)?;
    assert!(db.publish(tx).is_err());
    let tx = stage("alter table test.items add check(id<5)")?;
    s.sql(
        "insert into test.items(id,label,body) values(5,'five','ok')",
        V::Null,
    )?;
    assert!(db.publish(tx).is_err());
    let tx = stage(required)?;
    s.sql("update test.items set body=null where id=1", V::Null)?;
    s.sql("delete from test.items where id=1", V::Null)?;
    db.publish(tx)?;
    let tx = stage("alter table test.items add column note text")?;
    s.sql("update test.items set body='changed' where id=5", V::Null)?;
    db.publish(tx)?;
    s.run(json!({"op":"retain_changes","max_events":1,"expire_slow":true}))?;
    let tx = stage("alter table test.items add check(id>0)")?;
    s.sql(
        "insert into test.items(id,label,body) values(2,'two','ok'),(3,'three','ok')",
        V::Null,
    )?;
    // Shared roots still prove the change set after stream eviction.
    db.publish(tx)?;
    let tx = stage("alter table test.items add check(id<10)")?;
    s.sql("update test.items set body='again' where id=2", V::Null)?;
    s.sql("update test.items set body='again' where id=3", V::Null)?;
    // With both a new disk root and an expired stream reconciliation must fail closed.
    s.checkpoint()?;
    assert!(matches!(db.publish(tx), Err(Error::Conflict)));
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert!(matches!(
        s.sql("insert into test.items(id,label) values(6,'six')", V::Null),
        Err(Error::NotNull)
    ));
    assert_eq!(
        s.sql("select note,body from test.items where id=5", V::Null)?,
        json!([{"note":null,"body":"changed"}])
    );
    Ok(())
}

#[cfg(feature = "network")]
#[test]
fn index_catch_up_rejects_gaps_and_name_collisions() -> Result<()> {
    let (_dir, db, mut s) = store(Default::default())?;
    s.run(json!({"op":"retain_changes","max_events":1,"expire_slow":true}))?;
    let stage = || -> Result<Txn> {
        let mut tx = db.begin("admin".into(), String::new(), false);
        tx.execute(&json!({"op":"index","table":"test.items","index":"ix","column":"body"}))?;
        Ok(tx)
    };
    let tx = stage()?;
    s.sql(
        "insert into test.items(id,label,body) values(1,'a','first'),(2,'b','second')",
        V::Null,
    )?;
    assert!(matches!(db.publish(tx), Err(Error::Conflict)));
    let tx = stage()?;
    s.sql("create index ix on test.items(id,label)", V::Null)?;
    assert!(matches!(db.publish(tx), Err(Error::Conflict)));
    let snapshot = db.snapshot();
    assert!(!snapshot.get("test.items")?.idx.contains_key("body"));
    assert_eq!(snapshot.named("test.items").unwrap()["ix"], "id,label");
    Ok(())
}

#[cfg(feature = "network")]
#[test]
fn index_catches_up_and_replays() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql(
        "insert into test.items(id,label,body) values(1,'a','old'),(2,'b','gone')",
        V::Null,
    )?;
    let mut tx = db.begin("admin".into(), String::new(), false);
    tx.execute(&json!({"op":"index","table":"test.items","index":"ix","column":"body"}))?;
    s.sql("update test.items set body='new' where id=1", V::Null)?;
    s.sql("delete from test.items where id=2", V::Null)?;
    s.sql(
        "insert into test.items(id,label,body) values(3,'c','new')",
        V::Null,
    )?;
    db.publish(tx)?;
    db.snapshot().get("test.items")?.verify_indexes()?;
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    db.snapshot().get("test.items")?.verify_indexes()?;
    Ok(())
}

#[test]
fn adaptive_cleanup_crashes_on_both_sides_of_the_final_sync() -> Result<()> {
    const CHILD: &str = "PULSE_TEST_EXIT_BLOB_CLEANUP_SYNC";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = Database::open(path)?;
        let stage = std::env::var("PULSE_CLEANUP_STAGE")
            .unwrap()
            .parse()
            .unwrap();
        db.snapshot()
            .pool
            .blobs
            .exit_at_cleanup
            .store(stage, std::sync::atomic::Ordering::Relaxed);
        db.login("admin", PW)?
            .run(json!({"op":"reclaim","apply":true,"blobs":true,"blob_target_ms":25}))?;
        panic!("missing cleanup interruption");
    }
    for stage in [1, 2] {
        let (dir, db, mut s) = store(Default::default())?;
        let cmd = |id| {
            json!({"op":"insert","table":"test.items","row":{
            "id":id,"label":format!("blob{id}"),"body":format!("{id}{}","q".repeat(33000))}})
        };
        for id in 1..=2 {
            s.run(cmd(id))?;
            s.checkpoint()?;
        }
        s.sql("begin", V::Null)?;
        for id in 3..=18 {
            s.run(cmd(id))?;
        }
        s.sql("rollback", V::Null)?;
        drop((db, s));
        let path = dir.path().join("store");
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "engine::faults::adaptive_cleanup_crashes_on_both_sides_of_the_final_sync",
            ])
            .env(CHILD, &path)
            .env("PULSE_CLEANUP_STAGE", stage.to_string())
            .output()?;
        assert_eq!(result.status.code(), Some(76 + stage));
        let db = Database::open(&path)?;
        let mut s = db.login("admin", PW)?;
        let check = s.integrity()?;
        assert_eq!(check["live_blobs"], 2);
        assert!((8..=10).contains(&check["historical_blobs"].as_u64().unwrap()));
        s.run(json!({"op":"reclaim","apply":true,"blobs":true}))?;
        assert_eq!(s.integrity()?["historical_blobs"], 0);
    }
    Ok(())
}

#[test]
fn maintenance_permit_survives_neighbor_exit() -> Result<()> {
    const CHILD: &str = "PULSE_TEST_EXIT_WHILE_CHECKPOINTING";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = std::path::PathBuf::from(dir);
        let db = Database::create(dir.join("neighbor"), PW)?.with_maintenance_dir(&dir, 0)?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database test", V::Null)?;
        s.checkpoint_inner(|| std::process::exit(63), || Ok(()))?;
        panic!("missing checkpoint interruption");
    }
    let tmp = tempfile::tempdir()?;
    let db = Database::create(tmp.path().join("store"), PW)?.with_maintenance_dir(tmp.path(), 0)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "engine::faults::maintenance_permit_survives_neighbor_exit",
        ])
        .env(CHILD, tmp.path())
        .output()?;
    assert_eq!(status.status.code(), Some(63));
    db.login("admin", PW)?.checkpoint()?;
    let neighbor =
        Database::open(tmp.path().join("neighbor"))?.with_maintenance_dir(tmp.path(), 0)?;
    let s = neighbor.login("admin", PW)?;
    assert_eq!(s.checkpoint()?, 2);
    Ok(())
}

fn store(options: CommitOptions) -> Result<(tempfile::TempDir, Database, Session)> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?.with_commit_options(options)?;
    let mut admin = db.login("admin", PW)?;
    admin.sql("create database test", V::Null)?;
    admin.sql(
        "create table test.items (id int primary key, label text unique, body text)",
        V::Null,
    )?;
    Ok((dir, db, admin))
}
fn insert(id: i32, label: &str) -> V {
    json!({"op":"insert","table":"test.items","row":{"id":id,"label":label},"operation_id":format!("key-{id}")})
}

#[test]
fn interrupted_retirement_resumes_after_reopen() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for id in 1..=12 {
        s.run(insert(id, &format!("value{id}")))?;
        s.checkpoint()?;
    }
    let path = dir.path().join("store");
    let plan = Reclaim::capture(
        &mut db.0.log.lock().unwrap(),
        &db.snapshot().pool.blobs,
        ReclaimOptions {
            apply: true,
            ..Default::default()
        },
    )?;
    let pinned = db.snapshot().pool.pinned()?;
    let bytes = s.reclaim(false)?["eligible_bytes"].as_u64().unwrap();
    assert!(bytes > 0);
    let result = plan.run(
        &path,
        &pinned,
        || Ok(()),
        || {
            s.run(insert(13, "later"))?;
            Err(Error::Unknown)
        },
    );
    assert!(matches!(result, Err(Error::Unknown)));
    drop((s, db));
    let db = Database::open(&path)?;
    let s = db.login("admin", PW)?;
    assert_eq!(s.reclaim(true)?["removed_bytes"], bytes);
    assert_eq!(s.reclaim(true)?["removed_bytes"], 0);
    assert_eq!(s.integrity()?["rows"], 13);
    Ok(())
}
#[test]
fn commit_between_capture_and_verification_is_outside_the_cut() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for i in 1..=2 {
        s.run(insert(i, &format!("row{i}")))?;
        s.checkpoint()?;
    }
    s.run(insert(3, "committed"))?;
    let path = dir.path().join("store");
    for i in 1..=5 {
        std::fs::write(path.join(format!("{i:064x}")), b"small")?;
    }
    let first = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
    let plan = Reclaim::capture(
        &mut db.0.log.lock().unwrap(),
        &db.snapshot().pool.blobs,
        ReclaimOptions {
            blobs: true,
            max_blobs: 1,
            after_blob: first["blobs"]["next_after"].as_str().map(String::from),
            ..Default::default()
        },
    )?;
    s.run(insert(4, "after-cut"))?;
    let r = plan.run(&path, &db.snapshot().pool.pinned()?, || Ok(()), || Ok(()))?;
    assert_eq!(r["io"]["wal_hits"], 1);
    assert_eq!(r["io"]["wal_frames"], 1);
    let next = s.run(json!({"op":"reclaim","blobs":true,"after_blob":r["blobs"]["next_after"]}))?;
    assert_eq!(next["io"]["wal_frames"], 2);
    Ok(())
}

#[test]
fn blob_writer_reuses_a_candidate_between_mark_and_unlink() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for id in 1..=3 {
        s.run(insert(id, &format!("value{id}")))?;
        s.checkpoint()?;
    }
    let body = "x".repeat(102400);
    let mut cmd = insert(4, "new");
    cmd["row"]["body"] = json!(body);
    cmd.as_object_mut().unwrap().remove("operation_id");
    s.sql("begin", V::Null)?;
    s.run(cmd.clone())?;
    s.sql("rollback", V::Null)?;
    let path = dir.path().join("store");
    let plan = Reclaim::capture(
        &mut db.0.log.lock().unwrap(),
        &db.snapshot().pool.blobs,
        ReclaimOptions {
            apply: true,
            blobs: true,
            ..Default::default()
        },
    )?;
    let pinned = db.snapshot().pool.pinned()?;
    let report = plan.run(
        &path,
        &pinned,
        || Ok(()),
        || {
            s.run(cmd)?;
            Ok(())
        },
    )?;
    assert_eq!(report["blobs"]["deferred"], "concurrent blob write");
    assert_eq!(report["blobs"]["removed_bytes"], 0);
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.run(json!({"op":"get","table":"test.items","id":4}))?["body"],
        body
    );
    Ok(())
}
#[test]
fn blob_barrier_failure_precedes_both_commit_paths() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    let (dir, db, mut s) = store(Default::default())?;
    let start = db.stats()?;
    let cmd = json!({"op":"insert","table":"test.items",
        "row":{"id":1,"label":"pending","body":"r".repeat(65536)}});
    for explicit in [false, true] {
        db.snapshot().pool.blobs.fail_sync.store(true, Relaxed);
        if explicit {
            s.sql("begin", V::Null)?;
            s.run(cmd.clone())?;
            assert!(s.sql("commit", V::Null).is_err());
        } else {
            assert!(s.run(cmd.clone()).is_err());
        }
        assert_eq!(db.stats()?, start);
        assert_eq!(db.write_stats()?["blob_directory"]["barriers"], 0);
    }
    // Both failures left the same file behind. Reuse must still sync.
    s.run(cmd)?;
    assert_eq!(db.write_stats()?["blob_directory"]["barriers"], 1);
    drop((db, s));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.login("admin", PW)?.integrity()?["live_blobs"], 1);
    Ok(())
}

#[test]
fn interrupted_between_blob_barrier_and_wal_leaves_only_orphans() -> Result<()> {
    const CHILD: &str = "PULSE_TEST_EXIT_BEFORE_BLOB_WAL";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = Database::open(&path)?;
        let mut s = db.login("admin", PW)?;
        s.sql("begin", V::Null)?;
        for id in 3..=6 {
            s.run(json!({"op":"insert","table":"test.items","row":{
                "id":id,"label":format!("large{id}"),"body":format!("{id}{}","v".repeat(40960))}}))?;
        }
        db.snapshot()
            .pool
            .blobs
            .exit_after_sync
            .store(true, std::sync::atomic::Ordering::Relaxed);
        s.sql("commit", V::Null)?;
        panic!("missing interruption");
    }
    let (dir, db, mut s) = store(Default::default())?;
    for id in 1..=2 {
        s.run(insert(id, &format!("row{id}")))?;
        s.checkpoint()?;
    }
    let before = db.stats()?;
    let path = dir.path().join("store");
    drop((db, s));
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "engine::faults::interrupted_between_blob_barrier_and_wal_leaves_only_orphans",
        ])
        .env(CHILD, &path)
        .output()?;
    assert_eq!(status.status.code(), Some(76));
    let db = Database::open(&path)?;
    assert_eq!(db.stats()?, before);
    let mut admin = db.login("admin", PW)?;
    assert_eq!(admin.integrity()?["historical_blobs"], 4);
    let report = admin.run(json!({"op":"reclaim","apply":true,"blobs":true}))?;
    assert_eq!(report["io"]["directory_barriers"], 1);
    assert_eq!(report["blobs"]["eligible_files"], 4);
    assert_eq!(admin.integrity()?["rows"], 2);
    Ok(())
}

#[test]
fn mixed_cleanup_preserves_a_reuse_after_capture() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for id in 1..=2 {
        s.run(insert(id, &format!("row{id}")))?;
        s.checkpoint()?;
    }
    let cmd = |id| {
        json!({"op":"insert","table":"test.items","row":{
        "id":id,"label":format!("large{id}"),"body":format!("{id}{}","v".repeat(40960))}})
    };
    s.sql("begin", V::Null)?;
    for id in 3..=6 {
        s.run(cmd(id))?;
    }
    s.sql("rollback", V::Null)?;
    let path = dir.path().join("store");
    let plan = Reclaim::capture(
        &mut db.0.log.lock().unwrap(),
        &db.snapshot().pool.blobs,
        ReclaimOptions {
            apply: true,
            blobs: true,
            ..Default::default()
        },
    )?;
    let report = plan.run(
        &path,
        &db.snapshot().pool.pinned()?,
        || Ok(()),
        || {
            s.run(cmd(4))?;
            s.run(cmd(8))?;
            Ok(())
        },
    )?;
    assert_eq!(report["blobs"]["protected_writes"], 1);
    assert_eq!(report["blobs"]["eligible_files"], 3);
    assert_eq!(report["io"]["directory_barriers"], 1);
    drop((db, s));
    let db = Database::open(&path)?;
    assert_eq!(db.login("admin", PW)?.integrity()?["live_blobs"], 2);
    Ok(())
}

#[test]
fn writer_journal_wrap_during_mark_stops_unlinks() -> Result<()> {
    let (dir, db, s) = store(Default::default())?;
    drop((db, s));
    let path = dir.path().join("store");
    let db = Database::open_with_pages(
        &path,
        PageOptions {
            cache_bytes: 2048,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    for i in 1..=2 {
        s.run(insert(i, &format!("row{i}")))?;
        s.checkpoint()?;
    }
    let cmd = |i| {
        json!({"op":"insert","table":"test.items",
        "row":{"id":i,"label":format!("large{i}"),"body":"x".repeat(40960)}})
    };
    s.sql("begin", V::Null)?;
    s.run(cmd(3))?;
    s.sql("rollback", V::Null)?;
    let plan = Reclaim::capture(
        &mut db.0.log.lock().unwrap(),
        &db.snapshot().pool.blobs,
        ReclaimOptions {
            apply: true,
            blobs: true,
            ..Default::default()
        },
    )?;
    let report = plan.run(
        &path,
        &db.snapshot().pool.pinned()?,
        || Ok(()),
        || {
            s.sql("begin", V::Null)?;
            for i in 3..=11 {
                s.run(cmd(i))?;
            }
            s.sql("rollback", V::Null)?;
            Ok(())
        },
    )?;
    assert_eq!(report["blobs"]["deferred"], "concurrent blob write");
    assert_eq!(report["removed_bytes"], 0);
    assert_eq!(report["io"]["directory_barriers"], 0);
    assert_eq!(s.integrity()?["historical_blobs"], 1);
    assert_eq!(
        s.run(json!({"op":"reclaim","apply":true,"blobs":true}))?["eligible_files"],
        1
    );
    Ok(())
}

#[test]
fn subprocess_blob_cleanup_resumes_without_losing_outbox() -> Result<()> {
    const CHILD: &str = "PULSE_TEST_PARTIAL_BLOB_CLEANUP";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = std::path::PathBuf::from(path);
        let db = Database::create(&path, PW)?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database test", V::Null)?;
        s.sql(
            "create table test.items (id int primary key,label text,body text)",
            V::Null,
        )?;
        s.run(json!({"op":"hook","name":"orders","table":"test.items","destination":"fixture"}))?;
        for id in 1..=3 {
            let mut cmd = insert(id, &format!("row{id}"));
            cmd["row"]["body"] = json!(format!("{id}{}", "v".repeat(65536)));
            s.run(cmd)?;
        }
        s.checkpoint()?;
        s.sql("delete from test.items where id=2", V::Null)?;
        s.sql("delete from test.items where id=3", V::Null)?;
        s.checkpoint()?;
        s.sql("update test.items set label='latest' where id=1", V::Null)?;
        s.checkpoint()?;
        let plan = Reclaim::capture(
            &mut db.0.log.lock().unwrap(),
            &db.snapshot().pool.blobs,
            ReclaimOptions {
                apply: true,
                blobs: true,
                ..Default::default()
            },
        )?;
        let pinned = db.snapshot().pool.pinned()?;
        plan.run(
            &path,
            &pinned,
            || {
                let remaining = std::fs::read_dir(&path)?
                    .filter(|e| e.as_ref().is_ok_and(|f| f.file_name().len() == 64))
                    .count();
                if remaining == 2 {
                    std::process::exit(89)
                }
                Ok(())
            },
            || Ok(()),
        )?;
        panic!("missing cleanup interruption");
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "engine::faults::subprocess_blob_cleanup_resumes_without_losing_outbox",
        ])
        .env(CHILD, &path)
        .output()?;
    assert_eq!(
        status.status.code(),
        Some(89),
        "{}",
        String::from_utf8_lossy(&status.stdout)
    );
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.stats()?["pending"], 3);
    assert_eq!(db.stats()?["events"], 6);
    assert_eq!(
        s.run(json!({"op":"reclaim","apply":true,"blobs":true}))?["blobs"]["eligible_files"],
        1
    );
    assert_eq!(s.integrity()?["live_blobs"], 1);
    drop((db, s));
    let db = Database::open(path)?;
    assert_eq!(db.stats()?["pending"], 3);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 1);
    Ok(())
}
#[test]
fn unknown_outcome_requires_reopen_and_safe_retry() -> Result<()> {
    for fault in [Fault::PartialFrame, Fault::SyncError, Fault::AfterSync] {
        let partial = matches!(fault, Fault::PartialFrame);
        let (dir, db, mut s) = store(Default::default())?;
        let path = dir.path().join("store");
        db.0.log.lock().unwrap().fault = Some(fault);
        let cmd = insert(1, "one");
        assert!(matches!(s.run(cmd.clone()), Err(Error::Unknown)));
        assert_eq!(db.stats()?["rows"], 0);
        assert!(matches!(s.run(insert(2, "two")), Err(Error::Unknown)));
        assert_eq!(db.write_stats()?["halted"], true);
        drop(s);
        drop(db);
        if partial {
            assert!(Database::inspect(&path).is_err());
        }
        let db = Database::open(&path)?;
        assert_eq!(db.stats()?["rows"], u64::from(!partial));
        let mut s = db.login("admin", PW)?;
        s.run(cmd.clone())?;
        s.run(cmd)?;
        assert_eq!(s.integrity()?["rows"], 1);
        assert_eq!(db.stats()?["events"], 1);
    }
    Ok(())
}

#[test]
fn checkpoint_retires_only_indexes_in_its_snapshot() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql("begin", V::Null)?;
    for id in 0..16 {
        s.run(json!({"op":"insert","table":"test.items",
            "row":{"id":id,"label":format!("n{id}"),"body":"s".repeat(8192)}}))?;
    }
    s.sql("commit", V::Null)?;
    s.sql("create index ix on test.items(body)", V::Null)?;
    let mut writer = db.login("admin", PW)?;
    s.checkpoint_inner(
        || {
            writer.sql("create index iy on test.items(body,label)", V::Null)?;
            Ok(())
        },
        || Ok(()),
    )?;
    let path = dir.path().join("store");
    drop(writer);
    drop(s);
    drop(db);
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.page_stats()?["index_build"]["reused"], 1);
    assert_eq!(db.page_stats()?["index_build"]["rebuilt"], 0);
    assert_eq!(s.integrity()?["rows"], 16);
    assert_eq!(
        s.sql(
            "select id from test.items where body=@b and label='n7'",
            json!({"b":"s".repeat(8192)})
        )?,
        json!([{"id":7}])
    );
    db.0.log.lock().unwrap().fault = Some(Fault::AfterSync);
    assert!(matches!(
        s.sql("create index iz on test.items(body,id)", V::Null),
        Err(Error::Unknown)
    ));
    drop(s);
    drop(db);
    let db = Database::open(&path)?;
    assert_eq!(db.page_stats()?["index_build"]["reused"], 1);
    assert_eq!(db.page_stats()?["index_build"]["rebuilt"], 1);
    assert_eq!(db.page_stats()?["index_memberships"], 64);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 16);
    Ok(())
}
#[test]
fn checkpoint_carries_commits_from_both_logs() -> Result<()> {
    let (dir, db, admin) = store(Default::default())?;
    let mut writer = db.login("admin", PW)?;
    let mut late = db.login("admin", PW)?;
    for pass in 0..2 {
        let before = db.stats()?["seq"].as_u64().unwrap();
        let seq = admin.checkpoint_inner(
            || {
                assert!(writer.checkpoint().is_err());
                assert!(writer.reclaim(true).is_err());
                assert_eq!(db.write_stats()?["snapshots"]["checkpoints"], 1);
                for id in 0..8 {
                    let id = id + pass * 10;
                    let mut cmd = insert(id, &format!("item{id}"));
                    cmd["row"]["body"] = json!("q".repeat(24000));
                    writer.run(cmd)?;
                }
                Ok(())
            },
            || {
                late.run(insert(pass * 10 + 9, &format!("late{pass}")))?;
                Ok(())
            },
        )?;
        assert_eq!(seq, before);
        let stats = db.write_stats()?;
        assert_eq!(stats["checkpoint"]["published_seq"], seq + 9);
        assert!(stats["checkpoint"]["final_copy_bytes"].as_u64().unwrap() > 0);
        assert!(stats["checkpoint"]["copied_bytes"].as_u64().unwrap() > 128 << 10);
        assert_eq!(stats["snapshots"]["checkpoints"], 0);
        writer.run(insert(pass * 10 + 8, &format!("tail{pass}")))?;
    }
    drop(late);
    drop(writer);
    drop(admin);
    drop(db);
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 20);
    assert_eq!(db.stats()?["events"], 20);
    Ok(())
}
#[test]
fn subprocess_manifest_switch_replays_pending_deliveries() -> Result<()> {
    // The parent owns the temporary directory. The test binary exits without
    // unwinding, dropping file guards or performing an orderly shutdown.
    const CHILD: &str = "PULSE_TEST_FRESH_CHECKPOINT_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = Database::create(&path, PW)?;
        let mut s = db.login("admin", PW)?;
        s.sql("create database test", V::Null)?;
        s.sql(
            "create table test.items (id int primary key, label text unique)",
            V::Null,
        )?;
        s.run(json!({"op":"hook","name":"orders","table":"test.items","destination":"fixture"}))?;
        s.run(insert(1, "initial"))?;
        s.checkpoint()?;
        s.run(insert(2, "snapshot"))?;
        let mut writer = db.login("admin", PW)?;
        db.0.log.lock().unwrap().fault = Some(
            if std::env::var_os("PULSE_TEST_AFTER_SWITCH").as_deref()
                == Some(std::ffi::OsStr::new("rename"))
            {
                Fault::ExitAfterRename
            } else if std::env::var_os("PULSE_TEST_AFTER_SWITCH").is_some() {
                Fault::ExitAfterManifest
            } else {
                Fault::ExitBeforeManifest
            },
        );
        db.rotate_with_authority(
            || s.authorized_admin(),
            || Ok(()),
            || Ok(()),
            false,
            || {
                assert_eq!(db.write_stats()?["publishing"], true);
                let acknowledged = writer.run(insert(3, "concurrent"))?;
                std::fs::write(
                    std::path::Path::new(&path).with_extension("ack"),
                    serde_json::to_vec(&(db.snapshot().seq, acknowledged))?,
                )?;
                Ok(())
            },
        )?;
        panic!("checkpoint failpoint was not reached");
    }
    for (phase, code) in [("before", 86), ("rename", 88), ("after", 87)] {
        let after = phase != "before";
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fresh");
        let mut child = std::process::Command::new(std::env::current_exe()?);
        child
            .args([
                "--exact",
                "engine::faults::subprocess_manifest_switch_replays_pending_deliveries",
            ])
            .env(CHILD, &path)
            .env_remove("PULSE_TEST_AFTER_SWITCH");
        if after {
            child.env("PULSE_TEST_AFTER_SWITCH", phase);
        }
        let result = child.output()?;
        assert_eq!(
            result.status.code(),
            Some(code),
            "child failed: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        let manifests = std::fs::read_dir(&path)?
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|f| f.path().extension().is_some_and(|s| s == "active"))
            })
            .count();
        assert_eq!(manifests, if after { 2 } else { 1 });
        let db = Database::open(&path)?;
        let mut admin = db.login("admin", PW)?;
        let (seq, ack): (u64, V) =
            serde_json::from_slice(&std::fs::read(path.with_extension("ack"))?)?;
        assert_eq!(db.snapshot().seq, seq);
        assert_eq!(
            db.snapshot().receipts.get("admin:key-3").unwrap()["response"],
            ack
        );
        assert_eq!(
            admin.sql("select label from test.items where id=3", V::Null)?,
            json!([{"label":"concurrent"}])
        );
        assert_eq!(admin.integrity()?["rows"], 3);
        assert_eq!(db.stats()?["pending"], 3);
        assert_eq!(db.stats()?["events"], 3);
        for ext in ["seg", "wal", "pending"] {
            let count = std::fs::read_dir(&path)?
                .flatten()
                .filter(|e| {
                    e.path().extension().is_some_and(|x| x == ext)
                        && e.file_name().to_string_lossy().starts_with("gen-")
                })
                .count();
            assert_eq!(count, if ext == "pending" { 0 } else { manifests });
        }
        assert_eq!(admin.run(insert(3, "concurrent"))?, ack);
        assert_eq!(db.snapshot().seq, seq);
        assert_eq!(admin.integrity()?["rows"], 3);
        assert_eq!(db.stats()?["pending"], 3);
        assert_eq!(db.stats()?["events"], 3);
        admin.run(insert(4, "after"))?;
        drop(admin);
        drop(db);
        let reopened = Database::inspect(&path)?;
        assert_eq!(reopened.stats()?["pending"], 4);
        assert_eq!(reopened.stats()?["events"], 4);
    }
    Ok(())
}
#[test]
fn disk_full_in_continuation_leaves_original_log_appendable() -> Result<()> {
    let (dir, db, admin) = store(Default::default())?;
    let mut writer = db.login("admin", PW)?;
    let path = dir.path().join("store");
    db.0.log.lock().unwrap().fault = Some(Fault::ContinuationFull);
    let result = admin.checkpoint_inner(
        || {
            writer.run(insert(1, "before"))?;
            Ok(())
        },
        || Ok(()),
    );
    assert!(matches!(result,Err(Error::Io(e)) if e.kind()==std::io::ErrorKind::StorageFull));
    assert!(!std::fs::read_dir(&path)?.any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("gen-")
    }));
    assert_eq!(db.write_stats()?["halted"], false);
    db.0.log.lock().unwrap().fault = None;
    writer.run(insert(2, "after"))?;
    drop(writer);
    drop(admin);
    drop(db);
    let db = Database::open(&path)?;
    assert_eq!(db.stats()?["rows"], 2);
    let admin = db.login("admin", PW)?;
    admin.checkpoint()?;
    drop(admin);
    drop(db);
    assert_eq!(Database::inspect(&path)?.stats()?["events"], 2);
    Ok(())
}
#[test]
fn mirrored_ddl_and_write_survive_switch() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.run(insert(1, "initial"))?;
    let mut other = db.login("admin", PW)?;
    db.rotate_with_authority(
        || s.authorized_admin(),
        || Ok(()),
        || Ok(()),
        false,
        || {
            assert_eq!(db.write_stats()?["publishing"], true);
            assert!(matches!(other.checkpoint(), Err(Error::MaintenanceBusy)));
            other.run(insert(2, "mirrored"))?;
            other.sql("create table test.second(id int primary key)", V::Null)?;
            Ok(())
        },
    )?;
    let stats = db.write_stats()?;
    assert_eq!(stats["publishing"], false);
    assert_eq!(stats["checkpoint"]["mirrored_commits"], 2);
    assert_eq!(stats["writes"]["mirrored_flushes"], 2);
    other.sql("insert into test.second(id) values(1)", V::Null)?;
    drop((other, s, db));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 3);
    Ok(())
}

#[test]
fn mirror_failure_does_not_clear_poison_on_activation() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.run(insert(1, "initial"))?;
    let mut other = db.login("admin", PW)?;
    db.0.log.lock().unwrap().fault = Some(Fault::MirrorSync);
    let result = db.rotate_with_authority(
        || s.authorized_admin(),
        || Ok(()),
        || Ok(()),
        false,
        || {
            assert!(matches!(
                other.run(insert(2, "unknown")),
                Err(Error::Unknown)
            ));
            Ok(())
        },
    );
    assert!(matches!(result, Err(Error::Unknown)));
    assert_eq!(db.write_stats()?["halted"], true);
    assert!(matches!(s.run(insert(3, "blocked")), Err(Error::Unknown)));
    drop((s, other, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    s.integrity()?;
    s.run(insert(3, "accepted"))?;
    Ok(())
}

#[test]
fn checkpoint_switch_interruption_preserves_rows() -> Result<()> {
    for fault in [
        Fault::BeforeManifest,
        Fault::ManifestDirectory,
        Fault::AfterManifest,
    ] {
        let (dir, db, mut s) = store(Default::default())?;
        s.run(insert(1, "one"))?;
        s.checkpoint()?;
        s.run(insert(2, "two"))?;
        db.0.log.lock().unwrap().fault = Some(fault);
        let mut writer = db.login("admin", PW)?;
        assert!(matches!(
            s.checkpoint_inner(
                || Ok(()),
                || {
                    writer.run(insert(4, "four"))?;
                    Ok(())
                }
            ),
            Err(Error::Unknown)
        ));
        drop(writer);
        assert_eq!(db.write_stats()?["halted"], true);
        assert!(matches!(s.run(insert(3, "three")), Err(Error::Unknown)));
        drop(s);
        drop(db);
        let db = Database::open(dir.path().join("store"))?;
        let mut s = db.login("admin", PW)?;
        assert_eq!(s.integrity()?["rows"], 3);
        s.run(insert(3, "three"))?;
        assert_eq!(db.stats()?["rows"], 4);
    }
    Ok(())
}

// Hold the log while staging two ordered jobs. No timing assumptions about
// the OS scheduler or the length of an fsync are needed.
fn together(db: &Database, first: V, second: V) -> [Result<V>; 2] {
    let log = db.0.log.lock().unwrap();
    let mut jobs = vec![];
    for cmd in [first, second] {
        let mut s = db.login("admin", PW).unwrap();
        jobs.push(thread::spawn(move || s.run(cmd)));
        let start = Instant::now();
        while db.0.pending.lock().unwrap().jobs.len() < jobs.len() {
            assert!(start.elapsed() < Duration::from_secs(10), "queue stalled");
            thread::yield_now();
        }
    }
    drop(log);
    let [a, b] = jobs.try_into().unwrap();
    [a.join().unwrap(), b.join().unwrap()]
}

#[test]
fn pipeline_withholds_every_split_after_uncertain_sync() -> Result<()> {
    let (dir, db, mut s) = store(CommitOptions {
        max_group: 2,
        ..Default::default()
    })?;
    let commands: Vec<_> = (1..=5)
        .map(|id| insert(id, &format!("batch{id}")))
        .collect();
    let q = json!({"op":"write_pipeline","commands":commands});
    db.0.log.lock().unwrap().fault = Some(Fault::AfterSync);
    let r = s.run(q.clone())?;
    assert_eq!(r, json!(vec![json!({"error":"UNKNOWN"}); 5]));
    assert_eq!(db.write_stats()?["queue_depth"], 0);
    drop((db, s));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.stats()?["rows"], 2);
    let retry = db.login("admin", PW)?.run(q)?;
    assert!(
        retry
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v.get("ok").is_some())
    );
    assert_eq!(db.stats()?["rows"], 5);
    assert_eq!(db.stats()?["events"], 5);
    Ok(())
}

#[test]
fn blob_commit_group_has_one_directory_barrier_or_no_wal() -> Result<()> {
    let (dir, db, admin) = store(Default::default())?;
    let pair = || {
        let body = |i| {
            let mut cmd = insert(i, &format!("row{i}"));
            cmd["row"]["body"] = json!(format!("{i}{}", "v".repeat(40960)));
            cmd
        };
        together(&db, body(1), body(2))
    };
    let before = db.stats()?;
    db.snapshot()
        .pool
        .blobs
        .fail_sync
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(pair().into_iter().all(|result| result.is_err()));
    assert_eq!(db.stats()?, before);
    let [a, b] = pair();
    a?;
    b?;
    let stats = db.write_stats()?;
    assert_eq!(stats["writes"]["groups"], 1);
    assert_eq!(stats["writes"]["frames"], 2);
    assert_eq!(stats["blob_directory"]["barriers"], 1);
    drop((db, admin));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.login("admin", PW)?.integrity()?["live_blobs"], 2);
    Ok(())
}

#[test]
fn group_validation_dedup_and_byte_target() -> Result<()> {
    let (_dir, db, s) = store(CommitOptions {
        max_bytes: 1024,
        max_group: 8,
        wait_us: 10,
    })?;
    let [first, duplicate] = together(&db, insert(1, "one"), insert(1, "one"));
    assert_eq!(first?, duplicate?);
    let [next, denied] = together(&db, insert(2, "two"), insert(3, "two"));
    next?;
    assert!(denied.is_err());
    let [a, b] = together(&db, insert(4, "four"), insert(5, "five"));
    a?;
    b?;
    let stats = db.write_stats()?;
    assert_eq!(stats["writes"]["groups"], 3);
    assert_eq!(stats["writes"]["frames"], 4);
    assert_eq!(stats["writes"]["peak_group"], 2);
    assert_eq!(stats["peak_queue"], 2);
    assert_eq!(stats["queue_depth"], 0);
    let large = |id| {
        let mut cmd = insert(id, &format!("row{id}"));
        cmd["row"]["body"] = json!("a".repeat(420));
        cmd
    };
    let [a, b] = together(&db, large(6), large(7));
    a?;
    b?;
    assert_eq!(db.write_stats()?["writes"]["groups"], 5);
    assert_eq!(s.integrity()?["rows"], 6);
    Ok(())
}
#[test]
fn adaptive_wait_is_bounded_even_when_clients_return_late() {
    let start = Instant::now();
    let at = |us| start + Duration::from_micros(us);
    let mut queue = Queue::default();
    assert_eq!(queue.adaptive_wait(start, start, 8), (1, Duration::ZERO));
    assert_eq!(Queue::adaptive_budget_us(4, 1_500_000), 500);
    assert_eq!(Queue::adaptive_budget_us(2, 9_000_000), 1000);
    let cap = if cfg!(target_os = "linux") {
        2000
    } else {
        1000
    };
    assert_eq!(Queue::adaptive_budget_us(4, 9_000_000), cap);
    queue.recent = Some((start, 4, cap));
    assert_eq!(
        queue.adaptive_wait(at(4000), at(4000), 8),
        (4, Duration::ZERO)
    );
    queue.recent = Some((at(500), 4, 800));
    for (first, now, linux, other) in [
        (0, 500, 800, 800),
        (0, 1300, 0, 0),
        (900, 1000, 700, 300),
        (1600, 1700, 700, 0),
        (2400, 2500, 400, 0),
        (5000, 5000, 0, 0),
    ] {
        let remaining = if cfg!(target_os = "linux") {
            linux
        } else {
            other
        };
        assert_eq!(
            queue.adaptive_wait(at(first), at(now), 3),
            (3, Duration::from_micros(remaining))
        );
    }
}

#[test]
fn adaptive_leader_prepares_before_waiting_but_does_not_publish() -> Result<()> {
    let (_dir, db, admin) = store(Default::default())?;
    drop(admin);
    let db = db.with_adaptive_groups(true)?;
    let a = db.login("admin", PW)?;
    let mut b = db.login("admin", PW)?;
    let seq = db.snapshot().seq;
    db.0.log.lock().unwrap().fault = Some(Fault::SyncError);
    let mut q = db.reserve(1)?;
    // Stretch the test deadline so the second caller can observe the gap.
    q.recent = Some((Instant::now(), 2, 5_000_000));
    let rx = q.push(&a, insert(1, "same"), None);
    assert!(db.admit(q));
    let leader = db.clone();
    let first = thread::spawn(move || leader.finish_write(rx, true));
    let start = Instant::now();
    while !db.0.pending.lock().unwrap().jobs.is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "leader waited before dequeue"
        );
        thread::yield_now();
    }
    assert_eq!(db.snapshot().seq, seq);
    // The conflict depends on an uncommitted frame. Neither caller can
    // receive a definitive answer after the failed sync.
    assert!(matches!(b.run(insert(2, "same")), Err(Error::Unknown)));
    assert!(matches!(first.join().unwrap(), Err(Error::Unknown)));
    assert_eq!(db.snapshot().seq, seq);
    Ok(())
}

#[test]
fn adaptive_groups_keep_sync_barrier() -> Result<()> {
    let (_dir, db, admin) = store(Default::default())?;
    assert_eq!(db.write_stats()?["adaptive_groups"], false);
    drop(admin);
    let db = db.with_adaptive_groups(true)?;
    let [a, b] = together(&db, insert(1, "a"), insert(2, "b"));
    a?;
    b?;
    assert_eq!(db.stats()?["rows"], 2);
    assert_eq!(db.write_stats()?["writes"]["peak_group"], 2);
    db.0.log.lock().unwrap().fault = Some(Fault::SyncError);
    for result in together(&db, insert(3, "c"), insert(4, "d")) {
        assert!(matches!(result, Err(Error::Unknown)));
    }
    assert_eq!(db.stats()?["rows"], 2);
    Ok(())
}

#[test]
fn group_conflict_waits_for_durability() -> Result<()> {
    let (_dir, db, _s) = store(Default::default())?;
    db.0.log.lock().unwrap().fault = Some(Fault::SyncError);
    let results = together(&db, insert(1, "one"), insert(2, "one"));
    assert!(
        results
            .into_iter()
            .all(|v| matches!(v, Err(Error::Unknown)))
    );
    assert_eq!(db.stats()?["rows"], 0);
    Ok(())
}

#[test]
fn checkpoint_switch_tracks_updates_deletes_and_new_tables() -> Result<()> {
    let (dir, db, mut admin) = store(Default::default())?;
    admin.run(insert(1, "a"))?;
    admin.run(insert(2, "b"))?;
    admin.checkpoint()?;
    admin.sql("create table test.empty (id int primary key)", V::Null)?;
    let mut writer = db.login("admin", PW)?;
    let mut late = db.login("admin", PW)?;
    admin.checkpoint_inner(
        || {
            writer.sql("update test.items set label='temp' where id=1", V::Null)?;
            writer.sql("create index fresh on test.items(body)", V::Null)?;
            writer.sql("update test.items set body='first' where id=1", V::Null)?;
            writer.sql("delete from test.items where id=2", V::Null)?;
            writer.sql("create table test.extra (id int primary key)", V::Null)?;
            writer.sql("insert into test.extra (id) values (1)", V::Null)?;
            Ok(())
        },
        || {
            late.sql("update test.items set label='b' where id=1", V::Null)?;
            late.sql("update test.items set body='late' where id=1", V::Null)?;
            late.sql("insert into test.extra (id) values (2)", V::Null)?;
            Ok(())
        },
    )?;
    assert_eq!(db.write_stats()?["checkpoint"]["pages"]["reused_pages"], 2);
    let check = |s: &mut Session| -> Result<()> {
        for filter in ["label='b'", "body='late'"] {
            assert_eq!(
                s.sql(
                    &format!("select id from test.items where {filter}"),
                    V::Null
                )?,
                json!([{"id":1}])
            );
        }
        assert_eq!(
            s.sql("select id from test.items where label='temp'", V::Null)?,
            json!([])
        );
        assert_eq!(
            s.sql("select id,body from test.items", V::Null)?,
            json!([{"id":1,"body":"late"}])
        );
        assert_eq!(
            s.sql("select id from test.extra", V::Null)?,
            json!([{"id":1},{"id":2}])
        );
        assert_eq!(s.integrity()?["rows"], 3);
        Ok(())
    };
    check(&mut admin)?;
    drop(writer);
    drop(late);
    drop(admin);
    drop(db);
    check(&mut Database::open(dir.path().join("store"))?.login("admin", PW)?)
}

#[test]
fn history_retains_pending_and_bounds_terminal_bytes_on_replay() -> Result<()> {
    let (dir, db, mut admin) = store(Default::default())?;
    let policy = json!({"op":"retain_history","max_audit":2,"max_delivered":2,"max_dead_letters":2,
        "max_plans":2,"max_receipts":1,"max_events":4,"max_terminal_bytes":1024,
        "accept_expiry":true,"expire_dead_letters":true,"expire_slow":true});
    let put = |id: &str, status: &str, n: usize| -> Result<()> {
        let mut tx = Txn {
            conflict_read: false,
            savepoints: Vec::new(),
            needs_rollback: false,
            correlation: None,
            statement: None,
            expires: None,
            blob_writer: None,
            impact: None,
            pin: None,
            apply_ns: 0,
            base: db.snapshot(),
            s: db.snapshot(),
            actor: "admin".into(),
            db: String::new(),
            dir: dir.path().join("store"),
            changes: vec![],
            agent: false,
        };
        tx.put(Change::Delivery(
            id.into(),
            json!({"status":status,"body":"x".repeat(n)}),
        ))?;
        db.publish(tx)?;
        Ok(())
    };
    put("pending", "pending", 3000)?;
    put("old", "delivered", 600)?;
    admin.run(policy)?;
    admin.checkpoint()?;
    put("new", "delivered", 600)?;
    for id in ["first", "second", "third"] {
        put(id, "dead_letter", 50)?;
    }
    let history = admin.run(json!({"op":"history_stats"}))?;
    assert_eq!(history["removed"]["delivered"], 1);
    assert_eq!(history["removed"]["dead_letters"], 1);
    assert_eq!(history["dead_letters"], 2);
    assert_eq!(history["delivered"], 1);
    drop(admin);
    drop(db);
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(json!({"op":"history_stats"}))?, history);
    let deliveries = s.run(json!({"op":"deliveries"}))?;
    assert_eq!(deliveries["pending"]["status"], "pending");
    assert_eq!(deliveries["new"]["status"], "delivered");
    assert!(deliveries["old"].is_null());
    assert!(deliveries["first"].is_null());
    Ok(())
}

#[test]
fn poisoned_log_still_reports_halted_and_rejects_writes() -> Result<()> {
    let (_dir, db, mut s) = store(Default::default())?;
    let size = db.stats()?["wal_bytes"].as_u64().unwrap();
    let other = db.clone();
    let panic = thread::spawn(move || {
        let _log = other.0.log.lock().unwrap();
        let _view = other.0.current.write().unwrap();
        panic!("test-only panic during publication");
    });
    assert!(panic.join().is_err());
    assert_eq!(db.write_stats()?["halted"], true);
    assert!(matches!(s.run(insert(1, "one")), Err(Error::Unknown)));
    assert_eq!(db.0.log_or_halt().bytes, size);
    assert!(db.0.log.is_poisoned());
    Ok(())
}

// A publication failure can happen after the WAL is durable. Force just
// the view lock to fail so the WAL mutex cannot mask a missing halt.
#[test]
fn failed_view_publication_stops_writes_until_reopen() -> Result<()> {
    for explicit in [false, true] {
        let (dir, db, mut s) = store(Default::default())?;
        let initial = db.snapshot().seq;
        let other = db.clone();
        let panic = thread::spawn(move || {
            let _guard = other.0.current.write().unwrap();
            panic!("test-only view lock poisoning");
        });
        assert!(panic.join().is_err());
        assert!(db.0.current.is_poisoned());
        assert!(!db.0.log.is_poisoned());
        let res = if explicit {
            s.sql("begin", V::Null)?;
            s.sql(
                "insert into test.items (id,label) values (1,'one')",
                V::Null,
            )?;
            s.sql("commit", V::Null)
        } else {
            s.run(insert(1, "one"))
        };
        assert!(matches!(res, Err(Error::Unknown)));
        assert_eq!(db.write_stats()?["halted"], true);
        let before = db.stats()?;
        assert_eq!(before["seq"], initial);
        assert!(matches!(s.run(insert(2, "two")), Err(Error::Unknown)));
        assert_eq!(db.stats()?["wal_bytes"], before["wal_bytes"]);
        drop((s, db));
        let reopened = Database::open(dir.path().join("store"))?;
        assert_eq!(reopened.stats()?["seq"], initial + 1);
        assert_eq!(reopened.stats()?["rows"], 1);
    }
    Ok(())
}

#[test]
fn queued_cancellation_and_drain_preserve_the_other_commit() -> Result<()> {
    let (dir, db, mut first) = store(Default::default())?;
    let mut second = db.login("admin", PW)?;
    let mut control = db.login("admin", PW)?;
    let lock = db.0.log.lock().unwrap();
    let wait = |n| {
        let start = Instant::now();
        while db.0.pending.lock().unwrap().jobs.len() < n {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::yield_now();
        }
    };
    let id = "cancel-before-append";
    let mut q = insert(1, "shared");
    q["statement_id"] = json!(id);
    let a = thread::spawn(move || first.run(q));
    wait(1);
    let b = thread::spawn(move || second.run(insert(2, "shared")));
    wait(2);
    assert!(control.cancel_statement(id)?);
    db.stop_admission();
    assert!(matches!(
        control.run(insert(3, "late")),
        Err(Error::ShuttingDown)
    ));
    let closing = db.clone();
    let drain = thread::spawn(move || closing.shutdown());
    assert!(!drain.is_finished());
    drop(lock);
    assert!(matches!(a.join().unwrap(), Err(Error::Cancelled)));
    b.join().unwrap()?;
    drain.join().unwrap()?;
    db.shutdown()?;
    assert_eq!(db.write_stats()?["queue_depth"], 0);
    drop((db, control));
    let db = Database::open(dir.path().join("store"))?;
    assert_eq!(db.stats()?["rows"], 1);
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select id from test.items", V::Null)?,
        json!([{"id":2}])
    );
    assert_eq!(db.stats()?["events"], 1);
    Ok(())
}

#[test]
fn cancellation_after_sync_cannot_change_either_outcome() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for explicit in [false, true] {
        let handle = Statement::new();
        db.0.log.lock().unwrap().fault = Some(Fault::CancelAfterSync(handle.clone()));
        let q = if explicit {
            s.sql("begin", V::Null)?;
            s.sql("insert into test.items(id,label) values(2,'two')", V::Null)?;
            json!({"op":"commit"})
        } else {
            insert(1, "one")
        };
        s.run_cancellable(q, &handle)?;
        assert!(!handle.cancel());
    }
    drop((db, s));
    let again = Database::open(dir.path().join("store"))?;
    assert_eq!(again.stats()?["rows"], 2);
    assert_eq!(again.stats()?["events"], 2);
    Ok(())
}

#[test]
fn cancellation_cannot_hide_unknown_sync_outcome() -> Result<()> {
    let (_dir, db, mut s) = store(Default::default())?;
    let handle = Statement::new();
    db.0.log.lock().unwrap().fault = Some(Fault::AfterSync);
    assert!(matches!(
        s.run_cancellable(insert(1, "one"), &handle),
        Err(Error::Unknown)
    ));
    assert!(!handle.cancel());
    assert!(matches!(db.shutdown(), Err(Error::Unknown)));
    Ok(())
}

#[test]
fn mixed_group_holds_reads_until_sync_and_replays_every_decision() -> Result<()> {
    for fault in [false, true] {
        let (dir, db, mut a) = store(Default::default())?;
        a.sql("create collection test.private", V::Null)?;
        a.run(json!({"op":"protect_table","table":"test.private","column":"org"}))?;
        let mut sessions = Vec::new();
        for _ in 0..4 {
            sessions.push(db.login("admin", PW)?);
        }
        let start_seq = db.snapshot().seq;
        let mut log = db.0.log.lock().unwrap();
        if fault {
            log.fault = Some(Fault::AfterSync);
        }
        let mut jobs = vec![];
        for (i, mut session) in sessions.into_iter().enumerate() {
            jobs.push(thread::spawn(move || {
                if i == 1 {
                    session.run(insert(1, "mixed"))
                } else {
                    session.run(json!({"op":"select","table":"test.items"}))
                }
            }));
            let start = Instant::now();
            while db.0.pending.lock().unwrap().jobs.len() < jobs.len() {
                assert!(start.elapsed() < Duration::from_secs(10));
                thread::yield_now();
            }
        }
        assert!(jobs.iter().all(|j| !j.is_finished()));
        drop(log);
        for (i, job) in jobs.into_iter().enumerate() {
            let r = job.join().unwrap();
            if fault {
                assert!(matches!(r, Err(Error::Unknown)));
            } else if i == 1 {
                assert_eq!(r?["id"], 1);
            } else {
                assert_eq!(r?, json!([]));
            }
        }
        let stats = db.write_stats()?;
        assert_eq!(stats["halted"], fault);
        if !fault {
            let w = &stats["writes"];
            assert_eq!(w["peak_audit_group"], 3);
            assert_eq!(w["mixed_groups"], 1);
            assert_eq!(w["shared_audit_frames"], 3);
            assert_eq!(w["audit_frames"], 7);
            assert_eq!(w["audit_groups"], 5);
            assert_eq!(w["groups"], 1);
            assert_eq!(w["flushes"], 5);
        } else {
            assert!(matches!(
                a.run(json!({"op":"select","table":"test.items"})),
                Err(Error::Unknown)
            ));
        }
        drop((a, db));
        let db = Database::open(dir.path().join("store"))?;
        let snap = db.snapshot();
        assert_eq!(snap.seq, start_seq + 4);
        let seqs = snap
            .audit
            .iter()
            .filter(|v| v["action"] == "select")
            .map(|v| v["seq"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(seqs, [start_seq + 1, start_seq + 3, start_seq + 4]);
        assert_eq!(db.stats()?["rows"], 1);
    }
    Ok(())
}

#[test]
fn mandatory_decisions_survive_queue_saturation_and_byte_splits() -> Result<()> {
    let (_dir, db, _a) = store(CommitOptions {
        max_bytes: 1024,
        ..Default::default()
    })?;
    let log = db.0.log.lock().unwrap();
    let mut jobs = vec![];
    for _ in 0..132 {
        let db = db.clone();
        jobs.push(thread::spawn(move || {
            db.record_access("admin", false, None, "select", "read", Some("test.items"))
        }));
    }
    let start = Instant::now();
    while db.0.pending.lock().unwrap().jobs.len() < 128 {
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::yield_now();
    }
    drop(log);
    for job in jobs {
        job.join().unwrap()?;
    }
    let stats = db.write_stats()?;
    assert_eq!(stats["peak_queue"], 128);
    assert_eq!(stats["writes"]["audit_frames"], 132);
    assert!(stats["writes"]["audit_groups"].as_u64().unwrap() > 30);
    assert_eq!(stats["queue_depth"], 0);
    assert_eq!(
        db.snapshot()
            .audit
            .iter()
            .filter(|a| a["outcome"] == "read")
            .count(),
        132
    );
    Ok(())
}

#[test]
fn startup_recovers_durable_cursor_once_and_skips_revoked_jobs() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql(
        "insert into test.items(id,label) values(1,'a'),(2,'b'),(3,'c')",
        V::Null,
    )?;
    let start = json!({"op":"start_alter","sql":"alter table test.items add column v bigint generated always as rowversion","online":true,"batch_size":1,"max_batches":1});
    let id = s.run(start)?["job"].as_u64().unwrap();
    for _ in 0..500 {
        if s.run(json!({"op":"schema_job","job":id}))?["state"] != "running" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    s.checkpoint()?;
    // Simulate process loss after a manual resume is durable but before
    // the next batch has started. A stale owner must not be impersonated.
    let mut tx = db.begin("admin".into(), String::new(), false);
    tx.put(Change::JobMode(id, true))?;
    let mut stale = (*tx.s.jobs[&id]).clone();
    stale.generation += 1;
    tx.put(Change::Job(id + 1, stale))?;
    db.publish(tx)?;
    drop((db, s));
    let db = Database::open(dir.path().join("store"))?;
    db.recover_schema_jobs()?;
    db.recover_schema_jobs()?;
    let mut s = db.login("admin", PW)?;
    let mut job = V::Null;
    for _ in 0..500 {
        job = s.run(json!({"op":"schema_job","job":id}))?;
        if job["state"] != "running" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(job["state"], "completed");
    assert_eq!(job["catch_up_rounds"], 4);
    assert_eq!(
        s.run(json!({"op":"schema_job","job":id+1}))?["state"],
        "interrupted"
    );
    assert_eq!(
        s.sql("select id,v from test.items order by id", V::Null)?,
        json!([{"id":1,"v":1},{"id":2,"v":2},{"id":3,"v":3}])
    );
    Ok(())
}

#[test]
fn legacy_ranks_compact_with_writes_at_both_checkpoint_boundaries() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql(
        "create table test.r(id bigint primary key,site int not null,score bigint not null)",
        V::Null,
    )?;
    s.sql("create index ix on test.r(site,score)", V::Null)?;
    for batch in 0..5 {
        s.sql(
            "bulk insert into test.r(id,site,score) values @rows",
            json!({"rows":(0..1000).map(|i|{
            let id=batch*1000+i;json!([id,id%3,id-2500])
        }).collect::<Vec<_>>()}),
        )?;
    }
    {
        let mut current = db.0.current.write().unwrap();
        let state = Arc::make_mut(&mut current);
        let tab = Arc::make_mut(state.tables.get_mut("test.r").unwrap());
        for (c, i) in &mut tab.composites {
            i.make_legacy(&tab.idx[c], state.seq, &state.pool)?;
        }
    }
    let prior = db.snapshot();
    assert_eq!(prior.page_stats()?["legacy_composite_ranks"], 1);
    let mut writer = db.login("admin", PW)?;
    let mut late = db.login("admin", PW)?;
    s.checkpoint_inner(
        || {
            writer.sql("update test.r set score=-9999 where id=300", V::Null)?;
            writer.sql("delete from test.r where id=3", V::Null)?;
            Ok(())
        },
        || {
            late.sql("update test.r set score=-9998 where id=300", V::Null)?;
            late.sql(
                "insert into test.r(id,site,score) values(9000,0,-9999)",
                V::Null,
            )?;
            Ok(())
        },
    )?;
    assert_eq!(
        db.write_stats()?["checkpoint"]["pages"]["compacted_ranks"],
        1
    );
    assert_eq!(db.page_stats()?["legacy_composite_ranks"], 0);
    prior.get("test.r")?.verify_indexes()?;
    let sql = "select score,id from test.r where site=0 order by score,id limit 2 offset 1";
    assert_eq!(
        s.sql(sql, V::Null)?,
        json!([{"id":300,"score":-9998},{"id":0,"score":-2500}])
    );
    s.integrity()?;
    drop((prior, db, s, writer, late));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.page_stats()?["legacy_composite_ranks"], 0);
    assert_eq!(s.sql(sql, V::Null)?[0]["id"], 300);
    s.integrity()?;
    Ok(())
}

#[test]
fn unique_install_reconciles_writers_and_rejects_late_duplicates() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    s.sql(
        "insert into test.items(id,label,body) values(1,'one','a'),(2,'two','b')",
        V::Null,
    )?;
    let sql = "alter table test.items add constraint uq unique(body)";
    let mut tx = db.begin("admin".into(), String::new(), false);
    tx.execute(&crate::sql::parse(sql, &V::Null)?)?;
    s.sql("update test.items set body='a' where id=2", V::Null)?;
    assert!(matches!(db.publish(tx), Err(Error::DuplicateKey)));
    s.sql("update test.items set body='b' where id=2", V::Null)?;
    let mut tx = db.begin("admin".into(), String::new(), false);
    let q = json!({"op":"migrate","version":1,"name":"make_unique","statements":[sql]});
    tx.execute(&q)?;
    s.sql(
        "bulk insert into test.items(id,label,body) values @rows",
        json!({"rows":(3..603).map(|i|json!([i,i.to_string(),i.to_string()])).collect::<Vec<_>>()}),
    )?;
    tx.prepare_schema(&db)?;
    s.sql("delete from test.items where id=1", V::Null)?;
    s.sql("update test.items set body='a' where id=2", V::Null)?;
    let seq = db.publish(tx)?;
    assert_eq!(s.sql("show migrations", V::Null)?[0]["commit_seq"], seq);
    assert_eq!(s.run(q)?["applied"], false);
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert!(matches!(
        s.sql("update test.items set body='a' where id=3", V::Null),
        Err(Error::DuplicateKey)
    ));
    s.integrity()?;
    Ok(())
}

#[test]
fn reconcile_validation_after_event_eviction() -> Result<()> {
    let (_dir, db, mut s) = store(Default::default())?;
    s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
    let mut tx = db.begin("admin".into(), String::new(), false);
    tx.execute(&crate::sql::parse(
        "alter table test.items add constraint uq unique(body)",
        &V::Null,
    )?)?;
    let mut check = db.begin("admin".into(), String::new(), false);
    let q = json!({"op":"migrate","version":1,"name":"positive","statements":["alter table test.items add constraint positive check(id > 0)"]});
    check.execute(&q)?;
    for batch in 0..17 {
        s.sql("bulk insert into test.items(id,label,body) values @rows",json!({"rows":(batch*1000..batch*1000+1000).map(|i|json!([i,i.to_string(),i.to_string()])).collect::<Vec<_>>()}))?;
    }
    assert!(!tx.small_key_delta(&db.snapshot())?);
    assert!(matches!(db.publish(check), Err(Error::CheckViolation)));
    db.publish(tx)?;
    assert!(matches!(
        s.sql("update test.items set body='0' where id=16999", V::Null),
        Err(Error::DuplicateKey)
    ));
    s.sql("delete from test.items where id=0", V::Null)?;
    let mut check = db.begin("admin".into(), String::new(), false);
    check.execute(&q)?;
    s.sql("delete from test.items where id=1", V::Null)?;
    let seq = db.publish(check)?;
    assert_eq!(s.sql("show migrations", V::Null)?[0]["commit_seq"], seq);
    s.integrity()?;
    Ok(())
}

#[test]
fn foreign_install_rechecks_both_sides_after_eviction() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    for sql in [
        "create table test.p(id int primary key,a int,b int,unique(a,b))",
        "create table test.c(id int primary key,x int,y int)",
        "insert into test.p(id,a,b) values(1,1,1),(2,2,2)",
        "insert into test.c(id,x,y) values(1,1,1),(2,2,null)",
    ] {
        s.sql(sql, V::Null)?;
    }
    s.run(json!({"op":"retain_changes","max_events":1,"expire_slow":true}))?;
    let sql = "alter table test.c add constraint fk foreign key(x,y) references test.p(a,b) on update cascade";
    let stage = || -> Result<Txn> {
        let mut tx = db.begin("admin".into(), String::new(), false);
        tx.execute(&crate::sql::parse(sql, &V::Null)?)?;
        Ok(tx)
    };
    let tx = stage()?;
    s.sql("update test.p set a=9 where id=1", V::Null)?;
    s.sql("insert into test.p(id,a,b) values(3,3,3)", V::Null)?;
    assert!(matches!(db.publish(tx), Err(Error::ForeignKey)));
    s.sql("update test.p set a=1 where id=1", V::Null)?;
    let mut tx = stage()?;
    s.sql("delete from test.p where id=1", V::Null)?;
    s.sql("insert into test.p(id,a,b) values(4,1,1)", V::Null)?;
    tx.prepare_schema(&db)?;
    s.sql("update test.c set y=7 where id=2", V::Null)?;
    assert!(matches!(db.publish(tx), Err(Error::ForeignKey)));
    s.sql("update test.c set y=2 where id=2", V::Null)?;
    let mut tx = db.begin("admin".into(), String::new(), false);
    tx.execute(&json!({"op":"migrate","version":1,"name":"attach","statements":[sql]}))?;
    s.sql("delete from test.p where id=4", V::Null)?;
    s.sql("update test.c set x=3,y=3 where id=1", V::Null)?;
    tx.prepare_schema(&db)?;
    s.sql("delete from test.c where id=2", V::Null)?;
    s.sql("delete from test.p where id=2", V::Null)?;
    // Simulate the final pass with both tables changed and history expired.
    let current = db.snapshot();
    assert!(tx.small_key_delta(&current)?);
    tx.catch_up_key(current, false)?;
    let seq = db.publish(tx)?;
    assert_eq!(s.sql("show migrations", V::Null)?[0]["commit_seq"], seq);
    s.integrity()?;
    drop((s, db));
    let db = Database::open(dir.path().join("store"))?;
    let mut s = db.login("admin", PW)?;
    assert!(s.sql("delete from test.p where id=3", V::Null).is_err());
    assert!(matches!(
        s.sql("insert into test.c(id,x,y) values(4,2,2)", V::Null),
        Err(Error::ForeignKey)
    ));
    s.integrity()?;
    Ok(())
}

// The external runner kills its own disposable LazyFS server after this
// process exits, then invokes the verifier on the backing directory.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "run via scripts/lazyfs.py"]
fn lazyfs_power_loss() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("PULSE_LOSS_ROOT").unwrap());
    let path = dir.join("store");
    let phase = std::env::var("PULSE_LOSS_PHASE").unwrap();
    let ack = dir.join("ack");
    if std::env::var_os("PULSE_LOSS_VERIFY").is_some() {
        let db = Database::open(&path)?;
        let mut s = db.login("admin", PW)?;
        let (seq, response): (u64, V) = serde_json::from_slice(&std::fs::read(ack)?)?;
        assert_eq!(db.snapshot().seq, seq);
        assert_eq!(
            db.snapshot().receipts.get("admin:key-5").unwrap()["response"],
            response
        );
        assert_eq!(s.integrity()?["rows"], 5);
        assert_eq!(
            s.sql("select label from test.items where id=5", V::Null)?,
            json!([{"label":"ack"}])
        );
        for id in 1..=4 {
            assert_eq!(
                s.sql(
                    "select body,n from test.items where id=@id",
                    json!({"id":id})
                )?,
                json!([{"body":id.to_string().repeat(8192),"n":1}])
            );
        }
        assert_eq!(db.stats()?["pending"], 1);
        assert_eq!(s.run(insert(5, "ack"))?, response);
        assert_eq!(db.snapshot().seq, seq);
        s.reclaim_with_options(crate::ReclaimOptions {
            apply: true,
            blobs: true,
            ..Default::default()
        })?;
        s.run(insert(6, "after"))?;
        s.checkpoint()?;
        drop((s, db));
        assert_eq!(Database::inspect(path)?.stats()?["rows"], 6);
        return Ok(());
    }
    let db = Database::create_with_profile(
        &path,
        PW,
        crate::StorageProfile {
            layout: crate::RowLayout::Adaptive,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database test", V::Null)?;
    s.sql(
        "create table test.items (id int primary key,label text unique,n int,body text)",
        V::Null,
    )?;
    for id in 1..=4 {
        s.sql(
            "insert into test.items(id,label,n,body) values(@id,@label,0,@b)",
            json!({"id":id,"label":format!("row{id}"),"b":id.to_string().repeat(8192)}),
        )?;
    }
    s.checkpoint()?;
    for id in 1..=4 {
        s.sql("update test.items set n=1 where id=@id", json!({"id":id}))?;
    }
    s.checkpoint()?;
    assert!(
        std::fs::read_dir(&path)?.flatten().any(|e| e
            .path()
            .extension()
            .is_some_and(|x| x == "active")
            && std::fs::read(e.path()).unwrap().starts_with(b"PC17 "))
    );
    s.run(json!({"op":"hook","name":"orders","table":"test.items","destination":"fixture"}))?;
    let mut writer = db.login("admin", PW)?;
    let mut commit = || -> Result<()> {
        use std::io::Write;
        let response = writer.run(insert(5, "ack"))?;
        let mut file = std::fs::File::create_new(&ack)?;
        file.write_all(&serde_json::to_vec(&(db.snapshot().seq, response))?)?;
        file.sync_all()?;
        // The guest may lose its kernel cache. Seal the independent oracle's
        // name before the checkpoint move, never after it.
        std::fs::File::open(&dir)?.sync_all()?;
        Ok(())
    };
    if phase == "unsynced" {
        commit()?;
        db.0.log.lock().unwrap().fault = Some(Fault::SyncError);
        assert!(matches!(writer.run(insert(6, "lost")), Err(Error::Unknown)));
        std::process::exit(89)
    }
    db.0.log.lock().unwrap().fault = Some(match phase.as_str() {
        "before" => Fault::ExitBeforeManifest,
        "rename" => Fault::ExitAfterRename,
        "after" => Fault::ExitAfterManifest,
        _ => panic!("unknown phase"),
    });
    db.rotate_with_authority(|| s.authorized_admin(), || Ok(()), || Ok(()), false, commit)?;
    panic!("expected crash")
}

#[test]
fn ambiguous_publication_preserves_wal_and_private_ticket() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    let path = dir.path().join("store");
    s.run(insert(1, "initial"))?;
    let seq = s.checkpoint()?;
    s.run(insert(2, "durable"))?;
    drop((s, db));
    let active = path.join(format!("gen-{seq:020}.active"));
    let text = std::fs::read_to_string(&active)?;
    let base = path.join(text.split_whitespace().nth(1).unwrap());
    let pending = base.with_extension("pending");
    let retired = active.with_extension("retired");
    let wal = base.with_extension("wal");
    let bytes = std::fs::read(&wal)?;
    std::fs::hard_link(&active, &pending)?;
    std::fs::copy(&active, &retired)?;
    assert!(Database::open(&path).is_err());
    assert_eq!(std::fs::read(&wal)?, bytes);
    assert!(pending.is_file());
    std::fs::remove_file(retired)?;
    assert_eq!(Database::inspect(&path)?.stats()?["rows"], 2);
    assert!(pending.is_file());
    let db = Database::open(&path)?;
    assert!(!pending.exists());
    assert_eq!(std::fs::read_to_string(active)?, text);
    assert_eq!(std::fs::read(wal)?, bytes);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 2);
    Ok(())
}

#[test]
fn rejected_markers_do_not_repair_or_replace_the_wal() -> Result<()> {
    let (dir, db, mut s) = store(Default::default())?;
    let path = dir.path().join("store");
    s.run(insert(1, "first"))?;
    let cut = s.checkpoint()?;
    s.run(insert(2, "committed"))?;
    drop((s, db));
    let marker = path.join(format!("gen-{cut:020}.active"));
    let head = std::fs::read_to_string(&marker)?;
    let stem = path.join(head.split_whitespace().nth(1).unwrap());
    let wal = stem.with_extension("wal");
    let pending = stem.with_extension("pending");
    let mut bytes = std::fs::read(&wal)?;
    bytes.extend(b"TX01");
    std::fs::write(&wal, &bytes)?;
    std::fs::write(&pending, "unrelated")?;
    let reject = || -> Result<()> {
        assert!(Database::open(&path).is_err());
        assert_eq!(std::fs::read(&wal)?, bytes);
        assert_eq!(std::fs::read_to_string(&pending)?, "unrelated");
        Ok(())
    };
    let alias = path.join(format!("gen-{cut}.active"));
    std::fs::write(&alias, &head)?;
    reject()?;
    std::fs::remove_file(alias)?;
    std::fs::write(&marker, format!("{head:257}"))?;
    reject()?;
    std::fs::remove_file(&marker)?;
    std::fs::create_dir(&marker)?;
    reject()?;
    std::fs::remove_dir(&marker)?;
    #[cfg(unix)]
    {
        let target = path.join("other");
        std::fs::write(&target, &head)?;
        std::os::unix::fs::symlink(target, &marker)?;
        reject()?;
        std::fs::remove_file(&marker)?;
    }
    std::fs::write(marker, head)?;
    assert_eq!(Database::open(&path)?.stats()?["rows"], 2);
    assert_eq!(std::fs::read_to_string(pending)?, "unrelated");
    Ok(())
}

#[cfg(target_os = "linux")]
#[path = "loss_tests.rs"]
mod loss_tests;

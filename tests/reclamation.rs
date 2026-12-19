use pulsedb::{Database, Error, ReclaimOptions, Result, Session};
use serde_json::{Value as V, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const PW: &str = "isolated fixture only";
fn setup(path: &Path) -> Result<(Database, Session)> {
    let db = Database::create(path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, body text, tag int)",
        V::Null,
    )?;
    Ok((db, s))
}
fn insert(s: &mut Session, id: i32, value: &str) -> Result<()> {
    s.run(json!({"op":"insert","table":"d.t","row":{"id":id,"body":value,"tag":0}}))?;
    Ok(())
}
fn value(s: &mut Session, id: i32) -> Result<V> {
    Ok(s.run(json!({"op":"get","table":"d.t","id":id}))?["body"].take())
}
fn files(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().len() == 64)
        .collect()
}
fn sweep(s: &mut Session, apply: bool) -> Result<V> {
    s.run(json!({"op":"reclaim","apply":apply,"blobs":true}))
}
fn roots(s: &mut Session) -> Result<()> {
    insert(s, 0, "short")?;
    s.checkpoint()?;
    s.sql("update d.t set tag=1 where id=0", V::Null)?;
    s.checkpoint()?;
    Ok(())
}

#[test]
fn adaptive_sweep_respects_the_cap_cursor_and_preview() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    roots(&mut s)?;
    for bad in [
        json!({"op":"reclaim","blob_target_ms":10}),
        json!({"op":"reclaim","blobs":true,"blob_target_ms":0}),
        json!({"op":"reclaim","blobs":true,"blob_target_ms":1001}),
    ] {
        assert!(s.run(bad).is_err());
    }
    s.sql("begin", V::Null)?;
    for id in 1..=49 {
        insert(&mut s, id, &format!("{id}{}", "z".repeat(33000)))?;
    }
    s.sql("rollback", V::Null)?;
    let mut opts = ReclaimOptions {
        blobs: true,
        blob_target_ms: Some(25),
        max_blobs: 17,
        ..Default::default()
    };
    let mut limit = 8;
    let mut n = 0;
    loop {
        opts.apply = false;
        let preview = s.reclaim_with_options(opts.clone())?;
        assert_eq!(preview["blobs"]["batch_limit"], limit);
        assert_eq!(preview["removed_bytes"], 0);
        assert!(preview["blobs"]["next_batch_limit"].is_null());
        opts.apply = true;
        let page = s.reclaim_with_options(opts.clone())?;
        assert_eq!(page["blobs"]["batch_limit"], limit);
        assert_eq!(page["blobs"]["next_after"], preview["blobs"]["next_after"]);
        let removed = page["blobs"]["eligible_files"].as_u64().unwrap();
        assert!((1..=limit).contains(&removed));
        n += removed;
        let Some(cursor) = page["blobs"]["next_after"].as_str() else {
            break;
        };
        opts.after_blob = Some(cursor.into());
        limit = page["blobs"]["next_batch_limit"].as_u64().unwrap();
        assert!((1..=17).contains(&limit));
    }
    assert_eq!(n, 49);
    assert!(files(&path).is_empty());
    drop((s, db));
    let s = Database::open(&path)?.login("admin", PW)?;
    opts.max_blobs = 3;
    assert_eq!(s.reclaim_with_options(opts)?["blobs"]["batch_limit"], 3);
    assert_eq!(s.integrity()?["rows"], 1);
    Ok(())
}

#[test]
fn old_view_shared_rows_and_both_logs_protect_external_data() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    let a = "a".repeat(102400);
    let b = "b".repeat(102400);
    let c = "c".repeat(102400);
    insert(&mut s, 1, &a)?;
    insert(&mut s, 2, &a)?;
    assert_eq!(files(&path).len(), 1);
    let mut old = db.login("admin", PW)?;
    old.sql("begin", V::Null)?;
    s.checkpoint()?;
    s.sql("update d.t set body=@b where id=1", json!({"b":b}))?;
    s.checkpoint()?;
    s.sql("delete from d.t where id=2", V::Null)?;
    s.checkpoint()?;
    s.sql("update d.t set tag=3 where id=1", V::Null)?;
    s.checkpoint()?;
    let report = sweep(&mut s, true)?;
    assert_eq!(report["blobs"]["deferred"], "older snapshot");
    assert_eq!(value(&mut old, 2)?, a);
    assert_eq!(value(&mut old, 1)?, a);
    drop(old);
    s.reclaim(true)?;
    assert_eq!(files(&path).len(), 2);
    insert(&mut s, 3, &c)?;
    let preview = sweep(&mut s, false)?;
    assert_eq!(preview["blobs"]["eligible_files"], 1);
    assert_eq!(preview["blobs"]["referenced"], 2);
    assert_eq!(files(&path).len(), 3);
    let report = sweep(&mut s, true)?;
    assert_eq!(report["blobs"]["removed_bytes"], a.len() + 2);
    assert_eq!(value(&mut s, 1)?, b);
    assert_eq!(value(&mut s, 3)?, c);
    // Retain a value present only in the prior log, including a version
    // inserted and deleted entirely between two checkpoints.
    insert(&mut s, 4, &a)?;
    s.sql("delete from d.t where id=4", V::Null)?;
    s.checkpoint()?;
    assert_eq!(sweep(&mut s, true)?["blobs"]["removed_bytes"], 0);
    assert_eq!(files(&path).len(), 3);
    s.sql("update d.t set tag=4 where id=1", V::Null)?;
    s.checkpoint()?;
    assert_eq!(sweep(&mut s, true)?["blobs"]["removed_bytes"], a.len() + 2);
    let backup = tmp.path().join("copy");
    s.backup(&backup)?;
    drop((db, s));
    for dir in [path, backup] {
        let db = Database::open(dir)?;
        let mut reader = db.login("admin", PW)?;
        assert_eq!(reader.integrity()?["live_blobs"], 2);
        assert_eq!(value(&mut reader, 1)?, b);
        assert_eq!(value(&mut reader, 3)?, c);
    }
    Ok(())
}

#[test]
fn staged_writes_and_bounded_blob_pages() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    roots(&mut s)?;
    let mut other = db.login("admin", PW)?;
    let text = "q".repeat(65536);
    other.sql("begin", V::Null)?;
    insert(&mut other, 1, &text)?;
    assert_eq!(
        sweep(&mut s, true)?["blobs"]["deferred"],
        "staged blob write"
    );
    assert_eq!(value(&mut other, 1)?, text);
    other.sql("commit", V::Null)?;
    other.sql("begin", V::Null)?;
    for id in 2..=6 {
        insert(&mut other, id, &format!("{text}{id}"))?;
    }
    other.sql("rollback", V::Null)?;
    assert_eq!(files(&path).len(), 6);
    let mut opts = ReclaimOptions {
        apply: true,
        blobs: true,
        max_blobs: 2,
        ..Default::default()
    };
    let mut passes = 0;
    loop {
        let result = s.reclaim_with_options(opts.clone())?;
        assert_eq!(result["blobs"]["examined"], 2);
        if passes == 0 {
            assert_eq!(result["io"]["summary_builds"], 2);
        } else {
            assert_eq!(result["io"]["summary_hits"], 2);
            assert_eq!(result["io"]["segment_checks"], 0);
        }
        passes += 1;
        if let Some(id) = result["blobs"]["next_after"].as_str() {
            assert!(opts.after_blob.as_deref().is_none_or(|old| old < id));
            opts.after_blob = Some(id.to_owned());
        } else {
            break;
        }
    }
    assert_eq!(passes, 3);
    assert_eq!(files(&path).len(), 1);
    assert_eq!(value(&mut s, 1)?, text);
    drop((db, s, other));
    let db = Database::inspect(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(sweep(&mut s, false)?["blobs"]["referenced"], 1);
    assert!(sweep(&mut s, true).is_err());
    Ok(())
}

#[test]
fn directory_barriers_are_batched_and_staged_writers_protect_only_their_ids() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    roots(&mut s)?;
    let body = |i| format!("{i}{}", "b".repeat(40000));
    let count = || -> Result<V> { Ok(db.write_stats()?["blob_directory"]["barriers"].clone()) };
    s.sql("begin", V::Null)?;
    for i in 1..=8 {
        insert(&mut s, i, &body(i))?;
    }
    assert_eq!(count()?, 0);
    s.sql("commit", V::Null)?;
    assert_eq!(count()?, 1);
    s.sql("begin", V::Null)?;
    for i in 9..=12 {
        insert(&mut s, i, &body(i))?;
    }
    s.sql("rollback", V::Null)?;
    assert_eq!(count()?, 1);
    let mut w = db.login("admin", PW)?;
    w.sql("begin", V::Null)?;
    insert(&mut w, 9, &body(9))?;
    insert(&mut w, 10, &body(10))?;
    let preview = sweep(&mut s, false)?;
    assert_eq!(preview["io"]["directory_barriers"], 0);
    assert_eq!(preview["blobs"]["protected_writes"], 2);
    let applied = sweep(&mut s, true)?;
    assert_eq!(applied["blobs"]["eligible_files"], 2);
    assert_eq!(applied["io"]["directory_barriers"], 1);
    assert_eq!(value(&mut w, 9)?, body(9));
    w.sql("commit", V::Null)?;
    assert_eq!(count()?, 2);
    assert_eq!(sweep(&mut s, true)?["io"]["directory_barriers"], 0);
    drop((w, s, db));
    let db = Database::open(&path)?;
    assert_eq!(db.login("admin", PW)?.integrity()?["live_blobs"], 10);
    Ok(())
}

#[test]
fn journal_overflow_rescans_names_and_refuses_partial_writer_evidence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    let db = Database::open_with_pages(
        &path,
        pulsedb::PageOptions {
            cache_bytes: 2048,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    roots(&mut s)?;
    let mut w = db.login("admin", PW)?;
    w.sql("begin", V::Null)?;
    for i in 1..=4 {
        insert(&mut w, i, &format!("{i}{}", "v".repeat(33000)))?;
    }
    w.sql("rollback", V::Null)?;
    let first = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
    w.sql("begin", V::Null)?;
    for i in 5..=13 {
        insert(&mut w, i, &format!("{i}{}", "v".repeat(33000)))?;
    }
    w.sql("rollback", V::Null)?;
    let resumed=s.run(json!({"op":"reclaim","blobs":true,"max_blobs":2,"after_blob":first["blobs"]["next_after"]}))?;
    assert_eq!(resumed["io"]["directory_overflows"], 1);
    assert_eq!(resumed["io"]["directory_scans"], 1);
    w.sql("begin", V::Null)?;
    for i in 5..=13 {
        insert(&mut w, i, &format!("{i}{}", "v".repeat(33000)))?;
    }
    assert_eq!(
        sweep(&mut s, true)?["blobs"]["deferred"],
        "staged blob write"
    );
    assert_eq!(files(&path).len(), 13);
    w.sql("commit", V::Null)?;
    assert_eq!(sweep(&mut s, true)?["blobs"]["eligible_files"], 4);
    assert_eq!(s.integrity()?["live_blobs"], 9);
    Ok(())
}

#[test]
fn summaries_protect_later_names_and_recheck_the_wal() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    let body = |i| format!("{i}{}", "a".repeat(65536));
    for i in 1..=5 {
        insert(&mut s, i, &body(i))?;
    }
    roots(&mut s)?;
    let start = json!({"op":"reclaim","blobs":true,"max_blobs":1});
    let first = s.run(start.clone())?;
    assert_eq!(first["blobs"]["referenced"], 1);
    assert_eq!(first["io"]["summary_builds"], 2);
    let cursor = first["blobs"]["next_after"].clone();
    let more = json!({"op":"reclaim","blobs":true,"apply":true,"after_blob":cursor});
    // Reuse a rolled-back value after the initial scan. Choose a name above
    // the cursor so the second pass has to find it in the active WAL.
    let i = (6..1000)
        .find(|i| {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(serde_json::to_vec(&body(*i)).unwrap())).as_str()
                > cursor.as_str().unwrap()
        })
        .unwrap();
    s.sql("begin", V::Null)?;
    insert(&mut s, i, &body(i))?;
    s.sql("rollback", V::Null)?;
    insert(&mut s, i, &body(i))?;
    let report = s.run(more.clone())?;
    assert_eq!(report["io"]["summary_hits"], 2);
    assert_eq!(report["io"]["directory_scans"], 0);
    assert_eq!(report["io"]["directory_merged"], 1);
    assert_eq!(report["io"]["directory_hits"], 1);
    assert_eq!(report["io"]["wal_hits"], 2);
    assert_eq!(report["io"]["wal_frames"], 1);
    assert_eq!(report["blobs"]["referenced"], 5);
    assert_eq!(report["blobs"]["removed_bytes"], 0);
    s.run(start.clone())?;
    s.checkpoint()?;
    assert_eq!(s.run(more.clone())?["io"]["summary_hits"], 0);
    s.run(start.clone())?;
    drop((s, db));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(more.clone())?["io"]["summary_hits"], 0);
    assert_eq!(s.integrity()?["live_blobs"], 6);
    assert_eq!(value(&mut s, i)?, body(i));
    drop((s, db));
    let db = Database::open_with_pages(
        &path,
        pulsedb::PageOptions {
            cache_bytes: 128,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(start)?["io"]["summary_fallbacks"], 1);
    let fallback = s.run(more)?;
    assert_eq!(fallback["io"]["summary_hits"], 0);
    assert_eq!(fallback["blobs"]["referenced"], 5);
    Ok(())
}

#[test]
fn summaries_protect_parent_pages_and_the_previous_root_only() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    let body = |i| format!("{i}{}", "p".repeat(65536));
    for i in 1..=4 {
        insert(&mut s, i, &body(i))?;
    }
    // Leave d.t completely untouched for two more rotations. These four
    // values live only in the parent shared by both retained roots.
    s.sql(
        "create table d.extra (id int primary key, body text)",
        V::Null,
    )?;
    s.checkpoint()?;
    for i in 5..=8 {
        s.run(json!({"op":"insert","table":"d.extra","row":{"id":i,"body":body(i)}}))?;
    }
    s.checkpoint()?;
    for i in 5..=8 {
        s.sql("delete from d.extra where id=@id", json!({"id":i}))?;
    }
    s.checkpoint()?;
    let first = s.run(json!({"op":"reclaim","apply":true,"blobs":true,"max_blobs":1}))?;
    assert_eq!(first["retiring"], 1);
    assert_eq!(first["io"]["summary_builds"], 3);
    let next = s.run(json!({"op":"reclaim","apply":true,"blobs":true,
        "after_blob":first["blobs"]["next_after"]}))?;
    assert_eq!(next["io"]["summary_hits"], 3);
    assert_eq!(next["blobs"]["referenced"], 7);
    assert_eq!(files(&path).len(), 8);
    assert_eq!(s.integrity()?["live_blobs"], 4);
    drop((s, db));
    let mut s = Database::open(&path)?.login("admin", PW)?;
    for i in 1..=4 {
        assert_eq!(value(&mut s, i)?, body(i));
    }
    Ok(())
}

#[test]
fn resumed_sweep_rejects_changed_files_before_any_unlink() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    roots(&mut s)?;
    s.sql("begin", V::Null)?;
    for i in 1..=3 {
        insert(&mut s, i, &format!("{i}{}", "b".repeat(65536)))?;
    }
    s.sql("rollback", V::Null)?;
    let mut segments: Vec<_> = fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .filter(|f| f.extension().is_some_and(|ext| ext == "seg"))
        .collect();
    segments.sort();
    for ext in ["seg", "wal"] {
        let report = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
        assert_eq!(report["io"]["summary_builds"], 2);
        let f = segments[0].with_extension(ext);
        let good = fs::read(&f)?;
        let mut bad = good.clone();
        bad[0] ^= 1;
        fs::write(&f, bad)?;
        fs::File::options()
            .write(true)
            .open(&f)?
            .set_modified(std::time::UNIX_EPOCH)?;
        assert!(s.run(json!({"op":"reclaim","blobs":true,"apply":true,"after_blob":report["blobs"]["next_after"]})).is_err());
        assert_eq!(files(&path).len(), 3);
        fs::write(f, good)?;
    }
    Ok(())
}

#[test]
fn verified_wal_prefix_survives_appends_but_not_corruption() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    roots(&mut s)?;
    s.sql("begin", V::Null)?;
    for i in 1..=7 {
        insert(&mut s, i, &format!("{i}{}", "x".repeat(33000)))?;
    }
    s.sql("rollback", V::Null)?;
    let update = |s: &mut Session, i| s.sql("update d.t set tag=@i where id=0", json!({"i":i}));
    update(&mut s, 11)?;
    let first = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
    assert_eq!(first["io"]["wal_hits"], 0);
    assert_eq!(first["io"]["wal_frames"], 2);
    assert_eq!(first["io"]["directory_scans"], 1);
    update(&mut s, 2)?;
    let next = |s: &mut Session, r: &V| {
        s.run(json!({"op":"reclaim","apply":true,
        "blobs":true,"max_blobs":2,"after_blob":r["blobs"]["next_after"]}))
    };
    let second = next(&mut s, &first)?;
    assert_eq!(second["io"]["wal_hits"], 2);
    assert_eq!(second["io"]["wal_frames"], 1);
    assert_eq!(second["io"]["directory_hits"], 1);
    assert_eq!(second["io"]["directory_entries"], 0);
    assert_eq!(second["blobs"]["eligible_files"], 2);
    let third = next(&mut s, &second)?;
    assert_eq!(third["io"]["wal_verified_bytes"], 32);
    assert_eq!(third["io"]["directory_hits"], 1);
    assert_eq!(third["io"]["wal_frames"], 0);
    assert_eq!(files(&path).len(), 3);
    let wal = fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension().is_some_and(|e| e == "wal")
                && p.file_name().unwrap().to_string_lossy().starts_with("gen-")
        })
        .max()
        .unwrap();
    // Damage an earlier body, keeping length, magic and last footer intact.
    // A normal append must not launder a change to the cached prefix.
    let mut bytes = fs::read(&wal)?;
    bytes[30] ^= 1;
    fs::write(&wal, bytes)?;
    fs::File::options()
        .write(true)
        .open(wal)?
        .set_modified(std::time::UNIX_EPOCH)?;
    update(&mut s, 3)?;
    assert!(next(&mut s, &third).is_err());
    assert_eq!(files(&path).len(), 3);
    Ok(())
}

#[test]
fn directory_lookahead_refills_and_rewinds_without_skips() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    let db = Database::open_with_pages(
        &path,
        pulsedb::PageOptions {
            cache_bytes: 2048,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    roots(&mut s)?;
    // Eight slots for names, too little space for two segment summaries.
    for i in (1..=25).rev() {
        fs::write(path.join(format!("{i:064x}")), b"small")?;
    }
    let page = |s: &mut Session, n: usize, count: usize| {
        s.run(json!({"op":"reclaim",
        "blobs":true,"apply":true,"max_blobs":count,"after_blob":format!("{n:064x}")}))
    };
    for (a, count, hits) in [
        (0, 3, 0),
        (3, 4, 1),
        (7, 4, 0),
        (11, 2, 1),
        (2, 5, 0),
        (7, 9, 0),
        (16, 7, 0),
        (23, 3, 0),
    ] {
        let report = page(&mut s, a, count)?;
        assert_eq!(report["io"]["directory_hits"], hits);
        assert_eq!(report["io"]["wal_hits"], 0);
        assert!(report["io"]["directory_bytes"].as_u64().unwrap() <= 256);
        assert_eq!(report["blobs"]["examined"], count.min(25 - a));
        if a + count < 25 {
            assert_eq!(report["blobs"]["next_after"], format!("{:064x}", a + count));
        } else {
            assert!(report["blobs"]["next_after"].is_null());
        }
    }
    assert_eq!(files(&path).len(), 25);
    Ok(())
}

#[test]
fn truncated_directory_merges_rolled_back_names_in_digest_order() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    let db = Database::open_with_pages(
        &path,
        pulsedb::PageOptions {
            cache_bytes: 2048,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    roots(&mut s)?;
    for n in 0..24 {
        fs::write(
            path.join(format!("{:02x}{}", n * 10, "0".repeat(62))),
            b"short",
        )?;
    }
    let mut opts = ReclaimOptions {
        blobs: true,
        max_blobs: 2,
        ..Default::default()
    };
    let mut inserted = false;
    loop {
        let mut names: Vec<_> = files(&path)
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
            .filter(|name| opts.after_blob.as_ref().is_none_or(|a| name > a))
            .collect();
        names.sort();
        let result = s.reclaim_with_options(opts.clone())?;
        assert_eq!(result["blobs"]["examined"], names.len().min(2));
        if names.len() <= 2 {
            assert!(result["blobs"]["next_after"].is_null());
            break;
        }
        assert_eq!(result["blobs"]["next_after"], names[1]);
        opts.after_blob = Some(names[1].clone());
        if !inserted {
            s.sql("begin", V::Null)?;
            for i in 1..=8 {
                insert(&mut s, i, &format!("{i}{}", "v".repeat(40000)))?;
            }
            s.sql("rollback", V::Null)?;
            inserted = true;
        }
    }
    assert_eq!(sweep(&mut s, true)?["blobs"]["eligible_files"], 8);
    assert_eq!(files(&path).len(), 24);
    Ok(())
}

#[test]
fn applying_the_last_preview_rechecks_candidates_and_releases_the_window() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    roots(&mut s)?;
    s.sql("begin", V::Null)?;
    for i in 1..=4 {
        insert(&mut s, i, &format!("{i}{}", "a".repeat(33000)))?;
    }
    s.sql("rollback", V::Null)?;
    let first = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
    let mut last = json!({"op":"reclaim","blobs":true,"after_blob":first["blobs"]["next_after"]});
    let preview = s.run(last.clone())?;
    assert_eq!(preview["io"]["directory_hits"], 1);
    assert_eq!(preview["eligible_files"], 3);
    last["apply"] = json!(true);
    let applied = s.run(last.clone())?;
    assert_eq!(applied["io"]["directory_hits"], 1);
    assert_eq!(applied["io"]["wal_hits"], 2);
    assert_eq!(applied["removed_bytes"], preview["eligible_bytes"]);
    assert!(
        applied["io"]["verified_bytes"].as_u64().unwrap()
            >= applied["removed_bytes"].as_u64().unwrap()
    );
    assert_eq!(s.run(last)?["io"]["directory_scans"], 1);
    assert_eq!(files(&path).len(), 1);
    Ok(())
}

#[test]
fn incomplete_wal_summary_falls_back_to_all_frames() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    // Two empty segment sets leave only the fixed charge for one WAL.
    let db = Database::open_with_pages(
        &path,
        pulsedb::PageOptions {
            cache_bytes: 12 << 10,
            ..Default::default()
        },
    )?;
    let mut s = db.login("admin", PW)?;
    roots(&mut s)?;
    for i in 1..=4 {
        insert(&mut s, i, &format!("{i}{}", "a".repeat(33000)))?;
        s.sql("delete from d.t where id=@i", json!({"i":i}))?;
    }
    let first = s.run(json!({"op":"reclaim","blobs":true,"max_blobs":1}))?;
    assert_eq!(first["io"]["wal_fallbacks"], 1);
    assert_eq!(first["io"]["wal_summary_bytes"], 512);
    let next = s.run(json!({"op":"reclaim","blobs":true,"apply":true,
        "after_blob":first["blobs"]["next_after"]}))?;
    assert_eq!(next["io"]["wal_hits"], 1);
    assert_eq!(next["io"]["wal_frames"], 8);
    assert_eq!(next["blobs"]["referenced"], 3);
    assert_eq!(files(&path).len(), 4);
    Ok(())
}

#[test]
fn long_retirement_backlog_falls_back_to_streaming() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    roots(&mut s)?;
    // Higher retired numbers are ignored but still count toward the bound.
    for i in 100..165 {
        fs::write(path.join(format!("gen-{i:020}.retired")), b"")?;
    }
    assert_eq!(s.reclaim(false)?["io"]["directory_scans"], 2);
    fs::remove_file(path.join(format!("gen-{:020}.retired", 100)))?;
    assert_eq!(s.reclaim(false)?["io"]["directory_scans"], 1);
    Ok(())
}

#[test]
fn adaptive_pacing_composes_with_admission_and_both_write_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, s) = setup(&path)?;
    assert!(db.write_stats()?["maintenance"]["adaptive"].is_null());
    assert!(db.clone().with_adaptive_maintenance(10).is_err());
    drop((db, s));
    for bad in [0, 1001] {
        assert!(
            Database::open(&path)?
                .with_adaptive_maintenance(bad)
                .is_err()
        );
    }
    let db = Database::open(&path)?
        .with_adaptive_maintenance(10)?
        .with_maintenance_dir(tmp.path(), 0)?;
    let mut s = db.login("admin", PW)?;
    insert(&mut s, 1, "first")?;
    s.checkpoint()?;
    s.sql("begin", V::Null)?;
    insert(&mut s, 2, "second")?;
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    s.reclaim(true)?;
    let m = &db.write_stats()?["maintenance"];
    assert_eq!(m["shared"], true);
    assert_eq!(m["attempts"], 3);
    assert_eq!(m["adaptive"]["samples"], 2);
    assert_eq!(m["adaptive"]["inflight"], 0);
    assert_eq!(m["adaptive"]["target_ms"], 10);
    assert_eq!(m["adaptive"]["pauses"], 0);
    drop((db, s));
    let db = Database::open(&path)?
        .with_maintenance_dir(tmp.path(), 0)?
        .with_adaptive_maintenance(1000)?;
    let m = &db.write_stats()?["maintenance"];
    assert_eq!(m["shared"], true);
    assert_eq!(m["adaptive"]["target_ms"], 1000);
    Ok(())
}

#[test]
fn damaged_candidates_and_invalid_options_do_not_unlink_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    s.sql("begin", V::Null)?;
    insert(&mut s, 1, &"q".repeat(65536))?;
    s.sql("rollback", V::Null)?;
    assert_eq!(
        sweep(&mut s, true)?["blobs"]["deferred"],
        "two checkpoints required"
    );
    roots(&mut s)?;
    for field in [
        json!({"max_generations":0}),
        json!({"max_generations":65}),
        json!({"max_blobs":1025}),
        json!({"after_blob":"../bad"}),
        json!({"io_mib_per_sec":0}),
        json!({"blob":true}),
    ] {
        let mut input = field;
        input["op"] = json!("reclaim");
        input["apply"] = json!(true);
        assert!(matches!(s.run(input), Err(Error::Invalid(_))));
    }
    let file = files(&path).pop().unwrap();
    let mut bad = fs::read(&file)?;
    bad[100] ^= 1;
    fs::write(&file, &bad)?;
    assert!(sweep(&mut s, true).is_err());
    assert_eq!(fs::read(file)?, bad);
    Ok(())
}

#[test]
fn wide_unicode_directories_fit_a_tight_budget_across_rotation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (db, mut s) = setup(&path)?;
    let label = |id| format!("{}-{id:04}", "雪".repeat(256));
    s.sql("begin", V::Null)?;
    for id in 0..1536 {
        insert(&mut s, id, &label(id))?;
    }
    s.sql("commit", V::Null)?;
    s.sql("create index ix on d.t(body)", V::Null)?;
    s.checkpoint()?;
    drop((db, s));
    let open = || {
        Database::open_with_limits(
            &path,
            Default::default(),
            pulsedb::StorageLimits {
                metadata_bytes: Some(40 << 10),
                temp_bytes: None,
            },
        )
    };
    let db = open()?;
    let mut old = db.login("admin", PW)?;
    old.sql("begin", V::Null)?;
    let mut s = db.login("admin", PW)?;
    let stats = db.page_stats()?;
    assert!(stats["index_pages"].as_u64().unwrap() * 768 > 40 << 10);
    let probe = "select id from d.t where body=@v";
    for id in [0, 21, 22, 777, 1535] {
        assert_eq!(s.sql(probe, json!({"v":label(id)}))?, json!([{"id":id}]));
    }
    s.sql(
        "update d.t set body=@v where id=777",
        json!({"v":label(2000)}),
    )?;
    s.checkpoint()?;
    assert_eq!(
        old.sql(probe, json!({"v":label(777)}))?,
        json!([{"id":777}])
    );
    assert_eq!(s.sql(probe, json!({"v":label(777)}))?, json!([]));
    drop((old, s, db));
    let db = open()?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.sql(probe, json!({"v":label(2000)}))?, json!([{"id":777}]));
    assert_eq!(s.integrity()?["rows"], 1536);
    Ok(())
}
#[test]
fn incremental_parents_hash_once_and_cleanup_is_paged() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let (_db, mut s) = setup(&path)?;
    s.sql("begin", V::Null)?;
    for id in 0..180 {
        insert(&mut s, id, &"v".repeat(2048))?;
    }
    s.sql("commit", V::Null)?;
    for i in 0..7 {
        s.sql("update d.t set tag=@n where id=0", json!({"n":i+1}))?;
        s.checkpoint()?;
    }
    let opts = ReclaimOptions {
        apply: true,
        max_generations: 2,
        blobs: true,
        io_mib_per_sec: Some(16),
        ..Default::default()
    };
    let first = s.reclaim_with_options(opts.clone())?;
    assert_eq!(first["retiring"], 2);
    assert_eq!(first["blobs"]["deferred"], "older recovery points");
    assert!(first["io"]["shared_checks_skipped"].as_u64().unwrap() >= 1);
    assert!(first["io"]["directory_barriers"].as_u64().unwrap() <= 3);
    assert_eq!(first["more"], true);
    let mut left = true;
    for _ in 0..6 {
        let r = s.reclaim_with_options(opts.clone())?;
        if r["more"] == false {
            left = false;
            break;
        }
    }
    assert!(!left);
    assert_eq!(s.integrity()?["rows"], 180);
    Ok(())
}

#[test]
fn shared_disk_wait_does_not_hold_writer_or_snapshot() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    let db = Database::open(&path)?.with_maintenance_dir(tmp.path(), 5000)?;
    let mut writer = db.login("admin", PW)?;
    let admin = db.login("admin", PW)?;
    let held = fs::File::options()
        .read(true)
        .write(true)
        .open(tmp.path().join("pulse-maintenance.lock"))?;
    held.lock()?;
    let worker = std::thread::spawn(move || admin.checkpoint());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while db.write_stats()?["maintenance"]["waiting"] != true {
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(db.write_stats()?["snapshots"]["checkpoints"], 0);
    insert(&mut writer, 1, "while waiting")?;
    assert!(writer.reclaim(false).is_err());
    drop(held);
    assert_eq!(worker.join().unwrap()?, db.stats()?["seq"]);
    let stats = db.write_stats()?;
    assert_eq!(stats["maintenance"]["waits"], 1);
    assert_eq!(stats["maintenance"]["waiting"], false);
    assert_eq!(stats["maintenance"]["active"], false);
    assert!(stats["maintenance"]["wait_us"].as_u64().unwrap() > 0);
    drop((writer, db));
    let mut s = Database::open(&path)?.login("admin", PW)?;
    assert_eq!(value(&mut s, 1)?, "while waiting");
    Ok(())
}

#[test]
fn shared_disk_lock_configuration_fails_closed() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    drop(setup(&path)?);
    assert!(
        Database::open(&path)?
            .with_maintenance_dir(tmp.path(), 20001)
            .is_err()
    );
    assert!(
        Database::inspect(&path)?
            .with_maintenance_dir(tmp.path(), 0)
            .is_err()
    );
    let file = tmp.path().join("pulse-maintenance.lock");
    fs::write(&file, b"unrelated")?;
    assert!(
        Database::open(&path)?
            .with_maintenance_dir(tmp.path(), 0)
            .is_err()
    );
    assert_eq!(fs::read(&file)?, b"unrelated");
    Ok(())
}

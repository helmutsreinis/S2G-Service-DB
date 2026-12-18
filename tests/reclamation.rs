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

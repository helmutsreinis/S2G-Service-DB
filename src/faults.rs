use super::*;
use std::thread;

const PW: &str = "isolated fixture only";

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
fn checkpoint_switch_interruption_preserves_rows() -> Result<()> {
    for fault in [Fault::BeforeManifest, Fault::AfterManifest] {
        let (dir, db, mut s) = store(Default::default())?;
        s.run(insert(1, "one"))?;
        s.checkpoint()?;
        s.run(insert(2, "two"))?;
        db.0.log.lock().unwrap().fault = Some(fault);
        assert!(matches!(s.checkpoint(), Err(Error::Unknown)));
        assert!(matches!(s.run(insert(3, "three")), Err(Error::Unknown)));
        drop(s);
        drop(db);
        let db = Database::open(dir.path().join("store"))?;
        let mut s = db.login("admin", PW)?;
        assert_eq!(s.integrity()?["rows"], 2);
        s.run(insert(3, "three"))?;
        assert_eq!(db.stats()?["rows"], 3);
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

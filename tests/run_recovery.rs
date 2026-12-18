use pulsedb::{Database, Error, Result, Session};
use serde_json::{Value as V, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const PW: &str = "isolated fixture only";
const BUILD: &str = "create index ix on d.t(label)";

fn populate(path: &Path) -> Result<(Database, Session)> {
    let db = Database::create(path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, label text, other text)",
        V::Null,
    )?;
    s.sql("begin", V::Null)?;
    for id in 0..96 {
        s.run(json!({"op":"insert","table":"d.t","row":{"id":id,
            "label":format!("{id}{}","a".repeat(1600)), "other":format!("{id}{}","b".repeat(1600))}}))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    Ok((db, s))
}
fn runs(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|f| f.extension().is_some_and(|x| x == "pidx"))
        .collect()
}

#[test]
fn optional_cache_damage_rebuilds_without_modifying_a_read_only_store() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let (db, mut s) = populate(&path)?;
    s.sql(BUILD, V::Null)?;
    s.sql("update d.t set label='fresh' where id=2", V::Null)?;
    let files = runs(&path);
    assert_eq!(files.len(), 1);
    let file = &files[0];
    drop(s);
    drop(db);
    let good = fs::read(file)?;
    assert_eq!(&good[good.len() - 4..], b"PR01");
    for how in ["missing", "short", "same length", "trailer", "valid"] {
        match how {
            "missing" => fs::remove_file(file)?,
            "short" => fs::write(file, &good[..good.len() - 1])?,
            "valid" => fs::write(file, &good)?,
            _ => {
                let mut bad = good.clone();
                let i = if how == "trailer" { bad.len() - 1 } else { 4 };
                bad[i] ^= 1;
                fs::write(file, bad)?;
            }
        }
        let before = fs::read(file).ok();
        let db = Database::inspect(&path)?;
        let stats = db.page_stats()?["index_build"].clone();
        assert_eq!(stats["reused"], u64::from(how == "valid"));
        assert_eq!(stats["rebuilt"], u64::from(how != "valid"));
        let mut reader = db.login("admin", PW)?;
        assert_eq!(
            reader.sql("select id from d.t where label='fresh'", V::Null)?,
            json!([{"id":2}])
        );
        assert_eq!(reader.integrity()?["rows"], 96);
        assert_eq!(fs::read(file).ok(), before);
    }
    fs::write(file, b"damaged")?;
    let other = path.join("pulse-index-custom.pidx");
    fs::write(&other, b"unrelated")?;
    let db = Database::open(&path)?;
    assert_eq!(db.page_stats()?["index_build"]["rebuilt"], 1);
    assert!(!file.exists());
    assert_eq!(fs::read(other)?, b"unrelated");
    db.login("admin", PW)?.checkpoint()?;
    drop(db);
    let db = Database::open(&path)?;
    assert_eq!(db.page_stats()?["index_build"]["rebuilt"], 0);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 96);
    Ok(())
}

#[test]
fn same_sequence_checkpoint_reuses_staged_runs_and_replays_later_patches_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let (db, mut s) = populate(&path)?;
    let mut other = db.login("admin", PW)?;
    other.sql("update d.t set label='first' where id=0", V::Null)?;
    s.sql("begin", V::Null)?;
    s.sql("update d.t set label='before' where id=1", V::Null)?;
    s.sql(BUILD, V::Null)?;
    s.sql("delete from d.t where id=3", V::Null)?;
    s.sql("create index ix2 on d.t(other)", V::Null)?;
    s.sql(
        "update d.t set label='after',other='later' where id=2",
        V::Null,
    )?;
    let written = db.page_stats()?["index_build"]["written_bytes"].clone();
    assert_eq!(runs(&path).len(), 2);
    other.checkpoint()?;
    s.sql("commit", V::Null)?;
    assert_eq!(db.page_stats()?["index_build"]["written_bytes"], written);
    assert_eq!(other.integrity()?["rows"], 95);
    drop(s);
    drop(other);
    drop(db);
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.page_stats()?["index_build"]["reused"], 2);
    assert_eq!(db.page_stats()?["index_memberships"], 190);
    for (col, val, id) in [
        ("label", "first", 0),
        ("label", "before", 1),
        ("label", "after", 2),
        ("other", "later", 2),
    ] {
        assert_eq!(
            s.sql(
                &format!("select id from d.t where {col}=@v"),
                json!({"v":val})
            )?,
            json!([{"id":id}])
        );
    }
    s.checkpoint()?;
    assert!(runs(&path).is_empty());
    assert_eq!(s.integrity()?["rows"], 95);
    Ok(())
}

#[test]
fn staged_indexes_do_not_leak_on_conflict_rollback_or_session_drop() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let (db, mut s) = populate(&path)?;
    let mut other = db.login("admin", PW)?;
    for n in 0..3 {
        s.sql("begin", V::Null)?;
        s.sql(BUILD, V::Null)?;
        assert_eq!(runs(&path).len(), 1);
        assert_eq!(db.page_stats()?["index_build"]["active"], 0);
        if n == 0 {
            other.sql("delete from d.t where id=3", V::Null)?;
            assert!(matches!(s.sql("commit", V::Null), Err(Error::Conflict)));
        } else if n == 1 {
            s.sql("rollback", V::Null)?;
        } else {
            break;
        }
        assert!(runs(&path).is_empty());
    }
    drop(s);
    assert!(runs(&path).is_empty());
    assert_eq!(db.page_stats()?["index_build"]["scratch_bytes"], 0);
    assert_eq!(db.page_stats()?["index_memberships"], 0);
    Ok(())
}

#[test]
fn abrupt_exit_reuses_committed_run_and_discards_uncommitted_neighbor() -> Result<()> {
    const CHILD: &str = "PULSE_INDEX_CRASH_FIXTURE";
    if let Some(path) = std::env::var_os(CHILD) {
        let (_db, mut s) = populate(Path::new(&path))?;
        s.sql(BUILD, V::Null)?;
        s.sql("begin", V::Null)?;
        s.sql("create index abandoned on d.t(other)", V::Null)?;
        std::process::exit(76);
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("store");
    let result = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "abrupt_exit_reuses_committed_run_and_discards_uncommitted_neighbor",
        ])
        .env(CHILD, &path)
        .output()?;
    assert_eq!(result.status.code(), Some(76));
    assert_eq!(runs(&path).len(), 2);
    let db = Database::open(&path)?;
    assert_eq!(db.page_stats()?["index_build"]["reused"], 1);
    assert_eq!(runs(&path).len(), 1);
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("explain select id from d.t where other='stray'", V::Null)?["access"],
        "scan"
    );
    assert_eq!(s.integrity()?["rows"], 96);
    Ok(())
}

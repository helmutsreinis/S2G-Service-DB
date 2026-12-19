use pulsedb::{Database, Error, PageOptions, Result, Session, StorageLimits};
use serde_json::{Value as V, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const PW: &str = "isolated fixture only";
const OFF: PageOptions = PageOptions {
    dirty_bytes: 0,
    cache_bytes: 0,
};
const BUILD: &str = "create index ix on d.t(label)";

fn create(path: &Path, limits: StorageLimits) -> Result<(Database, Session)> {
    let db = Database::create_with_limits(path, PW, OFF, limits)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.t (id int primary key, label text, body text)",
        V::Null,
    )?;
    Ok((db, s))
}
fn insert(id: i32) -> V {
    let mut x = (id + 1) as u32;
    let label: String = (0..1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (b'A' + (x % 26) as u8) as char
        })
        .collect();
    json!({"op":"insert","table":"d.t","row":{"id":id,"label":label,"body":"old"}})
}
fn seed(s: &mut Session) -> Result<()> {
    s.sql("begin", V::Null)?;
    for id in 0..128 {
        s.run(insert(id))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    Ok(())
}
fn files(path: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v = fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect::<Vec<_>>();
    v.sort();
    v
}

#[test]
fn quota_denials_publish_neither_data_nor_events() -> Result<()> {
    for disk in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("store");
        let (db, mut s) = create(
            &path,
            StorageLimits {
                temp_bytes: disk.then_some(0),
                metadata_bytes: (!disk).then_some(512),
            },
        )?;
        s.sql(BUILD, V::Null)?;
        let seq = db.stats()?["seq"].clone();
        let err = s.run(insert(1)).unwrap_err();
        assert!(matches!(
            (disk, err),
            (true, Error::TempLimit) | (false, Error::MetadataLimit)
        ));
        assert_eq!(db.stats()?["seq"], seq);
        assert_eq!(db.stats()?["events"], 0);
        let pages = db.page_stats()?;
        assert_eq!(pages["metadata"]["used_bytes"], 0);
        assert_eq!(pages["temp"]["used_bytes"], 0);
        assert_eq!(pages[if disk { "temp" } else { "metadata" }]["rejected"], 1);
        assert_eq!(s.integrity()?["rows"], 0);
        drop(s);
        drop(db);
        assert_eq!(Database::open(path)?.stats()?["rows"], 0);
    }
    Ok(())
}
#[test]
fn reservations_follow_readers_through_rotation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (db, mut s) = create(
        &dir.path().join("store"),
        StorageLimits {
            temp_bytes: Some(8192),
            metadata_bytes: Some(8192),
        },
    )?;
    s.run(insert(1))?;
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    s.checkpoint()?;
    let before = db.page_stats()?;
    assert!(before["temp"]["used_bytes"].as_u64().unwrap() > 1024);
    assert_eq!(
        reader.sql("select body from d.t where id=1", V::Null)?,
        json!([{"body":"old"}])
    );
    drop(reader);
    let after = db.page_stats()?;
    assert_eq!(after["temp"]["used_bytes"], 0);
    assert!(after["metadata"]["used_bytes"].as_u64() < before["metadata"]["used_bytes"].as_u64());
    Ok(())
}
#[test]
fn shared_sort_budget_and_packed_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = create(&path, Default::default())?;
    seed(&mut s)?;
    drop(s);
    drop(db);
    let open = |cap| {
        Database::open_with_limits(
            &path,
            OFF,
            StorageLimits {
                temp_bytes: Some(cap),
                metadata_bytes: Some(32768),
            },
        )
    };
    let db = open(140000)?;
    let mut a = db.login("admin", PW)?;
    let mut b = db.login("admin", PW)?;
    a.sql("begin", V::Null)?;
    a.sql(BUILD, V::Null)?;
    let bytes = db.page_stats()?["temp"]["used_bytes"].as_u64().unwrap();
    assert!(bytes > 70000 && bytes < 120000);
    assert!(matches!(b.sql(BUILD, V::Null), Err(Error::TempLimit)));
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], bytes);
    assert!(db.page_stats()?["temp"]["peak_bytes"].as_u64().unwrap() <= 140000);
    a.sql("rollback", V::Null)?;
    assert_eq!(db.page_stats()?["temp"]["used_bytes"], 0);
    b.sql(BUILD, V::Null)?;
    let file = files(&path, "pidx").pop().unwrap();
    let good = fs::read(&file)?;
    assert!(good.ends_with(b"PR02"));
    assert_eq!(good.len() as u64, bytes);
    drop((a, b, db));
    assert!(matches!(open(bytes - 1), Err(Error::TempLimit)));
    assert!(matches!(
        Database::open_with_limits(
            &path,
            OFF,
            StorageLimits {
                temp_bytes: None,
                metadata_bytes: Some(0)
            }
        ),
        Err(Error::MetadataLimit)
    ));
    assert_eq!(fs::read(&file)?, good);
    let db = open(bytes)?;
    assert_eq!(db.page_stats()?["index_build"]["reused"], 1);
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql(
            "select id from d.t where label=@val",
            json!({"val":insert(42)["row"]["label"]})
        )?,
        json!([{"id":42}])
    );
    assert_eq!(s.integrity()?["rows"], 128);
    drop((db, s));
    let mut bad = good;
    bad[22] ^= 1;
    fs::write(file, bad)?;
    let db = open(140000)?;
    assert_eq!(db.page_stats()?["index_build"]["rebuilt"], 1);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 128);
    Ok(())
}

#[test]
fn reclamation_keeps_two_roots_dependencies_and_snapshot_pins() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = create(&path, Default::default())?;
    seed(&mut s)?;
    let mut old = db.login("admin", PW)?;
    old.sql("begin", V::Null)?;
    assert!(matches!(old.reclaim(true), Err(Error::Denied)));
    assert!(matches!(
        db.login("admin", PW)?.as_agent().reclaim(true),
        Err(Error::Denied)
    ));
    for i in 1..=11 {
        s.sql(
            "update d.t set body=@v where id=0",
            json!({"v":format!("v{i}")}),
        )?;
        s.checkpoint()?;
    }
    s.run(insert(150))?;
    let extra = path.join("gen-00000000000000000001-1234567890abcdef.seg");
    fs::write(&extra, b"orphan")?;
    let old_count = files(&path, "active").len();
    assert!(s.run(json!({"op":"reclaim","apply":"true"})).is_err());
    let preview = s.run(json!({"op":"reclaim"}))?;
    assert_eq!(preview["retiring"], old_count - 2);
    for field in ["eligible_bytes", "pinned_bytes", "dependency_bytes"] {
        assert!(preview[field].as_u64().unwrap() > 0, "{field}: {preview}");
    }
    assert_eq!(files(&path, "active").len(), old_count);
    let result = s.run(json!({"op":"reclaim","apply":true}))?;
    assert_eq!(result["removed_bytes"], preview["eligible_bytes"]);
    assert_eq!(files(&path, "active").len(), 2);
    assert_eq!(
        old.sql("select body from d.t where id=0", V::Null)?,
        json!([{"body":"old"}])
    );
    assert_eq!(s.reclaim(true)?["removed_bytes"], 0);
    drop(old);
    assert_eq!(s.reclaim(true)?["removed_bytes"], preview["pinned_bytes"]);
    assert_eq!(fs::read(extra)?, b"orphan");
    assert!(path.join("pulse.wal").exists());
    drop((db, s));
    let inspect = Database::inspect(&path)?;
    let audit = inspect.login("admin", PW)?;
    assert!(audit.reclaim(true).is_err());
    assert_eq!(audit.reclaim(false)?["eligible_bytes"], 0);
    drop((audit, inspect));
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 129);
    assert_eq!(
        s.sql("select body from d.t where id=0", V::Null)?,
        json!([{"body":"v11"}])
    );
    s.checkpoint()?;
    s.reclaim(true)?;
    Ok(())
}
#[test]
fn cleanup_paginates_without_losing_older_roots() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = create(&path, Default::default())?;
    s.run(insert(0))?;
    for i in 1..=68 {
        s.sql(
            "update d.t set body=@v where id=0",
            json!({"v":i.to_string()}),
        )?;
        s.checkpoint()?;
    }
    let batch = s.reclaim(true)?;
    assert_eq!(batch["more"], true);
    assert_eq!(batch["retiring"], 64);
    assert_eq!(files(&path, "active").len(), 4);
    let last = s.reclaim(true)?;
    assert_eq!(last["retiring"], 2);
    assert_eq!(last["more"], false);
    assert_eq!(files(&path, "active").len(), 2);
    assert_eq!(files(&path, "retired").len(), 0);
    drop((db, s));
    let db = Database::open(path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql("select body from d.t where id=0", V::Null)?,
        json!([{"body":"68"}])
    );
    Ok(())
}
#[test]
fn bad_retained_checkpoint_or_log_blocks_retirement() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (_db, mut s) = create(&path, Default::default())?;
    for id in 1..=12 {
        s.run(insert(id))?;
        s.checkpoint()?;
    }
    let roots = files(&path, "active");
    let prior = &roots[roots.len() - 2];
    let marker = fs::read_to_string(prior)?;
    fs::write(prior, marker.replace("PC10", "PC03"))?;
    assert!(s.reclaim(true).is_err());
    fs::write(prior, &marker)?;
    let stem = marker.split_whitespace().nth(1).unwrap();
    for ext in ["wal", "seg"] {
        let file = path.join(format!("{stem}.{ext}"));
        let good = fs::read(&file)?;
        let mut bad = good.clone();
        let last = bad.last_mut().unwrap();
        *last ^= 1;
        fs::write(&file, bad)?;
        assert!(s.reclaim(true).is_err());
        assert_eq!(files(&path, "active"), roots);
        fs::write(&file, good)?;
    }
    assert!(s.reclaim(true)?["removed_bytes"].as_u64().unwrap() > 0);
    Ok(())
}

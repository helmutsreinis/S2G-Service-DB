use pulsedb::{Database, Error, PageOptions, Result, Session};
use serde_json::{Value as V, json};
use std::io::{Seek, SeekFrom, Write};
const PW: &str = "isolated fixture only";
const SMALL: PageOptions = PageOptions {
    cache_bytes: 80000,
    dirty_bytes: 8192,
};
const OFF: PageOptions = PageOptions {
    cache_bytes: 0,
    dirty_bytes: 0,
};

fn setup(path: &std::path::Path, options: PageOptions) -> Result<(Database, Session)> {
    let db = Database::create_with_pages(path, PW, options)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database work", V::Null)?;
    s.sql(
        "create table work.records (id int primary key, tag int, body text)",
        V::Null,
    )?;
    s.sql("create index ix on work.records(tag)", V::Null)?;
    s.sql("begin", V::Null)?;
    for id in 100..180 {
        s.run(json!({"op":"insert","table":"work.records","row":{"id":id,"tag":id,"body":format!("{id:04}").repeat(1024)}}))?;
    }
    s.sql("commit", V::Null)?;
    Ok((db, s))
}
fn get(id: usize) -> V {
    json!({"op":"get","table":"work.records","id":id})
}

#[test]
fn spill_replay_lazy_open_eviction_and_overlay_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("store");
    let (db, s) = setup(&store, SMALL)?;
    assert!(db.page_stats()?["dirty_bytes"].as_u64().unwrap() <= 8192);
    assert!(db.page_stats()?["scratch_bytes"].as_u64().unwrap() > 300000);
    drop(s);
    drop(db);
    let db = Database::open_with_pages(&store, OFF)?;
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    let s = db.login("admin", PW)?;
    s.checkpoint()?;
    assert_eq!(db.page_stats()?["overlay_keys"], 0);
    assert!(db.page_stats()?["scratch_bytes"].as_u64().unwrap() > 300000);
    assert_eq!(reader.run(get(155))?["body"], "0155".repeat(1024));
    drop(reader);
    assert_eq!(db.page_stats()?["scratch_bytes"], 0);
    drop(s);
    drop(db);
    let db = Database::open_with_pages(&store, SMALL)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(db.page_stats()?["page_read_bytes"], 0);
    assert_eq!(db.page_stats()?["overlay_keys"], 0);
    for id in [100, 101, 132, 100, 150, 179] {
        assert_eq!(s.run(get(id))?["tag"], id);
        assert!(db.page_stats()?["cached_bytes"].as_u64().unwrap() <= 80000);
    }
    let stats = db.page_stats()?;
    assert!(stats["evictions"].as_u64().unwrap() >= 3);
    assert_eq!(stats["hits"], 1);
    s.sql("delete from work.records where id=101", V::Null)?;
    s.sql("update work.records set tag=7 where id=132", V::Null)?;
    s.sql(
        "insert into work.records (id,tag) values (180,180)",
        V::Null,
    )?;
    assert_eq!(
        s.sql("select id from work.records where tag=7", V::Null)?,
        json!([{"id":132}])
    );
    assert_eq!(
        s.sql("select id from work.records", V::Null)?,
        json!(
            (100..=180)
                .filter(|id| *id != 101)
                .map(|id| json!({"id":id}))
                .collect::<Vec<_>>()
        )
    );
    assert_eq!(s.integrity()?["rows"], 80);
    s.checkpoint()?;
    assert_eq!(db.page_stats()?["overlay_keys"], 0);
    drop(s);
    drop(db);
    let db = Database::inspect_with_pages(&store, OFF)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.run(get(101))?, V::Null);
    assert_eq!(s.run(get(132))?["tag"], 7);
    assert_eq!(s.run(get(180))?["tag"], 180);
    assert_eq!(db.page_stats()?["cached_bytes"], 0);
    assert_eq!(s.integrity()?["rows"], 80);
    Ok(())
}

#[test]
fn row_versions_survive_eviction_checkpoint_and_aba() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (db, mut b) = setup(&dir.path().join("store"), OFF)?;
    let mut a = db.login("admin", PW)?;
    a.sql("begin", V::Null)?;
    a.sql("update work.records set tag=1 where id=100", V::Null)?;
    b.checkpoint()?;
    a.sql("commit", V::Null)?;
    assert_eq!(db.page_stats()?["overlay_keys"], 1);
    a.sql("begin", V::Null)?;
    a.sql("update work.records set tag=2 where id=100", V::Null)?;
    b.sql("update work.records set tag=3 where id=120", V::Null)?;
    b.checkpoint()?;
    a.sql("commit", V::Null)?;
    assert_eq!(b.run(get(100))?["tag"], 2);
    a.sql("begin", V::Null)?;
    a.sql("update work.records set tag=4 where id=120", V::Null)?;
    let original = b.run(get(120))?;
    b.sql("delete from work.records where id=120", V::Null)?;
    b.run(json!({"op":"insert","table":"work.records","row":original}))?;
    b.checkpoint()?;
    assert!(matches!(a.sql("commit", V::Null), Err(Error::Conflict)));
    assert_eq!(b.run(get(120))?, original);
    assert_eq!(db.page_stats()?["cached_bytes"], 0);
    assert_eq!(b.integrity()?["rows"], 80);
    Ok(())
}

#[test]
fn damaged_page_is_an_error_even_when_already_cached() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let (db, mut s) = setup(&path, SMALL)?;
    s.checkpoint()?;
    assert_eq!(s.run(get(100))?["id"], 100);
    let segment = std::fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "seg"))
        .unwrap();
    let mut file = std::fs::OpenOptions::new().write(true).open(segment)?;
    file.seek(SeekFrom::Start(20))?;
    file.write_all(&[255])?;
    file.sync_all()?;
    drop(file);
    assert!(s.integrity().is_err());
    assert_eq!(s.run(get(135))?["id"], 135);
    assert!(s.run(get(100)).is_err());
    assert!(s.sql("select count(*) from work.records", V::Null).is_err());
    drop(s);
    drop(db);
    assert!(Database::open(&path).is_err());
    Ok(())
}

use pulsedb::{Database, PageOptions, Result, Session};
use serde_json::{Value as V, json};
use std::fs;
const PW: &str = "isolated fixture only";

fn seed(s: &mut Session) -> Result<()> {
    for sql in [
        "create database d",
        "create table d.items(id int primary key,sku text unique,tag text,body text)",
        "create index tags on d.items(tag)",
        "create index both on d.items(tag,sku)",
    ] {
        s.sql(sql, V::Null)?;
    }
    s.sql("begin", V::Null)?;
    for id in 1000..1600 {
        s.run(json!({"op":"insert","table":"d.items","row":{"id":id,"sku":format!("s-{id}"),"tag":"x".repeat(150),"body":"p".repeat(1024)}}))?;
    }
    s.sql("commit", V::Null)?;
    s.checkpoint()?;
    Ok(())
}

#[test]
fn disk_index_range_spans_pages_and_merges_tombstones() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    seed(&mut s)?;
    drop(s);
    drop(db);
    let db = Database::open_with_pages(
        &path,
        PageOptions {
            cache_bytes: 67000,
            dirty_bytes: 0,
        },
    )?;
    let mut s = db.login("admin", PW)?;
    let mut old = db.login("admin", PW)?;
    old.sql("begin", V::Null)?;
    let stats = db.page_stats()?;
    assert_eq!(stats["index_memberships"], 1800);
    assert_eq!(stats["index_overlay_keys"], 0);
    assert!(stats["index_pages"].as_u64().unwrap() >= 5);
    assert_eq!(stats["page_read_bytes"], 0);
    let find = "select id from d.items where tag=@tag";
    let tag = json!({"tag":"x".repeat(150)});
    assert_eq!(s.sql(find, tag.clone())?.as_array().unwrap().len(), 600);
    assert!(
        s.sql("insert into d.items (id,sku) values (1,'s-1300')", V::Null)
            .is_err()
    );
    s.sql(
        "update d.items set tag='y',sku='other' where id=1300",
        V::Null,
    )?;
    s.sql("delete from d.items where id=1500", V::Null)?;
    s.run(json!({"op":"insert","table":"d.items","row":{"id":999,"sku":"s-1300","tag":"x".repeat(150)}}))?;
    let expected = (1000..1600)
        .filter(|id| *id != 1300 && *id != 1500)
        .chain([999])
        .map(|id| json!({"id":id}))
        .collect::<Vec<_>>();
    for phase in 0..2 {
        assert_eq!(s.sql(find, tag.clone())?, json!(expected));
        assert_eq!(
            s.sql(
                "select id from d.items where tag='y' and sku='other'",
                V::Null
            )?,
            json!([{"id":1300}])
        );
        assert_eq!(
            s.sql("select id from d.items where sku='s-1300'", V::Null)?,
            json!([{"id":999}])
        );
        if phase == 0 {
            s.checkpoint()?;
        }
    }
    assert_eq!(old.sql(find, tag)?.as_array().unwrap().len(), 600);
    assert_eq!(
        old.sql("select id from d.items where sku='s-1300'", V::Null)?,
        json!([{"id":1300}])
    );
    assert_eq!(s.integrity()?["rows"], 600);
    Ok(())
}

#[test]
fn bounded_generations_reuse_clean_pages_then_consolidate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    seed(&mut s)?;
    let full = db.write_stats()?["checkpoint"]["segment_bytes"]
        .as_u64()
        .unwrap();
    let mut reader = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    for pass in 1..=8 {
        s.sql(
            "update d.items set body=@v where id=@id",
            json!({"v":format!("new-{pass}"),"id":1000+pass*60}),
        )?;
        s.checkpoint()?;
        let cp = db.write_stats()?["checkpoint"].clone();
        if pass < 8 {
            assert_eq!(cp["pages"]["depth"], pass);
            assert_eq!(cp["pages"]["written_pages"], 1);
            assert_eq!(cp["pages"]["index_bytes"], 0);
            assert!(cp["segment_bytes"].as_u64().unwrap() < full / 3);
        } else {
            assert_eq!(cp["pages"]["depth"], 0);
            assert_eq!(cp["pages"]["reused_pages"], 0);
        }
    }
    assert_eq!(
        reader.run(json!({"op":"get","table":"d.items","id":1060}))?["body"],
        "p".repeat(1024)
    );
    drop(reader);
    drop(s);
    drop(db);
    let db = Database::open(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(s.integrity()?["rows"], 600);
    for pass in 1..=8 {
        assert_eq!(
            s.run(json!({"op":"get","table":"d.items","id":1000+pass*60}))?["body"],
            format!("new-{pass}")
        );
    }
    Ok(())
}

#[test]
fn repeated_rotations_match_an_ordered_reference_after_mixed_changes() -> Result<()> {
    use rand::{Rng, SeedableRng, rngs::StdRng};
    use std::collections::{BTreeMap, btree_map::Entry};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let tags = [
        "x".repeat(150),
        "x".into(),
        "x\0".into(),
        "ķirši".into(),
        "10".into(),
        "1".into(),
    ];
    let mut expected = (1000..1600)
        .map(|id| (id, 0usize))
        .collect::<BTreeMap<_, _>>();
    let mut rng = StdRng::seed_from_u64(0x4104);
    let mut db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    seed(&mut s)?;
    for pass in 0..12 {
        s.sql("begin", V::Null)?;
        for _ in 0..48 {
            let id = rng.gen_range(1000..1650);
            let tag = rng.gen_range(0..tags.len());
            match expected.entry(id) {
                Entry::Vacant(slot) => {
                    s.run(json!({"op":"insert","table":"d.items","row":{"id":id,"sku":format!("s-{id}"),"tag":tags[tag]}}))?;
                    slot.insert(tag);
                }
                Entry::Occupied(slot) if rng.gen_bool(0.25) => {
                    s.run(json!({"op":"delete","table":"d.items","id":id}))?;
                    slot.remove();
                }
                Entry::Occupied(mut slot) => {
                    s.run(
                        json!({"op":"update","table":"d.items","id":id,"row":{"tag":tags[tag]}}),
                    )?;
                    slot.insert(tag);
                }
            }
        }
        s.sql("commit", V::Null)?;
        if pass % 4 != 2 {
            s.checkpoint()?;
        }
        // Exercise both the continuation WAL and published layouts.
        if matches!(pass, 2 | 5 | 9 | 11) {
            drop(s);
            drop(db);
            db = Database::open(&path)?;
            s = db.login("admin", PW)?;
        }
        for (i, tag) in tags.iter().enumerate() {
            let rows = expected
                .iter()
                .filter(|(_, group)| **group == i)
                .map(|(id, _)| json!({"id":id}))
                .collect::<Vec<_>>();
            assert_eq!(
                s.sql("select id from d.items where tag=@v", json!({"v":tag}))?,
                json!(rows),
                "pass {pass}, tag {i}"
            );
        }
        assert_eq!(s.integrity()?["rows"], expected.len());
    }
    Ok(())
}

#[test]
fn damaged_index_fails_inspection_and_truncation_blocks_reuse() -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    seed(&mut s)?;
    let file = fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "seg"))
        .unwrap();
    let data = fs::read(&file)?;
    let trailer = data.len() - 12;
    let size = u64::from_le_bytes(data[trailer..trailer + 8].try_into().unwrap()) as usize;
    let meta: V = serde_json::from_slice(&data[trailer - size..trailer])?;
    let pos = meta[1]["indexes"]["d.items"]["sku"][0]["offset"]
        .as_u64()
        .unwrap();
    // Warm a page. An integrity scan must still read the damaged bytes.
    assert_eq!(
        s.sql("select id from d.items where sku='s-1000'", V::Null)?,
        json!([{"id":1000}])
    );
    let mut out = fs::OpenOptions::new().write(true).open(&file)?;
    out.seek(SeekFrom::Start(pos))?;
    out.write_all(&[data[pos as usize] ^ 1])?;
    assert!(s.integrity().is_err());
    out.set_len(trailer as u64)?;
    s.sql("create database extra", V::Null)?;
    assert!(s.checkpoint().is_err());
    assert_eq!(
        fs::read_dir(&path)?
            .filter(|e| e
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "active"))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn dependency_damage_fails_closed_and_backup_is_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let copy = dir.path().join("copy");
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    seed(&mut s)?;
    let parent = fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "seg"))
        .unwrap();
    for id in [1020, 1360, 1530] {
        s.sql(
            "update d.items set tag='changed' where id=@v",
            json!({"v":id}),
        )?;
        s.checkpoint()?;
    }
    assert!(
        db.write_stats()?["checkpoint"]["pages"]["source_files"]
            .as_u64()
            .unwrap()
            >= 3
    );
    drop(s);
    drop(db);
    let db = Database::inspect(&path)?;
    let mut s = db.login("admin", PW)?;
    assert_eq!(
        s.sql(
            "select count(*) as n from d.items where tag='changed'",
            V::Null
        )?,
        json!([{"n":3}])
    );
    s.backup(&copy)?;
    drop(s);
    drop(db);
    let saved = parent.with_extension("hidden");
    fs::rename(&parent, &saved)?;
    assert!(Database::open(&path).is_err());
    fs::write(&parent, b"damaged")?;
    assert!(Database::inspect(&path).is_err());
    let db = Database::inspect(copy)?;
    assert_eq!(db.page_stats()?["incremental_depth"], 0);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 600);
    Ok(())
}

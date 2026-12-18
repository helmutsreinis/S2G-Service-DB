use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
const PW: &str = "isolated fixture only";

#[test]
fn transaction_budget_rejects_growth_before_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database work", V::Null)?;
    s.sql("create collection work.docs", V::Null)?;
    s.sql("begin", V::Null)?;
    let body = "x".repeat(32768);
    let mut rejected = false;
    for id in 0..=512 {
        let r = s.run(json!({"op":"insert","table":"work.docs","row":{"id":id,"data":body}}));
        if let Err(e) = r {
            assert!(matches!(e,Error::Invalid(ref msg) if msg=="transaction too large"));
            rejected = true;
            break;
        }
        let staged = db.write_stats()?["snapshots"]["staged_bytes"]
            .as_u64()
            .unwrap();
        assert!((32768..=16 << 20).contains(&staged));
    }
    assert!(rejected);
    assert!(s.sql("commit", V::Null).is_err());
    assert_eq!(db.write_stats()?["snapshots"]["staged_bytes"], 0);
    assert_eq!(db.stats()?["rows"], 0);
    assert_eq!(db.stats()?["events"], 0);
    Ok(())
}

#[test]
fn seeded_mutations_match_reference_across_restarts() -> Result<()> {
    use rand::{Rng, SeedableRng};
    use std::collections::BTreeMap;
    let seed = 0x5EED_1248_u64;
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let mut db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database work", V::Null)?;
    s.sql(
        "create table work.records (id int primary key, tag int, rev int)",
        V::Null,
    )?;
    s.sql("create index ix on work.records(tag,id)", V::Null)?;
    let mut model = BTreeMap::<i32, V>::new();
    let mut events = 0;
    for step in 0..128 {
        let id = rng.gen_range(0..20);
        let tag = rng.gen_range(0..5);
        let rollback = rng.gen_bool(0.2);
        let mut row = json!({"id":id,"tag":tag,"rev":step});
        let cmd = if !model.contains_key(&id) {
            json!({"op":"insert","table":"work.records","row":row})
        } else if rng.gen_bool(0.35) {
            row = V::Null;
            json!({"op":"delete","table":"work.records","id":id})
        } else {
            json!({"op":"update","table":"work.records","id":id,"row":{"tag":tag,"rev":step}})
        };
        s.sql("begin", V::Null)?;
        s.run(cmd)?;
        if rollback {
            s.sql("rollback", V::Null)?;
        } else {
            s.sql("commit", V::Null)?;
            events += 1;
            if row.is_null() {
                model.remove(&id);
            } else {
                model.insert(id, row);
            }
        }
        if step % 32 == 19 {
            s.checkpoint()?;
        }
        if step % 32 == 31 {
            drop(s);
            drop(db);
            db = Database::open(&path)?;
            s = db.login("admin", PW)?;
            assert_eq!(
                s.integrity()?["rows"],
                model.len(),
                "seed {seed}, step {step}"
            );
            assert_eq!(db.stats()?["events"], events);
            for id in 0..20 {
                let got = s.run(json!({"op":"get","table":"work.records","id":id}))?;
                assert_eq!(
                    &got,
                    model.get(&id).unwrap_or(&V::Null),
                    "seed {seed}, step {step}, key {id}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn old_reader_sees_large_payload_through_rotation_and_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let copy = dir.path().join("backup");
    let db = Database::create(&path, PW)?;
    let mut admin = db.login("admin", PW)?;
    admin.sql("create database work", V::Null)?;
    admin.sql(
        "create table work.records (id int primary key, status text, payload text)",
        V::Null,
    )?;
    let body = "p".repeat(102400);
    admin.run(
        json!({"op":"insert","table":"work.records","row":{"id":1,"status":"new","payload":body}}),
    )?;
    let seq = admin.checkpoint()?;
    let mut reader = db.login("admin", PW)?;
    let mut another = db.login("admin", PW)?;
    reader.sql("begin", V::Null)?;
    let get = json!({"op":"get","table":"work.records","id":1});
    let old = reader.run(get.clone())?;
    admin.sql(
        "update work.records set status='changed' where id=1",
        V::Null,
    )?;
    another.sql("begin", V::Null)?;
    let latest = admin.checkpoint()?;
    assert_eq!(latest, seq + 1);
    assert_eq!(admin.checkpoint()?, latest);
    let inspect = json!({"op":"memory_stats"});
    let info = admin.run(inspect.clone())?;
    assert_eq!(info["transactions"], 2);
    assert_eq!(info["oldest_seq"], seq);
    assert_eq!(info["oldest_changed_rows"], 1);
    assert!(info["oldest_changed_row_bytes"].as_u64().unwrap() < 1024);
    assert_eq!(admin.backup(&copy)?, latest);
    assert_eq!(reader.run(get.clone())?, old);
    assert_eq!(old["payload"], body);
    assert_eq!(old["status"], "new");
    let current = admin.run(get.clone())?;
    assert_eq!(current["payload"], body);
    assert_eq!(current["status"], "changed");
    drop(reader);
    assert_eq!(admin.run(inspect.clone())?["oldest_seq"], latest);
    another.sql("rollback", V::Null)?;
    assert_eq!(admin.run(inspect.clone())?["oldest_seq"], V::Null);
    admin.run(json!({"op":"user","user":"observer","password":PW}))?;
    assert!(matches!(
        db.login("observer", PW)?.run(inspect),
        Err(Error::Denied)
    ));
    drop(another);
    drop(admin);
    drop(db);
    for p in [path, copy] {
        let db = Database::open(p)?;
        let mut s = db.login("admin", PW)?;
        assert_eq!(s.integrity()?["live_blobs"], 1);
        assert_eq!(s.run(get.clone())?, current);
    }
    Ok(())
}

#[test]
fn concurrent_generations_and_retries_recover_all_events() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let db = Database::create(&path, PW)?;
    let mut admin = db.login("admin", PW)?;
    admin.sql("create database work", V::Null)?;
    admin.sql(
        "create table work.items (id int primary key, stamp text unique)",
        V::Null,
    )?;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(5));
    let mut writers = vec![];
    for i in 0..4 {
        let mut writer = db.login("admin", PW)?;
        let gate = barrier.clone();
        writers.push(std::thread::spawn(move ||->Result<()>{
            gate.wait();
            for j in 0..32 {
                let key=i*32+j;
                let q=json!({"op":"insert","table":"work.items","row":{"id":key,"stamp":key.to_string()},"operation_id":format!("insert-{key}")});
                assert_eq!(writer.run(q.clone())?,writer.run(q)?);
            }
            Ok(())
        }));
    }
    barrier.wait();
    for _ in 0..5 {
        admin.checkpoint()?;
    }
    for writer in writers {
        writer.join().unwrap()?;
    }
    let seq = db.stats()?["seq"].clone();
    drop(admin);
    drop(db);
    for _ in 0..2 {
        let db = Database::open(&path)?;
        assert_eq!(db.stats()?["seq"], seq);
        assert_eq!(db.stats()?["events"], 128);
        let mut admin = db.login("admin", PW)?;
        assert_eq!(admin.integrity()?["rows"], 128);
        for id in 0..128 {
            assert_eq!(
                admin.run(json!({"op":"get","table":"work.items","id":id}))?["stamp"],
                id.to_string()
            );
        }
    }
    Ok(())
}

use pulsedb::{Database, Result};
use serde_json::{Value, json};
use std::fs;
use std::sync::{Arc, Barrier};

#[test]
fn commit_group_reopens_exactly_once() -> Result<()> {
    let password = hex::encode(rand::random::<[u8; 32]>());
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, &password)?;
    let mut admin = db.login("admin", &password)?;
    admin.sql("create database work", Value::Null)?;
    admin.sql("create collection work.messages", Value::Null)?;
    let barrier = Arc::new(Barrier::new(6));
    let mut jobs = vec![];
    for worker in 0..6 {
        let mut client = db.login("admin", &password)?;
        let sync = barrier.clone();
        jobs.push(std::thread::spawn(move ||->Result<()>{
            sync.wait();
            for index in 0..24{
                let id=worker*24+index;
                let command=json!({"op":"insert","table":"work.messages","row":{"id":id,"data":worker},"operation_id":format!("send-{id}")});
                let receipt=client.run(command.clone())?;
                assert_eq!(receipt,client.run(command)?);
            }
            Ok(())
        }));
    }
    for job in jobs {
        job.join().expect("writer panicked")?;
    }
    let before = db.stats()?;
    assert_eq!(before["events"], 144);
    drop(admin);
    drop(db);
    let db = Database::open(&path)?;
    assert_eq!(db.stats()?, before);
    let mut client = db.login("admin", &password)?;
    for id in 0..144 {
        let value = client.run(json!({"op":"get","table":"work.messages","id":id}))?;
        assert_eq!(value["data"], id / 24);
    }
    Ok(())
}

#[test]
fn corrupted_payload_and_latest_generation_fail_closed() -> Result<()> {
    let password = hex::encode(rand::random::<[u8; 32]>());
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, &password)?;
    let mut admin = db.login("admin", &password)?;
    admin.sql("create database work", Value::Null)?;
    admin.sql("create collection work.messages", Value::Null)?;
    admin.run(
        json!({"op":"insert","table":"work.messages","row":{"id":1,"data":"q".repeat(100000)}}),
    )?;
    admin.checkpoint()?;
    drop(admin);
    drop(db);
    let files = fs::read_dir(&path)?
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    let blob = files
        .iter()
        .find(|f| f.file_name().unwrap().len() == 64)
        .unwrap();
    let segment = files
        .iter()
        .find(|f| f.extension().is_some_and(|s| s == "seg"))
        .unwrap();
    let clean = fs::read(blob)?;
    fs::write(blob, b"damaged")?;
    let db = Database::inspect(&path)?;
    let mut admin = db.login("admin", &password)?;
    assert!(admin.integrity().is_err());
    let get = json!({"op":"get","table":"work.messages","id":1});
    assert!(admin.run(get).is_err());
    assert_eq!(
        admin.run(json!({"op":"get","table":"work.messages","id":1,"select":["id"]}))?,
        json!({"id":1})
    );
    drop(admin);
    drop(db);
    fs::write(blob, &clean)?;
    fs::write(segment, b"damaged")?;
    assert!(Database::open(&path).is_err());
    assert_eq!(fs::read(segment)?, b"damaged");
    Ok(())
}
#[test]
fn offline_compaction_keeps_snapshots_and_unreachable_blobs_separate() -> Result<()> {
    let password = hex::encode(rand::random::<[u8; 32]>());
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let dest = tmp.path().join("small");
    let db = Database::create(&path, &password)?;
    let mut admin = db.login("admin", &password)?;
    admin.sql("create database work", Value::Null)?;
    admin.sql("create collection work.messages", Value::Null)?;
    let initial = "old".repeat(30000);
    let latest = "new".repeat(30000);
    admin.run(json!({"op":"insert","table":"work.messages","row":{"id":1,"data":initial}}))?;
    admin.checkpoint()?;
    let mut reader = db.login("admin", &password)?;
    reader.sql("begin", Value::Null)?;
    let get = json!({"op":"get","table":"work.messages","id":1});
    admin.run(json!({"op":"update","table":"work.messages","row":{"data":latest},"id":1}))?;
    admin.run(json!({"op":"insert","table":"work.messages","row":{"id":2,"data":latest}}))?;
    admin.checkpoint()?;
    assert_eq!(reader.run(get.clone())?["data"], initial);
    assert!(admin.compact(&dest).is_err());
    drop(reader);
    drop(admin);
    drop(db);
    let db = Database::inspect(&path)?;
    let admin = db.login("admin", &password)?;
    assert!(admin.compact(&path.join("nested")).is_err());
    let result = admin.compact(&dest)?;
    assert_eq!(result["before"]["historical_blobs"], 1);
    assert_eq!(result["after"]["historical_blobs"], 0);
    assert_eq!(result["after"]["live_blobs"], 1);
    assert_eq!(result["after"]["payloads"], 2);
    assert!(result["before"]["store_bytes"].as_u64() > result["after"]["store_bytes"].as_u64());
    assert_eq!(admin.integrity()?, result["before"]);
    assert!(admin.compact(&dest).is_err());
    let copy = Database::open(&dest)?;
    assert_eq!(copy.login("admin", &password)?.run(get)?["data"], latest);
    println!("compaction {result}");
    Ok(())
}

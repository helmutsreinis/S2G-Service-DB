use pulsedb::{AutomaticMaintenance, Database, Error, Result};
use serde_json::{Value as V, json};
use std::{fs, path::Path};

const PW: &str = "isolated fixture only";

fn archive(dir: &Path) -> Result<Vec<V>> {
    let mut files = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let text = fs::read_to_string(file)?;
        assert!(!text.contains(PW));
        assert!(!text.contains("secret payload"));
        assert!(text.ends_with('\n'));
        for line in text.lines() {
            let row: V = serde_json::from_str(line)?;
            assert_eq!(row["position"], out.len() + 1);
            out.push(row);
        }
    }
    Ok(out)
}

#[test]
fn thresholds_rotate_and_cleanup_resumes_in_bounded_steps_on_reopen() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PW)?.with_automatic_maintenance(AutomaticMaintenance {
        wal_bytes: Some(4096),
        ..Default::default()
    })?;
    let mut s = db.login("admin", PW)?;
    db.maintenance_step()?;
    assert_eq!(db.write_stats()?["automatic"]["rotations"], 0);
    s.sql("create database shop", V::Null)?;
    s.sql("create collection shop.items", V::Null)?;
    for id in 1..=12 {
        s.run(json!({"op":"insert","table":"shop.items","row":{"id":id,"data":"a".repeat(8192)}}))?;
        db.maintenance_step()?;
    }
    assert_eq!(db.write_stats()?["automatic"]["rotations"], 12);
    drop((s, db));
    let db = Database::open(&path)?.with_automatic_maintenance(AutomaticMaintenance {
        reclaim: true,
        ..Default::default()
    })?;
    db.maintenance_step()?;
    let p = &db.write_stats()?["automatic"];
    assert_eq!(p["retired"], 8);
    assert_eq!(p["cleanup_pending"], true);
    for _ in 0..5 {
        db.maintenance_step()?;
    }
    let p = &db.write_stats()?["automatic"];
    assert_eq!(p["retired"], 10);
    assert_eq!(p["cleanup_pending"], false);
    assert!(p["removed_bytes"].as_u64().unwrap() > 0);
    assert_eq!(db.login("admin", PW)?.integrity()?["rows"], 12);
    db.shutdown()?;
    assert!(matches!(db.maintenance_step(), Err(Error::ShuttingDown)));
    Ok(())
}

#[test]
fn protected_writes_fail_atomically_when_export_is_full_and_resume_after_recovery() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let dir = tempfile::tempdir()?;
    let db = Database::create(&path, PW)?.with_audit_export(dir.path(), Some(4096))?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database shop", V::Null)?;
    s.sql(
        "create table shop.items(id int primary key, org text not null, data text)",
        V::Null,
    )?;
    s.run(json!({"op":"protect_table","table":"shop.items","column":"org"}))?;
    s.run(json!({"op":"retain_audit","revision":1,"max_entries":2,"max_bytes":4096,"accept_expiry":true}))?;
    let insert = |id| json!({"op":"insert","table":"shop.items","row":{"id":id,"org":"east","data":"secret payload"}});
    let mut rows = 0;
    for id in 1..100 {
        match s.run(insert(id)) {
            Err(Error::AuditFull) => break,
            result => {
                result?;
                rows += 1;
            }
        }
    }
    assert!((1..30).contains(&rows));
    assert_eq!(s.integrity()?["rows"], rows);
    let status = &db.write_stats()?["audit_export"];
    let pending = status["pending"].as_u64().unwrap();
    assert!(pending > 2);
    assert!(status["bytes"].as_u64().unwrap() <= 4096);
    assert_eq!(s.run(json!({"op":"audit"}))?.as_array().unwrap().len(), 2);
    s.checkpoint()?;
    drop((db, s));
    assert!(
        Database::open(&path)?
            .with_audit_export(dir.path(), Some(8192))
            .is_err()
    );
    let db = Database::open(&path)?.with_audit_export(dir.path(), None)?;
    assert_eq!(db.export_step()?, pending);
    let mut s = db.login("admin", PW)?;
    s.run(insert(rows + 1))?;
    assert_eq!(s.integrity()?["rows"], rows + 1);
    db.shutdown()?;
    db.shutdown()?;
    assert!(matches!(db.export_step(), Err(Error::ShuttingDown)));
    drop((db, s));
    let data = archive(dir.path())?;
    assert_eq!(data.len() as u64, pending + 2);
    assert_eq!(data[0]["record"]["action"], "enable_audit_export");
    assert_eq!(data.last().unwrap()["record"]["action"], "insert");
    let report = Database::inspect(path)?.write_stats()?;
    assert_eq!(report["audit_export"]["pending"], 0);
    assert_eq!(report["audit_export"]["through"], data.len());
    Ok(())
}

#[test]
fn collision_cannot_overwrite_or_ack_and_backup_preserves_queue() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = root.path().join("store");
    let dir = tempfile::tempdir()?;
    let db = Database::create(&store, PW)?.with_audit_export(dir.path(), None)?;
    assert_eq!(db.export_step()?, 1);
    let first = fs::read_dir(dir.path())?.next().unwrap()?.file_name();
    let second = dir.path().join(
        first
            .to_str()
            .unwrap()
            .replace("00000000000000000001.jsonl", "00000000000000000002.jsonl"),
    );
    fs::write(&second, b"existing\n")?;
    let mut s = db.login("admin", PW)?;
    s.sql("create database shop", V::Null)?;
    assert!(db.export_step().is_err());
    assert_eq!(fs::read(second)?, b"existing\n");
    let stats = db.write_stats()?;
    assert_eq!(stats["audit_export"]["worker"]["failures"], 1);
    assert_eq!(stats["audit_export"]["pending"], 1);
    let copy = root.path().join("copy");
    s.backup(&copy)?;
    assert!(db.shutdown().is_err());
    let replacement = tempfile::tempdir()?;
    let restored = Database::open(copy)?.with_audit_export(replacement.path(), None)?;
    restored.shutdown()?;
    assert_eq!(restored.write_stats()?["audit_export"]["through"], 2);
    Ok(())
}

#[test]
fn offline_snapshot_covers_a_whole_transaction_and_is_admin_only() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let dir = tempfile::tempdir()?;
    let db = Database::create(&path, PW)?;
    let mut s = db.login("admin", PW)?;
    assert!(s.export_audit_snapshot(dir.path()).is_err());
    s.sql("create database shop", V::Null)?;
    s.sql("create collection shop.items", V::Null)?;
    s.run(json!({"op":"user","user":"alice","password":PW}))?;
    s.sql("begin", V::Null)?;
    for _ in 0..105 {
        s.run(json!({"op":"grant","user":"alice","scope":"shop.items","level":"r"}))?;
    }
    s.sql("commit", V::Null)?;
    drop((s, db));
    let db = Database::inspect(&path)?;
    assert!(!db.audit_export_enabled());
    assert!(matches!(
        db.login("alice", PW)?.export_audit_snapshot(dir.path()),
        Err(Error::Denied)
    ));
    let s = db.login("admin", PW)?;
    assert!(s.export_audit_snapshot(&path).is_err());
    let report = s.export_audit_snapshot(dir.path())?;
    let data = archive(dir.path())?;
    assert_eq!(report["records"], 108);
    assert_eq!(data.len(), 108);
    assert_eq!(data[3]["record"]["seq"], data[107]["record"]["seq"]);
    Ok(())
}

#[test]
fn invalid_options_do_not_activate_export_or_maintenance() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let db = Database::create(&path, PW)?;
    let local = path.join("nested");
    fs::create_dir(&local)?;
    assert!(db.with_audit_export(local, None).is_err());
    let archive = tempfile::tempdir()?;
    assert!(
        Database::open(&path)?
            .with_audit_export(archive.path(), Some(100))
            .is_err()
    );
    for bad in [
        AutomaticMaintenance {
            wal_bytes: Some(0),
            ..Default::default()
        },
        AutomaticMaintenance {
            dirty_seconds: Some(0),
            ..Default::default()
        },
        AutomaticMaintenance {
            blobs: true,
            ..Default::default()
        },
        AutomaticMaintenance {
            reclaim: true,
            io_mib_per_sec: Some(0),
            ..Default::default()
        },
    ] {
        assert!(
            Database::open(&path)?
                .with_automatic_maintenance(bad)
                .is_err()
        );
    }
    let db = Database::open(&path)?;
    assert!(!db.audit_export_enabled());
    assert!(db.clone().with_audit_export(archive.path(), None).is_err());
    assert!(
        db.clone()
            .with_automatic_maintenance(Default::default())
            .is_err()
    );
    Ok(())
}

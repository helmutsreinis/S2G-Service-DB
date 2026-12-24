#![cfg(feature = "network")]

use pulsedb::Database;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PW: &str = "offline synthetic test";

fn recover(path: &Path, dest: Option<&Path>, password: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pulsedb"));
    cmd.env_remove("DATABASE_URL")
        .env("PULSE_PASSWORD", password)
        .arg("recover")
        .arg(path);
    if let Some(dest) = dest {
        cmd.arg(dest);
    }
    cmd.output().unwrap()
}

fn report(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn snapshot(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fs::read_dir(path)
        .unwrap()
        .map(|file| {
            let path = file.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect()
}

#[test]
fn zero_tail_preview_and_verified_copy() {
    for (checkpoint, zeros) in [(false, 1), (false, 20), (true, 65537)] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let dest = temp.path().join("recovered");
        let db = Database::create(&source, PW).unwrap();
        let mut session = db.login("admin", PW).unwrap();
        session.sql("create database d", Value::Null).unwrap();
        session
            .sql("create table d.t (id int primary key, n int)", Value::Null)
            .unwrap();
        let cut = if checkpoint {
            session.checkpoint().unwrap()
        } else {
            0
        };
        let request = json!({"op":"atomic","operation_id":"paid-7","commands":[
            {"op":"insert","table":"d.t","row":{"id":7,"n":42}}
        ]});
        let receipt = session.run(request.clone()).unwrap();
        let seq = db.stats().unwrap()["seq"].clone();
        drop(session);
        drop(db);
        let wal = if checkpoint {
            let marker = source.join(format!("gen-{cut:020}.active"));
            let head = fs::read_to_string(marker).unwrap();
            source.join(format!("{}.wal", head.split_whitespace().nth(1).unwrap()))
        } else {
            source.join("pulse.wal")
        };
        let mut data = fs::read(&wal).unwrap();
        let valid = data.len();
        data.resize(valid + zeros, 0);
        fs::write(&wal, data).unwrap();
        let before = snapshot(&source);
        assert!(Database::inspect(&source).is_err());
        if zeros >= 20 {
            assert!(Database::open(&source).is_err());
        }
        let preview = report(recover(&source, None, PW));
        assert_eq!(preview["mode"], "preview");
        assert_eq!(preview["checkpoint_seq"], cut);
        assert_eq!(preview["seq"], seq);
        assert_eq!(preview["zero_tail_bytes"], zeros);
        assert_eq!(preview["valid_bytes"], valid);
        assert_eq!(preview["wal"], wal.file_name().unwrap().to_str().unwrap());
        assert!(preview["warning"].is_string());
        assert_eq!(snapshot(&source), before);
        let copy = report(recover(&source, Some(&dest), PW));
        assert_eq!(copy["mode"], "recovered");
        assert_eq!(copy["seq"], seq);
        assert_eq!(copy["copy_integrity"]["seq"], seq);
        assert_eq!(copy["copy_integrity"]["rows"], 1);
        assert_eq!(snapshot(&source), before);
        let reopened = Database::open(&dest).unwrap();
        let mut s = reopened.login("admin", PW).unwrap();
        assert_eq!(s.run(request).unwrap(), receipt);
        assert_eq!(s.integrity().unwrap()["seq"], seq);
        assert_eq!(
            s.sql("select n from d.t where id=7", Value::Null).unwrap(),
            json!([{"n":42}])
        );
        s.sql("insert into d.t(id,n) values(8,43)", Value::Null)
            .unwrap();
        drop(s);
        drop(reopened);
        let db = Database::inspect(&dest).unwrap();
        assert_eq!(
            db.login("admin", PW).unwrap().integrity().unwrap()["rows"],
            2
        );
    }
}

#[test]
fn zeroed_commit_reports_only_the_surviving_sequence() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let db = Database::create(&source, PW).unwrap();
    let mut session = db.login("admin", PW).unwrap();
    let cut = session.checkpoint().unwrap();
    session.sql("create database lost", Value::Null).unwrap();
    assert!(db.stats().unwrap()["seq"].as_u64().unwrap() > cut);
    drop(session);
    drop(db);

    let marker = source.join(format!("gen-{cut:020}.active"));
    let head = fs::read_to_string(&marker).unwrap();
    let stem = head.split_whitespace().nth(1).unwrap();
    let wal = source.join(format!("{stem}.wal"));
    let mut data = fs::read(&wal).unwrap();
    assert_eq!(&data[8..12], b"TX01");
    data[8..].fill(0);
    fs::write(&wal, &data).unwrap();
    let before = snapshot(&source);
    let preview = report(recover(&source, None, PW));
    assert_eq!(preview["seq"], cut);
    assert_eq!(preview["valid_bytes"], 8);
    assert_eq!(preview["zero_tail_bytes"], data.len() - 8);
    assert!(preview["warning"].is_string());
    assert_eq!(snapshot(&source), before);

    // A surviving older WAL must not become an implicit fallback.
    fs::write(marker, "broken").unwrap();
    let before = snapshot(&source);
    let dest = temp.path().join("copy");
    assert!(!recover(&source, Some(&dest), PW).status.success());
    assert!(!dest.exists());
    assert_eq!(snapshot(&source), before);
}

#[test]
fn refuse_mixed_tails_and_damaged_frames_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let dest = temp.path().join("copy");
    drop(Database::create(&source, PW).unwrap());
    let wal = source.join("pulse.wal");
    let data = fs::read(&wal).unwrap();
    let mut corrupt = data.clone();
    corrupt[28] ^= 1;
    let mut mixed = vec![0; 65537];
    mixed.push(1);
    for bytes in [
        [data.as_slice(), &mixed].concat(),
        [data.as_slice(), b"TX0"].concat(),
        [data.as_slice(), &[0; 32], &data[8..]].concat(),
        [corrupt.as_slice(), &[0; 30]].concat(),
        data[..data.len() - 1].to_vec(),
        [data[..8].as_ref(), &[0; 30]].concat(),
    ] {
        fs::write(&wal, bytes).unwrap();
        let before = snapshot(&source);
        assert!(!recover(&source, Some(&dest), PW).status.success());
        assert!(!dest.exists());
        assert_eq!(snapshot(&source), before);
    }
}

#[test]
fn require_exclusive_source_admin_and_fresh_external_destination() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let dest = temp.path().join("copy");
    let db = Database::create(&source, PW).unwrap();
    assert!(!recover(&source, Some(&dest), PW).status.success());
    drop(db);
    let before = snapshot(&source);
    assert!(
        !recover(&source, Some(&dest), "incorrect password")
            .status
            .success()
    );
    assert!(!dest.exists());
    assert!(
        !recover(&source, Some(&source.join("child")), PW)
            .status
            .success()
    );
    fs::create_dir(&dest).unwrap();
    assert!(!recover(&source, Some(&dest), PW).status.success());
    assert!(snapshot(&dest).is_empty());
    let clean = report(recover(&source, None, PW));
    assert_eq!(clean["zero_tail_bytes"], 0);
    assert!(clean["warning"].is_null());
    assert_eq!(snapshot(&source), before);
}

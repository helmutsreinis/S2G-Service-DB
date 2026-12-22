//! Exercise the native session loop over in-memory streams. Each case starts
//! with the same one-row fixture and a fixed, valid test identity.
use super::*;
use std::{fs, sync::OnceLock};

const PW: &str = "isolated fixture only";

fn fixture() -> &'static [u8] {
    static WAL: OnceLock<Vec<u8>> = OnceLock::new();
    WAL.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let db = Database::create(&path, PW).unwrap();
        let mut s = db.login("admin", PW).unwrap();
        for sql in [
            "create database d",
            "create table d.t(id int primary key,n int)",
            "insert into d.t(id,n) values(1,0)",
        ] {
            s.sql(sql, V::Null).unwrap();
        }
        drop((s, db));
        fs::read(path.join("pulse.wal")).unwrap()
    })
}

async fn run(db: Database, steps: &[(u8, i16)]) -> i16 {
    let (mut client, server) = tokio::io::duplex(8192);
    let connection = serve_stream(db, std::future::ready(Ok(server)));
    let drive = async move {
        let hello = json!({"version":1,"user":"admin","password":PW});
        send(&mut client, &hello).await.unwrap();
        assert_eq!(read(&mut client).await.unwrap(), json!({"ok":1}));
        let mut committed = 0;
        let mut staged = None;
        let mut saved = None;
        for (i, &(op, n)) in steps.iter().enumerate() {
            let mut expected = None;
            let sql = match op % 10 {
                0 if staged.is_none() => {
                    staged = Some(committed);
                    "begin"
                }
                1 if staged.is_some() => {
                    committed = staged.take().unwrap();
                    saved = None;
                    "commit"
                }
                2 if staged.is_some() => {
                    staged = None;
                    saved = None;
                    "rollback"
                }
                3 | 4 => {
                    *staged.as_mut().unwrap_or(&mut committed) = n;
                    "update d.t set n=@n where id=1"
                }
                5 => "explain select n from d.t where id=1",
                7 if staged.is_some() && saved.is_none() => {
                    saved = staged;
                    "savepoint step"
                }
                8 if saved.is_some() => {
                    staged = saved;
                    "rollback to step"
                }
                9 if saved.is_some() => {
                    saved = None;
                    "release savepoint step"
                }
                _ => {
                    expected = Some(json!([{"n":staged.unwrap_or(committed)}]));
                    "select n from d.t where id=1"
                }
            };
            let request = json!({"request":i+1,"command":{"op":"sql","sql":sql,"params":{"n":n}}});
            send(&mut client, &request).await.unwrap();
            let reply = read(&mut client).await.unwrap();
            assert_eq!(reply["request"], i + 1);
            assert!(reply.get("ok").is_some(), "{reply}");
            if let Some(value) = expected {
                assert_eq!(reply["ok"], value);
            }
        }
        // Disconnecting during an open transaction must discard private edits.
        drop(client);
        committed
    };
    tokio::join!(connection, drive).1
}

pub fn check_session(steps: &[(u8, i16)]) {
    assert!(steps.len() <= 32);
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pulse.wal"), fixture()).unwrap();
    let db = Database::open(dir.path()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let expected = runtime.block_on(run(db, steps));
    // Reopen the WAL independently of the session and planner. This also
    // avoids spending a second password verification on every generated case.
    let reopened = Database::inspect(dir.path()).unwrap();
    let snapshot = reopened.snapshot();
    let rows = &snapshot.tables["d.t"].rows;
    assert_eq!(rows.len(), 1);
    let row = rows.values().next().unwrap().unwrap();
    assert_eq!(row.get("n"), Some(&json!(expected)));
}

#[test]
fn session_commit_rollback_and_disconnect() {
    check_session(&[
        (0, 0),
        (3, 5),
        (7, 0),
        (4, 33),
        (8, 0),
        (9, 0),
        (6, 0),
        (1, 0),
        (0, 0),
        (4, -2),
        (2, 0),
        (6, 0),
        (5, 0),
        (0, 0),
        (3, 7),
        (6, 0),
    ]);
}

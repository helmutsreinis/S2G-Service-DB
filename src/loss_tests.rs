//! Child processes for scripts/lazyfs.py. Only the store is on the faulting mount.
use super::*;
use std::{fs, path::PathBuf, sync::Barrier};

#[test]
#[ignore = "requires an isolated LazyFS mount and independent receipt directory"]
fn concurrent_loss() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("PULSE_LOSS_ROOT").unwrap()).join("store");
    let oracle = PathBuf::from(std::env::var_os("PULSE_LOSS_ORACLE").unwrap());
    match std::env::var("PULSE_LOSS_PHASE").unwrap().as_str() {
        "seed" => {
            let db = Database::create(&path, PW)?;
            let mut s = db.login("admin", PW)?;
            s.sql("create database test", V::Null)?;
            s.sql(
                "create table test.items (id int primary key, label text unique)",
                V::Null,
            )?;
            s.run(
                json!({"op":"hook","name":"orders","table":"test.items","destination":"fixture"}),
            )?;
        }
        "write" => {
            let db = Database::open(path)?;
            let first = db.login("admin", PW)?;
            let writers = [first.fork_session(), first];
            let gate = Barrier::new(writers.len());
            thread::scope(|scope| {
                let mut jobs = vec![];
                for (lane, mut writer) in writers.into_iter().enumerate() {
                    let (gate, oracle) = (&gate, &oracle);
                    jobs.push(scope.spawn(move || -> Result<bool> {
                        gate.wait();
                        for i in 0..24 {
                            let id = i * 2 + lane as i32;
                            let response = match writer.run(insert(id, &format!("item{id}"))) {
                                Ok(value) => value,
                                Err(Error::Unknown | Error::Io(_)) => return Ok(true),
                                Err(e) => return Err(e),
                            };
                            // The writer exits normally. LazyFS cannot lose this receipt.
                            fs::write(oracle.join(id.to_string()), serde_json::to_vec(&response)?)?;
                        }
                        Ok(false)
                    }));
                }
                let mut interrupted = false;
                for job in jobs {
                    interrupted |= job.join().unwrap()?;
                }
                assert!(interrupted, "writers completed without a fault");
                Ok::<_, Error>(())
            })?;
        }
        "reject" => {
            let wal = path.join("pulse.wal");
            let before = fs::read(&wal)?;
            for attempt in [Database::inspect(&path), Database::open(&path)] {
                assert!(matches!(attempt, Err(Error::Invalid(message)) if
                    message.starts_with("invalid frame header at ")
                    || message.starts_with("checksum or footer mismatch at ")));
            }
            assert_eq!(fs::read(wal)?, before);
            assert_eq!(fs::read_dir(&path)?.count(), 1);
        }
        "verify" => {
            let db = Database::open(&path)?;
            let mut s = db.login("admin", PW)?;
            let state = db.snapshot();
            let rows = s.sql("select id,label from test.items order by id", V::Null)?;
            let rows = rows.as_array().unwrap();
            assert_eq!(db.stats()?["pending"], rows.len());
            assert_eq!(s.integrity()?["rows"], rows.len());
            for row in rows {
                let id = row["id"].as_i64().unwrap();
                assert!((0..48).contains(&id));
                assert_eq!(row["label"], format!("item{id}"));
                assert!(state.receipts.contains_key(&format!("admin:key-{id}")));
            }
            let mut receipts = vec![];
            for entry in fs::read_dir(oracle)? {
                let file = entry?;
                let id: i32 = file.file_name().to_str().unwrap().parse().unwrap();
                let expected: V = serde_json::from_slice(&fs::read(file.path())?)?;
                assert!(rows.iter().any(|row| row["id"] == id));
                assert_eq!(
                    state.receipts.get(&format!("admin:key-{id}")).unwrap()["response"],
                    expected
                );
                receipts.push((id, expected));
            }
            assert!(!receipts.is_empty());
            for (id, expected) in receipts {
                assert_eq!(s.run(insert(id, &format!("item{id}")))?, expected);
            }
            assert_eq!(db.snapshot().seq, state.seq);
            assert_eq!(db.stats()?["pending"], rows.len());
            s.run(insert(48, "after"))?;
            s.checkpoint()?;
            drop((s, db));
            assert_eq!(Database::inspect(path)?.stats()?["rows"], rows.len() + 1);
        }
        _ => panic!("unexpected phase"),
    }
    Ok(())
}

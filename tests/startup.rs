use pulsedb::{Database, Error, OpenProgress, Result, demo};
use serde_json::{Value as V, json};

#[test]
fn startup_reports_active_log_and_checkpoint_without_changing_recovery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let pw = "disposable startup tests";
    {
        let db = Database::create(&path, pw)?;
        demo::seed(&mut db.login("admin", pw)?)?;
    }
    let wal = std::fs::read(path.join("pulse.wal"))?;
    let mut stages = Vec::new();
    let result = Database::open_with_progress(&path, Default::default(), |event| {
        if matches!(event, OpenProgress::Replay { .. }) {
            return Err(Error::Cancelled);
        }
        Ok(())
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(std::fs::read(path.join("pulse.wal"))?, wal);
    for checkpointed in [false, true] {
        stages.clear();
        let db = Database::open_with_progress(&path, Default::default(), |event| {
            stages.push(event);
            Ok(())
        })?;
        assert!(matches!(stages.first(), Some(OpenProgress::Checkpoint)));
        assert!(matches!(stages.last(), Some(OpenProgress::Finalize)));
        let mut last = (0, 0);
        let mut expected = 0;
        for stage in &stages[1..stages.len() - 1] {
            let &OpenProgress::Replay {
                bytes,
                total,
                frames,
                checkpoint,
            } = stage
            else {
                panic!("unexpected stage")
            };
            assert_eq!(checkpoint, checkpointed);
            if expected == 0 {
                assert_eq!(bytes, 0);
                expected = total;
            }
            assert_eq!(total, expected);
            assert!(bytes >= last.0 && frames >= last.1 && bytes <= total);
            last = (bytes, frames);
        }
        assert_eq!(last.0, expected);
        assert!(last.1 > 0);
        let mut login = db.login("admin", pw)?;
        if checkpointed {
            assert_eq!(last.1, 1);
            assert!(last.0 < wal.len() as u64 - 8);
            assert_eq!(
                login.run(json!({"op":"get","table":"retail.orders","id":11}))?["status"],
                "Shipped"
            );
        } else {
            assert_eq!(last.0, wal.len() as u64 - 8);
            login.checkpoint()?;
            login.sql(
                "update retail.orders set status='Shipped' where id=11",
                V::Null,
            )?;
        }
    }
    Ok(())
}

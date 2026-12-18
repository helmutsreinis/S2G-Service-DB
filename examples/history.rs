//! Compare equal numbers of durable operations with and without history caps.
use pulsedb::{Database, Error, Result};
use serde_json::{Value as V, json};
use std::time::Instant;
fn trial(bounded: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let db = Database::create(&path, &pw)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql("create table d.items(id int primary key)", V::Null)?;
    if bounded {
        s.run(json!({"op":"retain_history","max_audit":64,"max_delivered":64,"max_dead_letters":64,"max_terminal_bytes":1048576,
            "max_plans":64,"max_receipts":64,"max_events":64,"accept_expiry":true,"expire_slow":true,"expire_dead_letters":true}))?;
    }
    let mut oldest = V::Null;
    let mut newest = V::Null;
    let mut rounds = Vec::new();
    for pass in 0..2 {
        let start = Instant::now();
        for i in pass * 256..(pass + 1) * 256 {
            for op in ["insert", "delete"] {
                let seq = s.run(json!({"op":"operation_window"}))?["seq"].clone();
                let mut cmd = json!({"op":op,"table":"d.items","operation_id":format!("{op}-{i}"),"operation_seq":seq});
                if op == "insert" {
                    cmd["row"] = json!({"id":i});
                } else {
                    cmd["id"] = json!(i);
                }
                if oldest.is_null() {
                    oldest = cmd.clone();
                }
                s.run(cmd.clone())?;
                newest = cmd;
            }
        }
        let writes_ms = start.elapsed().as_millis();
        s.checkpoint()?;
        rounds.push(json!({"writes_ms":writes_ms,"checkpoint":db.write_stats()?["checkpoint"],"history":s.run(json!({"op":"history_stats"}))?}));
    }
    drop(s);
    drop(db);
    let open = Instant::now();
    let db = Database::open(&path)?;
    let open_us = open.elapsed().as_micros();
    let mut s = db.login("admin", &pw)?;
    let seq = db.stats()?["seq"].clone();
    let history = s.run(json!({"op":"history_stats"}))?;
    assert_eq!(rounds[1]["history"], history);
    assert_eq!(history["receipts"], if bounded { 64 } else { 1024 });
    s.run(newest)?;
    let retry = s.run(oldest);
    if bounded {
        assert!(matches!(retry, Err(Error::ReceiptExpired)));
    } else {
        retry?;
    }
    assert_eq!(db.stats()?["seq"], seq);
    assert_eq!(s.integrity()?["rows"], 0);
    println!(
        "{}",
        json!({"bounded":bounded,"writes":1024,"rounds":rounds,"open_us":open_us})
    );
    Ok(())
}
fn main() -> Result<()> {
    trial(false)?;
    trial(true)
}

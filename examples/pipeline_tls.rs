//! Closed-loop, single-connection comparison. First build the sibling
//! release server. Run this example with width 1 or a pipeline width 2..32.
use pulsedb::{Database, net::Client};
use serde_json::{Value, json};
use std::{env, process::Stdio, time::Instant};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

const ROWS: usize = 512;
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let width: usize = env::args().nth(1).ok_or("expected width")?.parse()?;
    if !(1..=32).contains(&width) {
        return Err("width must be 1..32".into());
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    {
        let db = Database::create(&dir, &pw)?;
        let mut s = db.login("admin", &pw)?;
        s.sql("create database d", Value::Null)?;
        s.sql(
            "create table d.t (id int primary key, tag int, body text)",
            Value::Null,
        )?;
        let rows: Vec<_> = (0..ROWS)
            .map(|id| json!({"id":id,"tag":0,"body":"x".repeat(256)}))
            .collect();
        s.run(json!({"op":"insert_many","table":"d.t","rows":rows}))?;
        s.checkpoint()?;
    }
    let exe = env::current_exe()?
        .parent()
        .and_then(|d| d.parent())
        .ok_or("missing release directory")?
        .join(format!("pulsedb{}", env::consts::EXE_SUFFIX));
    let mut child = Command::new(exe)
        .arg("serve")
        .arg(&dir)
        .env_remove("PULSE_FIXTURE_ADDR")
        .env("PULSE_GROUP_MAX", "32")
        .env("PULSE_GROUP_BYTES", "4194304")
        .env("PULSE_GROUP_WAIT_US", "0")
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = BufReader::new(child.stdout.take().ok_or("missing pipe")?)
        .lines()
        .next_line()
        .await?
        .ok_or("no server")?;
    let ready: Value = serde_json::from_str(&line)?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let mut c = Client::connect(
        ready["native"].as_str().ok_or("native")?.parse()?,
        cert,
        "admin",
        &pw,
    )
    .await?;
    for id in 0..16 {
        assert_eq!(c.get::<Value>("d.t", json!(id)).await?.unwrap()["tag"], 0);
    }
    let mut times = Vec::new();
    let start = Instant::now();
    for first in (0..ROWS).step_by(width) {
        let end = (first + width).min(ROWS);
        let begin = Instant::now();
        let change = |id: usize| json!({"op":"update","table":"d.t","id":id,"row":{"tag":id+1}});
        if width == 1 {
            assert_eq!(c.run(change(first)).await?["id"], first);
        } else {
            let commands: Vec<_> = (first..end).map(change).collect();
            let reply = c
                .run(json!({"op":"write_pipeline","commands":commands}))
                .await?;
            let items = reply.as_array().ok_or("expected pipeline reply")?;
            assert_eq!(items.len(), end - first);
            for (i, item) in items.iter().enumerate() {
                assert_eq!(item["ok"]["id"], first + i);
            }
        }
        times.push(begin.elapsed().as_micros());
    }
    let elapsed = start.elapsed();
    let stats = c.run(json!({"op":"write_stats"})).await?;
    assert_eq!(stats["writes"]["frames"], ROWS);
    assert_eq!(stats["writes"]["groups"], times.len());
    child.kill().await?;
    let db = Database::open(&dir)?;
    let mut s = db.login("admin", &pw)?;
    assert_eq!(s.integrity()?["rows"], ROWS);
    for id in 0..ROWS {
        assert_eq!(
            s.run(json!({"op":"get","table":"d.t","id":id,"select":["tag"]}))?["tag"],
            id + 1
        );
    }
    times.sort_unstable();
    println!(
        "{}",
        json!({"width":width,"verified":ROWS,"requests":times.len(),
        "elapsed_us":elapsed.as_micros(),"updates_s":ROWS as f64/elapsed.as_secs_f64(),
        "request_p99_us":times[(times.len()*99).div_ceil(100)-1],"writes":stats["writes"]})
    );
    Ok(())
}

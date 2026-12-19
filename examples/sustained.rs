//! Scheduled mixed-load TLS exercise: sustained <auto|1..32> <seconds> <writes/s>.
//! Even seconds have uniform arrivals. Odd seconds use ten bursts each.
use pulsedb::{Database, WritePipeline, net::Client};
use serde_json::{Value, json};
use std::{
    env,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

type R<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[path = "../src/bench/rss.rs"]
mod rss;
const ROWS: usize = 10000;
fn distribution(mut a: Vec<u64>) -> Value {
    a.sort_unstable();
    let at = |q: usize| a[(a.len() * q).div_ceil(100) - 1];
    json!({"samples":a.len(),"p50":at(50usize),"p95":at(95),"p99":at(99),"max":a.last()})
}
fn deadline(i: usize, rate: usize) -> Duration {
    let second = i / rate;
    let offset = (i % rate) * 1_000_000 / rate;
    Duration::from_micros(
        (second * 1_000_000
            + if second.is_multiple_of(2) {
                offset
            } else {
                offset / 100_000 * 100_000
            }) as u64,
    )
}
#[tokio::main]
async fn main() -> R<()> {
    let mode = env::args().nth(1).ok_or("auto or fixed width")?;
    let mut width = if mode == "auto" {
        WritePipeline::default()
    } else {
        WritePipeline::fixed(mode.parse()?)?
    };
    let secs = env::args().nth(2).ok_or("seconds")?.parse::<usize>()?;
    let rate = env::args().nth(3).ok_or("writes/s")?.parse::<usize>()?;
    if !(2..=600).contains(&secs) || !(10..=4000).contains(&rate) || secs * rate > 1_000_000 {
        return Err("expected 2..600 s, 10..4000 writes/s and at most one million changes".into());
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
        s.run(json!({"op":"retain_changes","max_events":64,"expire_slow":true}))?;
        for start in (0..ROWS).step_by(500) {
            let rows: Vec<_> = (start..start + 500)
                .map(|id| json!({"id":id,"tag":0,"body":"x".repeat(256)}))
                .collect();
            s.run(json!({"op":"insert_many","table":"d.t","rows":rows}))?;
        }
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
        .env("PULSE_CACHE_BYTES", "1048576")
        .env("PULSE_DIRTY_BYTES", "2097152")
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

    let addr = ready["native"].as_str().ok_or("native")?.parse()?;
    let connect = || Client::connect(addr, cert.clone(), "admin", &pw);
    let mut reader = connect().await?;
    let mut maint = connect().await?;
    let mut c = connect().await?;
    for id in 0..32 {
        assert_eq!(c.get::<Value>("d.t", json!(id)).await?.unwrap()["tag"], 0)
    }
    let (stop, rss) = rss::sample_rss(child.id().ok_or("no pid")?)?;
    let start = Instant::now() + Duration::from_millis(100);
    let reads = tokio::spawn(async move {
        let mut v = vec![];
        for t in 0..secs * 20 {
            let at = start + Duration::from_millis(t as u64 * 50);
            tokio::time::sleep_until(at.into()).await;
            let id = t * 97 % ROWS;
            assert_eq!(
                reader.get::<Value>("d.t", json!(id)).await?.unwrap()["id"],
                id
            );
            v.push(at.elapsed().as_micros() as u64)
        }
        Ok::<_, pulsedb::Error>(v)
    });
    let worker = tokio::spawn(async move {
        let mut v = vec![];
        for t in (1..secs).step_by(5) {
            tokio::time::sleep_until((start + Duration::from_secs(t as u64)).into()).await;
            let begin = Instant::now();
            maint.run(json!({"op":"checkpoint"})).await?;
            let cleanup = maint.run(json!({"op":"reclaim","apply":true})).await?;
            v.push(json!({"us":begin.elapsed().as_micros(),"retired":cleanup["retiring"]}));
        }
        Ok::<_, pulsedb::Error>(v)
    });
    let n = secs * rate;
    let mut expected = vec![0; ROWS];
    let mut scheduled = vec![];
    let mut service = vec![];
    let mut widths = [0usize; 32];
    let mut limits = [0usize; 32];
    let mut sent = 0;
    while sent < n {
        let due = start + deadline(sent, rate);
        if due > Instant::now() {
            tokio::time::sleep_until(due.into()).await
        }
        let begin = Instant::now();
        let limit = width.limit();
        // One already-due item beyond the cap signals a waiting queue.
        let ready: Vec<_> = (sent..n.min(sent + limit + usize::from(mode == "auto")))
            .take_while(|i| start + deadline(*i, rate) <= begin)
            .map(|i| json!({"op":"update","table":"d.t","id":i*37%ROWS,"row":{"tag":i+1}}))
            .collect();
        let replies = c.write_ready(&mut width, &ready).await?;
        let done = Instant::now();
        widths[replies.len() - 1] += 1;
        limits[limit - 1] += 1;
        for r in replies {
            let id = sent * 37 % ROWS;
            assert_eq!(r["ok"]["id"], id);
            expected[id] = sent + 1;
            scheduled.push((done - start - deadline(sent, rate)).as_micros() as u64);
            service.push((done - begin).as_micros() as u64);
            sent += 1;
        }
    }
    let elapsed = start.elapsed();
    let reads = reads.await??;
    let maintenance = worker.await??;
    drop(stop);
    let memory = rss.join().map_err(|_| "sampler")?;
    let stats = c.run(json!({"op":"write_stats"})).await?;
    assert_eq!(stats["writes"]["frames"], n);
    assert_eq!(stats["writes"]["groups"], widths.iter().sum::<usize>());
    child.kill().await?;
    let t = Instant::now();
    let db = Database::open(&dir)?;
    let reopen = t.elapsed();
    let mut s = db.login("admin", &pw)?;
    assert_eq!(s.integrity()?["rows"], ROWS);
    for (id, tag) in expected.iter().enumerate() {
        assert_eq!(
            s.run(json!({"op":"get","table":"d.t","id":id,"select":["tag"]}))?["tag"],
            *tag
        );
    }
    println!(
        "{}",
        json!({"mode":mode,"seconds":secs,"rate":rate,"rows":ROWS,"verified":ROWS,"updates":n,
        "elapsed_us":elapsed.as_micros(),"updates_s":n as f64/elapsed.as_secs_f64(),"scheduled_us":distribution(scheduled),
        "service_us":distribution(service),"read_us":distribution(reads),"maintenance":maintenance,
        "widths":widths,"limits":limits,"rss":memory,"writes":stats["writes"],"reopen_us":reopen.as_micros()})
    );
    Ok(())
}

use pulsedb::{Database, net::Client};
use serde_json::{Value, json};
use std::{env, process::Stdio, sync::Arc, time::Instant};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::Barrier,
};
type R<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[tokio::main]
async fn main() -> R<()> {
    let args = env::args()
        .skip(1)
        .map(|s| s.parse::<usize>())
        .collect::<Result<Vec<_>, _>>()?;
    let opt = |i: usize, d| args.get(i).copied().unwrap_or(d);
    let (n, ops, clients, writes, size) = (
        opt(0, 10000),
        opt(1, 300),
        opt(2, 1),
        opt(3, 5),
        opt(4, 256),
    );
    let (group, wait, indexed, hot) = (opt(5, 32), opt(6, 0), opt(7, 0), opt(8, 0));
    if args.len() > 9 || !(1..=128).contains(&group) || wait > 5000 || indexed > 1 || hot > 1 {
        return Err(
            "optional arguments: group 1..128, wait_us 0..5000, indexed 0/1, hot 0/1".into(),
        );
    }
    if !(1..=100000).contains(&n)
        || !(10..=100000).contains(&ops)
        || !(1..=128).contains(&clients)
        || writes > 100
        || size > 102400
        || n * size > 256_000_000
    {
        return Err("limits: 1..100000 rows, 10..100000 requests per client, 1..128 clients, 0..100 write %, payload <=102400 and total <=256MB".into());
    }
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("bench");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    {
        let db = Database::create(&dir, &pw)?;
        let mut s = db.login("admin", &pw)?;
        s.sql("create database Bench", Value::Null)?;
        s.sql(
            "create table Bench.Orders (Id bigint primary key, Status text, Payload text)",
            Value::Null,
        )?;
        if indexed == 1 {
            s.sql(
                "create index order_status on bench.orders(status)",
                Value::Null,
            )?;
            s.sql(
                "create index order_status_id on bench.orders(status,id)",
                Value::Null,
            )?;
        }
        let body = "x".repeat(size);
        let batch = (4_000_000 / (size + 128)).clamp(1, 10000);
        for id in 0..n {
            if id % batch == 0 {
                s.sql("begin", Value::Null)?;
            }
            s.run(json!({"op":"insert","table":"bench.orders","row":{"id":id,"status":"new","payload":body}}))?;
            if id % batch == batch - 1 || id == n - 1 {
                s.sql("commit", Value::Null)?;
            }
        }
    }
    let file = dir.join("pulse.wal");
    let start_bytes = file.metadata()?.len();
    let app = env::current_exe()?.with_file_name(format!("pulsedb{}", env::consts::EXE_SUFFIX));
    let startup = Instant::now();
    let mut child = Command::new(app)
        .arg("serve")
        .arg(&dir)
        .env_remove("PULSE_FIXTURE_ADDR")
        .env_remove("PULSE_GROUP_BYTES")
        .env("PULSE_GROUP_MAX", group.to_string())
        .env("PULSE_GROUP_WAIT_US", wait.to_string())
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?;
    let line = BufReader::new(child.stdout.take().ok_or("pipe")?)
        .lines()
        .next_line()
        .await?
        .ok_or("server failed")?;
    let ready: Value = serde_json::from_str(&line)?;
    let startup_ms = startup.elapsed().as_millis();
    let addr = ready["native"].as_str().ok_or("native")?.parse()?;
    let cert = std::fs::read(dir.join("server.der"))?;
    let barrier = Arc::new(Barrier::new(clients + 1));
    let keyspace = if hot == 1 { (n / 100).max(1) } else { n };
    let workload = move |client: usize, request: usize| {
        let id = (client * 173 + request * 7919) % keyspace;
        let write = (request * 37 + client * 13) % 100 < writes;
        (id, write)
    };
    let mut jobs = vec![];
    let mut observer = None;
    for i in 0..clients {
        let mut c = Client::connect(addr, cert.clone(), "admin", &pw).await?;
        let wait = barrier.clone();
        for j in 0..20 {
            c.run(json!({"op":"get","table":"bench.orders","id":j%n,"select":["status"]}))
                .await?;
        }
        jobs.push(tokio::spawn(async move {
            let mut times = Vec::with_capacity(ops);
            let mut conflicts = 0;
            let mut updates = 0;
            let mut errors = 0;
            wait.wait().await;
            for k in 0..ops {
                let (id, write) = workload(i, k);
                let q = if write {
                    json!({"op":"update","table":"bench.orders","id":id,
                        "row":{"status":format!("{i}-{k}")}})
                } else {
                    json!({"op":"get","table":"bench.orders","id":id,"select":["status"]})
                };
                let start = Instant::now();
                match c.run(q).await {
                    Ok(v) if !v.is_null() => {
                        times.push(start.elapsed().as_micros());
                        updates += usize::from(write);
                    }
                    Err(pulsedb::Error::Conflict) => conflicts += 1,
                    _ => errors += 1,
                }
            }
            (times, conflicts, updates, errors, (i == 0).then_some(c))
        }));
    }
    let start = Instant::now();
    barrier.wait().await;
    let mut times = vec![];
    let mut conflicts = 0;
    let mut updates = 0;
    let mut errors = 0;
    for j in jobs {
        let (t, c, u, e, client) = j.await?;
        if client.is_some() {
            observer = client;
        }
        times.extend(t);
        conflicts += c;
        updates += u;
        errors += e;
    }
    let seconds = start.elapsed().as_secs_f64();
    let profile = observer
        .ok_or("no client")?
        .run(json!({"op":"write_stats"}))
        .await?;
    assert_eq!(profile["writes"]["frames"], updates);
    times.sort_unstable();
    let p = |pct: usize| {
        times
            .get((times.len() * pct).div_ceil(100).saturating_sub(1))
            .copied()
    };
    child.kill().await?;
    let bytes = file.metadata()?.len() - start_bytes;
    let restart = Instant::now();
    let db = Database::open(&dir)?;
    let recovery_ms = restart.elapsed().as_millis();
    assert_eq!(db.stats()?["rows"], n);
    assert_eq!(db.stats()?["events"], n + updates);
    assert_eq!(profile["writes"]["bytes"], bytes);
    let mut verify = db.login("admin", &pw)?;
    assert_eq!(verify.integrity()?["rows"], n);
    // Verify every changed key against the set of possible last writers.
    // Order within each connection is fixed, order across clients can vary.
    let mut last =
        std::collections::BTreeMap::<usize, std::collections::BTreeMap<usize, usize>>::new();
    for i in 0..clients {
        for k in 0..ops {
            let (id, write) = workload(i, k);
            if write {
                last.entry(id).or_default().insert(i, k);
            }
        }
    }
    for (id, possible) in last {
        let row =
            verify.run(json!({"op":"get","table":"bench.orders","id":id,"select":["status"]}))?;
        assert!(
            possible
                .iter()
                .any(|(i, k)| row["status"] == format!("{i}-{k}"))
        );
    }
    println!(
        "{}",
        json!({
            "group":group,"wait_us":wait,"indexed":indexed,"hot":hot,
            "profile":profile["writes"],"rows":n,"payload":size,"clients":clients,
            "write_pct":writes,"requests":ops*clients,"completed":times.len(),
            "committed_updates":updates,"conflicts":conflicts,"errors":errors,
            "elapsed_s":seconds,"ops_s":times.len() as f64/seconds,
            "p50_us":p(50),"p95_us":p(95),"p99_us":p(99),"wal_growth":bytes,
            "startup_ms":startup_ms,"replay_ms":recovery_ms
        })
    );
    if errors > 0 || conflicts > 0 || times.len() != clients * ops {
        return Err("request errors".into());
    }
    Ok(())
}

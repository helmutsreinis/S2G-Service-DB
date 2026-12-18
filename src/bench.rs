use pulsedb::{Database, net::Client};
use serde_json::{Value, json};
use std::{
    env,
    process::Stdio,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::Barrier,
};
type R<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

// Sample only the child server, never the load generator. Disconnecting the
// control channel on error also stops the sampler.
fn sample_rss(pid: u32) -> R<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<Value>)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new()?;
    let pid = Pid::from_u32(pid);
    let mut read = move || {
        let _ = system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        system.process(pid).map(|p| p.memory()).filter(|v| *v > 0)
    };
    let initial = read().ok_or("server memory unavailable")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let task = std::thread::spawn(move || {
        let mut peak = initial;
        let mut samples = 1u64;
        loop {
            let stop = rx.recv_timeout(Duration::from_millis(10));
            let current = read();
            if let Some(bytes) = current {
                peak = peak.max(bytes);
                samples += 1;
            }
            if !matches!(stop, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                return json!({"initial":initial,"peak":peak,"last":current,"samples":samples});
            }
        }
    });
    Ok((tx, task))
}

// Each request has a permanent position on a shared timeline. A connection
// falling behind never moves later deadlines or drops scheduled requests.
fn slot(ordinal: usize, rate: usize) -> Duration {
    Duration::from_nanos(ordinal as u64 * 1_000_000_000 / rate as u64)
}
async fn wait_until(due: Instant) {
    if due > Instant::now() {
        tokio::time::sleep_until(due.into()).await;
    }
}
fn percentile(sorted: &[u64], per_mille: usize) -> Option<u64> {
    let rank = (sorted.len() * per_mille).div_ceil(1000);
    sorted.get(rank.saturating_sub(1)).copied()
}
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
    let (rate, checkpoint) = (opt(9, 0), opt(10, 0));
    let reader = opt(11, 0);
    if args.len() > 12
        || !(1..=128).contains(&group)
        || wait > 5000
        || indexed > 1
        || hot > 1
        || rate > 1_000_000
        || checkpoint > 1
        || reader > 1
    {
        return Err(
            "optional arguments: group 1..128, wait_us 0..5000, indexed 0/1, hot 0/1, requests/s 0..1000000, midpoint checkpoint 0/1, pinned reader 0/1".into(),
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
    let count = ops * clients;
    if rate > 0 && (count > 1_000_000 || count > 120 * rate) {
        return Err("paced runs allow at most 1M scheduled requests and 120 s of arrivals".into());
    }
    if checkpoint == 1 && rate == 0 || clients + checkpoint + reader > 128 {
        return Err(
            "checkpoints require a rate. Reserve one socket per checkpoint and reader".into(),
        );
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
    let clock = Arc::new(OnceLock::new());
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
        let epoch = clock.clone();
        for j in 0..20 {
            c.run(json!({"op":"get","table":"bench.orders","id":j%n,"select":["status"]}))
                .await?;
        }
        jobs.push(tokio::spawn(async move {
            let mut times = Vec::with_capacity(ops);
            let mut scheduled = Vec::new();
            let mut delays = Vec::new();
            if rate > 0 {
                scheduled.reserve(ops);
                delays.reserve(ops);
            }
            let mut conflicts = 0;
            let mut updates = 0;
            let mut errors = 0;
            wait.wait().await;
            let origin = *epoch.get_or_init(Instant::now);
            for k in 0..ops {
                let (id, write) = workload(i, k);
                let q = if write {
                    json!({"op":"update","table":"bench.orders","id":id,
                        "row":{"status":format!("{i}-{k}")}})
                } else {
                    json!({"op":"get","table":"bench.orders","id":id,"select":["status"]})
                };
                let due = if rate > 0 {
                    let due = origin + slot(k * clients + i, rate);
                    wait_until(due).await;
                    Some(due)
                } else {
                    None
                };
                let start = Instant::now();
                match c.run(q).await {
                    Ok(v) if !v.is_null() => {
                        let end = Instant::now();
                        times.push((end - start).as_micros() as u64);
                        if let Some(due) = due {
                            scheduled.push((end - due).as_micros() as u64);
                            delays.push((start - due).as_micros() as u64);
                        }
                        updates += usize::from(write);
                    }
                    Err(pulsedb::Error::Conflict) => conflicts += 1,
                    _ => errors += 1,
                }
            }
            (
                times,
                scheduled,
                delays,
                conflicts,
                updates,
                errors,
                (i == 0).then_some(c),
            )
        }));
    }
    let read = json!({"op":"get","table":"bench.orders","id":0,"select":["status"]});
    let mut pinned = if reader == 1 {
        let mut c = Client::connect(addr, cert.clone(), "admin", &pw).await?;
        c.sql("begin", Value::Null).await?;
        assert_eq!(c.run(read.clone()).await?["status"], "new");
        Some(c)
    } else {
        None
    };
    let check_client = if checkpoint == 1 {
        Some(Client::connect(addr, cert, "admin", &pw).await?)
    } else {
        None
    };
    let monitor = if env::var("PULSE_BENCH_RSS").as_deref() == Ok("1") {
        Some(sample_rss(child.id().ok_or("missing server PID")?)?)
    } else {
        None
    };
    barrier.wait().await;
    let start = *clock.get_or_init(Instant::now);
    let checkpoint_task = check_client.map(|mut c| tokio::spawn(async move {
        wait_until(start + slot(count/2, rate)).await;
        let begin = Instant::now();
        let result = c.run(json!({"op":"checkpoint"})).await?;
        Ok::<_, pulsedb::Error>(json!({"seq":result["seq"], "started_us":(begin-start).as_micros(),"elapsed_us":begin.elapsed().as_micros()}))
    }));
    let mut times = vec![];
    let mut scheduled = vec![];
    let mut delays = vec![];
    let mut conflicts = 0;
    let mut updates = 0;
    let mut errors = 0;
    for j in jobs {
        let (t, s, d, c, u, e, client) = j.await?;
        if client.is_some() {
            observer = client;
        }
        times.extend(t);
        scheduled.extend(s);
        delays.extend(d);
        conflicts += c;
        updates += u;
        errors += e;
    }
    let seconds = start.elapsed().as_secs_f64();
    let checkpoint_result = match checkpoint_task {
        Some(task) => Some(task.await??),
        None => None,
    };
    let profile = observer
        .ok_or("no client")?
        .run(json!({"op":"write_stats"}))
        .await?;
    let rss = if let Some((stop, handle)) = monitor {
        stop.send(())?;
        Some(handle.join().map_err(|_| "memory sampler failed")?)
    } else {
        None
    };
    if let Some(c) = pinned.as_mut() {
        assert_eq!(c.run(read.clone()).await?["status"], "new");
        c.sql("rollback", Value::Null).await?;
        if writes > 0 {
            assert_ne!(c.run(read).await?["status"], "new");
        }
    }
    assert_eq!(profile["writes"]["frames"], updates);
    times.sort_unstable();
    scheduled.sort_unstable();
    delays.sort_unstable();
    child.kill().await?;
    let mut bytes = file.metadata()?.len() - start_bytes;
    let mut segments = 0;
    let mut segment_bytes = 0;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path != file && path.extension().is_some_and(|ext| ext == "wal") {
            // Exclude the eight-byte file header from the committed frame count.
            bytes += entry.metadata()?.len().checked_sub(8).ok_or("short WAL")?;
            segments += 1;
        }
        if path.extension().is_some_and(|ext| ext == "seg") {
            segment_bytes += entry.metadata()?.len();
        }
    }
    assert_eq!(segments, checkpoint);
    let restart = Instant::now();
    let db = Database::open(&dir)?;
    let recovery_ms = restart.elapsed().as_millis();
    assert_eq!(db.stats()?["rows"], n);
    assert_eq!(db.stats()?["events"], n + updates);
    // A concurrent checkpoint copies frames committed after its snapshot.
    // They remain in the previous generation as well.
    let copied = profile["checkpoint"]["copied_bytes"].as_u64().unwrap_or(0);
    assert_eq!(
        profile["writes"]["bytes"].as_u64().ok_or("write bytes")? + copied,
        bytes
    );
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
            "p50_us":percentile(&times,500),"p95_us":percentile(&times,950),
            "p99_us":percentile(&times,990),"p999_us":percentile(&times,999),
            "offered_ops_s":rate, "scheduled_p50_us":percentile(&scheduled,500),
            "scheduled_p95_us":percentile(&scheduled,950),"scheduled_p99_us":percentile(&scheduled,990),
            "scheduled_p999_us":percentile(&scheduled,999), "dispatch_p99_us":percentile(&delays,990),
            "peak_queue":profile["peak_queue"],"checkpoint":checkpoint_result,
            "checkpoint_stats":profile["checkpoint"],"rss_bytes":rss,"pinned_reader":reader,
            "snapshots":profile["snapshots"],
            "segment_bytes":segment_bytes,"wal_growth":bytes,
            "startup_ms":startup_ms,"replay_ms":recovery_ms
        })
    );
    if errors > 0 || conflicts > 0 || times.len() != clients * ops {
        return Err("request errors".into());
    }
    Ok(())
}

#[test]
fn scheduled_deadlines_and_tail_ranks() {
    assert_eq!(slot(1, 3), Duration::from_nanos(333_333_333));
    assert_eq!(slot(3, 3), Duration::from_secs(1));
    assert_eq!(slot(1_000_000, 10_000), Duration::from_secs(100));
    let samples = (1..=1200).collect::<Vec<_>>();
    assert_eq!(percentile(&samples, 990), Some(1188));
    assert_eq!(percentile(&samples, 999), Some(1199));
    assert_eq!(percentile(&[], 999), None);
}

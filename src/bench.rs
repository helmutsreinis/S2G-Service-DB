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
    let mut jobs = vec![];
    for i in 0..clients {
        let mut c = Client::connect(addr, cert.clone(), "admin", &pw).await?;
        let wait = barrier.clone();
        for j in 0..20 {
            c.run(json!({"op":"get","table":"bench.orders","id":j%n,"select":["status"]}))
                .await?;
        }
        jobs.push(tokio::spawn(async move{
 let mut times=vec![];let mut conflicts=0;let mut updates=0;let mut errors=0;
 wait.wait().await;
 for k in 0..ops{
 let id=(i*173+k*7919)%n;let write=(k*37+i*13)%100<writes;
 let q=if write{json!({"op":"update","table":"bench.orders","id":id,"row":{"status":format!("{i}-{k}")}})}else{json!({"op":"get","table":"bench.orders","id":id,"select":["status"]})};
 let start=Instant::now();match c.run(q).await{
 Ok(v)if !v.is_null()=>{times.push(start.elapsed().as_micros());updates+=usize::from(write)},
 Err(pulsedb::Error::Conflict)=>conflicts+=1,_=>errors+=1}
 }(times,conflicts,updates,errors)
 }));
    }
    let start = Instant::now();
    barrier.wait().await;
    let mut times = vec![];
    let mut conflicts = 0;
    let mut updates = 0;
    let mut errors = 0;
    for j in jobs {
        let (t, c, u, e) = j.await?;
        times.extend(t);
        conflicts += c;
        updates += u;
        errors += e;
    }
    let seconds = start.elapsed().as_secs_f64();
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
    println!(
        "{}",
        json!({"rows":n,"payload":size,"clients":clients,"write_pct":writes,"requests":ops*clients,"completed":times.len(),"committed_updates":updates,"conflicts":conflicts,"errors":errors,"elapsed_s":seconds,"ops_s":times.len() as f64/seconds,"p50_us":p(50),"p95_us":p(95),"p99_us":p(99),"wal_growth":bytes,"startup_ms":startup_ms,"replay_ms":recovery_ms})
    );
    if errors > 0 {
        return Err("request errors".into());
    }
    Ok(())
}

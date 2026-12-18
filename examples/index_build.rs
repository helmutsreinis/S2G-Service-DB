//! Build a secondary index after loading the table. Use a new process to
//! isolate build memory from ingest and a fresh cache for every read pattern.
use pulsedb::{Database, PageOptions};
use serde_json::{Value as V, json};
use std::{env, path::Path, process::Command, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const OPTIONS: PageOptions = PageOptions {
    cache_bytes: 4 << 20,
    dirty_bytes: 4 << 20,
};
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Repeat,
    Common,
    Varied,
}
const BASE: usize = 1_000_000;
fn sku(n: usize, width: usize, shape: Shape) -> String {
    if shape == Shape::Common {
        return format!("{}{:07}", "s".repeat(width - 7), n * 7919 % 1_000_003);
    }
    if shape == Shape::Varied {
        let mut x = n as u64 + 23456;
        let mut s = format!("{:07}", n * 7919 % 1_000_003);
        for _ in 7..width {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            s.push((b'A' + (x % 26) as u8) as char);
        }
        return s;
    }
    // A permutation of seven-digit IDs puts entries out of row order.
    format!("{:07}{}", n * 7919 % 1_000_003, "s".repeat(width - 7))
}
fn proc_number(path: &str, key: &str) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|s| s.strip_prefix(key))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
fn rss() -> Option<u64> {
    proc_number("/proc/self/status", "VmRSS:")
}
fn peak() -> Option<u64> {
    proc_number("/proc/self/status", "VmHWM:")
}

// Start private builds on the same committed snapshot, verify their results,
// then roll them all back. Hold the finished indexes until every worker returns.
fn pressure(
    db: Database,
    pw: &str,
    rows: usize,
    width: usize,
    shape: Shape,
    clients: usize,
) -> Result<()> {
    use std::{sync::Barrier, thread, time::Duration};
    let mut sessions = Vec::new();
    for _ in 0..clients {
        let mut s = db.login("admin", pw)?;
        s.sql("begin", V::Null)?;
        sessions.push(s);
    }
    let barrier = Barrier::new(clients + 1);
    let (mut samples, mut high) = (0, 0);
    let (mut results, elapsed, before) = thread::scope(|scope| {
        let jobs = sessions
            .into_iter()
            .map(|mut s| {
                let start = &barrier;
                scope.spawn(move || {
                    start.wait();
                    let now = Instant::now();
                    s.sql("create index ix on d.items(sku)", V::Null).unwrap();
                    let us = now.elapsed().as_micros();
                    assert_eq!(
                        s.sql(
                            "select id from d.items where sku=@v",
                            json!({"v":sku(3,width, shape)})
                        )
                        .unwrap(),
                        json!([{"id":BASE+3}])
                    );
                    (s, us)
                })
            })
            .collect::<Vec<_>>();
        let before = rss();
        let start = Instant::now();
        barrier.wait();
        while jobs.iter().any(|j| !j.is_finished()) {
            if let Some(kib) = rss() {
                high = high.max(kib);
                samples += 1;
            }
            thread::sleep(Duration::from_millis(2));
        }
        let elapsed = start.elapsed().as_micros();
        (
            jobs.into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>(),
            elapsed,
            before,
        )
    });
    let stats = db.page_stats()?;
    let times = results.iter().map(|(_, us)| *us).collect::<Vec<_>>();
    for (s, _) in &mut results {
        s.sql("rollback", V::Null)?;
    }
    assert_eq!(db.page_stats()?["index_build"]["scratch_bytes"], 0);
    assert_eq!(stats["index_memberships"], 0);
    println!(
        "{}",
        json!({"clients":clients,"rows":rows,"width":width,"varied":shape == Shape::Varied,"rss_before_kib":before,
        "max_sample_kib":(samples>0).then_some(high),"samples":samples,"build_us":times,
        "wall_us":elapsed,"pages":stats,"rolled_back":clients})
    );
    Ok(())
}

fn bench(
    path: &Path,
    rows: usize,
    width: usize,
    pw: &str,
    shape: Shape,
    clients: usize,
) -> Result<()> {
    let db = Database::open_with_pages(path, OPTIONS)?;
    if clients > 0 {
        return pressure(db, pw, rows, width, shape, clients);
    }
    let mut s = db.login("admin", pw)?;
    let before = rss();
    let start = Instant::now();
    s.sql("create index ix on d.items(sku)", V::Null)?;
    let build_us = start.elapsed().as_micros();
    let built = json!({"rss_before_kib":before,"rss_kib":rss(),"peak_kib":peak(),"build_us":build_us,"pages":db.page_stats()?});
    assert_eq!(
        s.sql(
            "select id from d.items where sku=@v",
            json!({"v":sku(3,width, shape)})
        )?,
        json!([{"id":BASE+3}])
    );
    drop(s);
    drop(db);
    let start = Instant::now();
    let db = Database::open_with_pages(path, OPTIONS)?;
    let replay_us = start.elapsed().as_micros();
    let replay_pages = db.page_stats()?;
    let mut s = db.login("admin", pw)?;
    assert_eq!(
        s.sql(
            "select id from d.items where sku=@v",
            json!({"v":sku(4,width, shape)})
        )?,
        json!([{"id":BASE+4}])
    );
    let start = Instant::now();
    s.checkpoint()?;
    let cp_us = start.elapsed().as_micros();
    let cp = db.write_stats()?["checkpoint"].clone();
    drop(s);
    drop(db);
    let mut queries = vec![];
    for (select, skew) in [("id", false), ("id,tag", false), ("id,tag", true)] {
        let db = Database::inspect_with_pages(path, OPTIONS)?;
        let mut s = db.login("admin", pw)?;
        let sql = format!("select {select} from d.items where sku=@v");
        let explain = s.sql(&format!("explain {sql}"), json!({"v":sku(0,width, shape)}))?;
        assert_eq!(explain["access"], "sku");
        let mut nanos = Vec::new();
        for n in 0..4096 {
            let k = (n * 3571) % if skew && n % 10 != 0 { 128 } else { rows };
            let params = json!({"v":sku(k,width, shape)});
            let start = Instant::now();
            let got = s.sql(&sql, params)?;
            nanos.push(start.elapsed().as_nanos());
            let expected = if select == "id" {
                json!([{"id":BASE+k}])
            } else {
                json!([{"id":BASE+k,"tag":k%16}])
            };
            assert_eq!(got, expected);
        }
        nanos.sort_unstable();
        let pct = |p: usize| nanos[(nanos.len() * p).div_ceil(100) - 1];
        queries.push(json!({"select":select,"skew":skew,"plan":explain,"count":nanos.len(),"total_us":nanos.iter().sum::<u128>()/1000,
            "p50_ns":pct(50),"p95_ns":pct(95),"p99_ns":pct(99),"pages":db.page_stats()?}));
    }
    let db = Database::inspect_with_pages(path, OPTIONS)?;
    assert_eq!(db.login("admin", pw)?.integrity()?["rows"], rows);
    println!(
        "{}",
        json!({"rows":rows,"width":width,"limit_bytes":proc_number("/proc/self/limits","Max address space"),
        "varied":shape == Shape::Varied,"common":shape == Shape::Common,"built":built,"replay_pages":replay_pages,"replay_us":replay_us,"cp_us":cp_us,"checkpoint":cp,"queries":queries,"verified":rows,"peak_kib":peak()})
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let rows = args
        .next()
        .map(|n| n.to_string_lossy().parse::<usize>())
        .transpose()?
        .unwrap_or(65536);
    let width = args
        .next()
        .map(|n| n.to_string_lossy().parse::<usize>())
        .transpose()?
        .unwrap_or(16);
    assert!((1024..=300000).contains(&rows) && (8..=1024).contains(&width));
    let clients = args
        .next()
        .map(|n| n.to_string_lossy().parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    let shape = match args.next().as_deref().and_then(|v| v.to_str()) {
        None | Some("repeat") => Shape::Repeat,
        Some("varied") => Shape::Varied,
        Some("common") => Shape::Common,
        _ => return Err("use repeat, common or varied".into()),
    };
    assert!(clients <= 16);
    if let Some(path) = args.next() {
        return bench(
            Path::new(&path),
            rows,
            width,
            &env::var("BENCH_SECRET")?,
            shape,
            clients,
        );
    }
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let db = Database::create_with_pages(&path, &pw, OPTIONS)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.items(id int primary key,sku text,tag int,body text)",
        V::Null,
    )?;
    s.run(json!({"op":"retain_changes","max_events":1024,"expire_slow":true}))?;
    let body = "p".repeat(512);
    for n in 0..rows {
        if n % 256 == 0 {
            s.sql("begin", V::Null)?;
        }
        s.run(json!({"op":"insert","table":"d.items","row":{"id":BASE+n,"sku":sku(n,width, shape),"tag":n%16,"body":body}}))?;
        if n % 256 == 255 || n + 1 == rows {
            s.sql("commit", V::Null)?;
        }
        if n % 16384 == 16383 || n + 1 == rows {
            s.checkpoint()?;
        }
    }
    drop(s);
    drop(db);
    let status = Command::new(env::current_exe()?)
        .arg(rows.to_string())
        .arg(width.to_string())
        .arg(clients.to_string())
        .arg(if shape == Shape::Common {
            "common"
        } else if shape == Shape::Varied {
            "varied"
        } else {
            "repeat"
        })
        .arg(&path)
        .env("BENCH_SECRET", pw)
        .status()?;
    if !status.success() {
        return Err("build child failed".into());
    }
    Ok(())
}

//! Compare the same indexed workload across storage formats. Each reopen
//! runs in a fresh child so the ingest allocator cannot inflate its RSS.
use pulsedb::{Database, PageOptions};
use serde_json::{Value as V, json};
use std::{env, process::Command, time::Instant};
type R<T> = Result<T, Box<dyn std::error::Error>>;
const ROWS: usize = 65536;
const OPTIONS: PageOptions = PageOptions {
    cache_bytes: 4 << 20,
    dirty_bytes: 8 << 20,
};

fn kib(key: &str) -> Option<usize> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find(|line| line.starts_with(key))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}
fn main() -> R<()> {
    let mut args = env::args_os().skip(1);
    if let Some(path) = args.next() {
        let start = Instant::now();
        let db = Database::inspect_with_pages(&path, OPTIONS)?;
        let open_us = start.elapsed().as_micros();
        let rss = kib("VmRSS:");
        let peak = kib("VmHWM:");
        let mut s = db.login("admin", &env::var("BENCH_SECRET")?)?;
        let initial = db.page_stats()?;
        let start = Instant::now();
        for n in 0..1024 {
            let id = (n * 7919) % ROWS;
            let v = s.sql(
                "select id from d.items where sku=@v",
                json!({"v":format!("item-{id:08}")}),
            )?;
            assert_eq!(v, json!([{"id":id}]));
        }
        let lookup_us = start.elapsed().as_micros();
        let rows = s.sql("select count(*) as n from d.items where tag=1", V::Null)?;
        assert_eq!(rows, json!([{"n":64}]));
        assert_eq!(s.integrity()?["rows"], ROWS);
        println!(
            "{}",
            json!({"open_us":open_us,"open_rss_kib":rss,"open_peak_kib":peak,"lookup_us":lookup_us,"initial":initial,"verified":ROWS})
        );
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("store");
    let pw = hex::encode(rand::random::<[u8; 32]>());
    let db = Database::create_with_pages(&path, &pw, OPTIONS)?;
    let mut s = db.login("admin", &pw)?;
    s.sql("create database d", V::Null)?;
    s.sql(
        "create table d.items (id int primary key,sku text unique,tag int,body text)",
        V::Null,
    )?;
    s.sql("create index ix on d.items(tag)", V::Null)?;
    s.run(json!({"op":"retain_changes","max_events":1024,"expire_slow":true}))?;
    let data = "p".repeat(512);
    for id in 0..ROWS {
        if id % 512 == 0 {
            s.sql("begin", V::Null)?;
        }
        s.run(json!({"op":"insert","table":"d.items","row":{"id":id,"sku":format!("item-{id:08}"),"tag":0,"body":data}}))?;
        if id % 512 == 511 {
            s.sql("commit", V::Null)?;
        }
    }
    let mut rounds = vec![];
    for pass in 0..4 {
        if pass > 0 {
            s.sql("begin", V::Null)?;
            for id in 20000..20064 {
                s.run(json!({"op":"update","table":"d.items","id":id,"row":{"tag":pass%2}}))?;
            }
            s.sql("commit", V::Null)?;
        }
        let start = Instant::now();
        s.checkpoint()?;
        rounds.push(json!({"wall_us":start.elapsed().as_micros(),"checkpoint":db.write_stats()?["checkpoint"]}));
    }
    drop(s);
    drop(db);
    let status = Command::new(env::current_exe()?)
        .arg(&path)
        .env("BENCH_SECRET", pw)
        .output()?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr).to_string().into());
    }
    let mut result: V = serde_json::from_slice(&status.stdout)?;
    result["rounds"] = json!(rounds);
    println!("{result}");
    Ok(())
}

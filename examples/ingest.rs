//! Offline, synthetic comparison. Includes command construction and durable commits.
use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
use std::time::Instant;

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pw = "synthetic benchmark only";
    let db = Database::create(dir.path().join("store"), pw)?;
    let mut s = db.login("admin", pw)?;
    s.sql("create database d", V::Null)?;
    const N: usize = 32768;
    for (id, batch, compact, update) in [
        ("object", 128, false, false),
        ("compact", 128, true, false),
        ("object_big", 1024, false, false),
        ("compact_big", 1024, true, false),
        ("load", 4096, true, false),
        ("load", 4096, true, true),
    ] {
        let table = format!("d.{id}");
        if !update {
            s.sql(
                &format!(
                    "create table {table}(id int primary key,sku text unique,qty int,details text)"
                ),
                V::Null,
            )?;
        }
        let start = Instant::now();
        for first in (0..N).step_by(batch) {
            let rows: Vec<_> = (first..first + batch)
                .map(|i| {
                    let sku = format!("sku-{i}");
                    let qty = i + usize::from(update);
                    if compact {
                        json!([i, sku, qty, "synthetic row"])
                    } else {
                        json!({"id":i,"sku":sku,"qty":qty,"details":"synthetic row"})
                    }
                })
                .collect();
            let mut q = if compact {
                json!({"op":"bulk_insert","table":table,"columns":["id","sku","qty","details"],"upsert":update})
            } else {
                json!({"op":"insert_many","table":table})
            };
            q["rows"] = V::Array(rows);
            let result = s.run(q)?;
            if compact {
                assert_eq!(result[if update { "updated" } else { "inserted" }], batch)
            }
        }
        let seconds = start.elapsed().as_secs_f64();
        println!(
            "{id} batch {batch} upsert={update}: {:.0} rows/s ({seconds:.3}s)",
            N as f64 / seconds
        );
    }
    let sql = "select id,sku,qty from d.load where sku=@sku and qty>=@min";
    s.prepare("lookup", sql)?;
    for prepared in [false, true, false, true] {
        let start = Instant::now();
        for i in 0..20000 {
            let k = (i * 17) % N;
            let args = json!({"sku":format!("sku-{k}"),"min":0});
            let value = if prepared {
                s.execute_prepared("lookup", args)?
            } else {
                s.sql(sql, args)?
            };
            assert_eq!(value[0]["qty"], k + 1);
        }
        println!(
            "prepared={prepared} {:.2} us/read",
            start.elapsed().as_secs_f64() * 50.
        );
    }
    println!("{}", s.run(json!({"op":"prepared_stats","name":"lookup"}))?);
    let start = Instant::now();
    s.sql("begin", V::Null)?;
    s.sql("alter table d.load alter column qty type bigint", V::Null)?;
    s.sql("alter table d.load add check(qty>0)", V::Null)?;
    s.sql("commit", V::Null)?;
    println!(
        "validate and commit {} rows {:.2} ms",
        N,
        start.elapsed().as_secs_f64() * 1000.
    );
    s.checkpoint()?;
    for size in [64, 512, 1000] {
        let start = Instant::now();
        s.sql("begin", V::Null)?;
        let mut q =
            json!({"op":"stream_page","sql":"select id,qty from d.load","page":{"size":size}});
        let mut count = 0;
        let mut pages = 0;
        loop {
            let page = s.run(q.clone())?;
            let rows = page["rows"].as_array().unwrap();
            for row in rows {
                assert_eq!(
                    row["qty"].as_u64().unwrap(),
                    row["id"].as_u64().unwrap() + 1
                );
            }
            count += rows.len();
            pages += 1;
            if page["next"].is_null() {
                break;
            }
            q["page"]["cursor"] = page["next"].clone();
        }
        s.sql("rollback", V::Null)?;
        assert_eq!(count, N);
        println!(
            "stream size={size} pages={pages} {:.0} rows/s",
            N as f64 / start.elapsed().as_secs_f64()
        );
    }
    assert_eq!(s.integrity()?["rows"], 5 * N);
    Ok(())
}

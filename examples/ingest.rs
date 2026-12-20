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
    assert_eq!(s.integrity()?["rows"], 5 * N);
    Ok(())
}

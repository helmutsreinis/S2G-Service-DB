//! Compare equivalent SELECTs before and after creating a secondary index.
use pulsedb::{Database, Result};
use serde_json::{Value as V, json};
use std::time::Instant;

fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::create(dir.path().join("store"), "synthetic benchmark only")?;
    let mut s = db.login("admin", "synthetic benchmark only")?;
    s.sql("create database bench", V::Null)?;
    s.sql(
        "create table bench.samples(id int primary key, sensor int, reading int)",
        V::Null,
    )?;
    for batch in 0..32 {
        let rows: Vec<_> = (0..512)
            .map(|i| {
                let id = batch * 512 + i;
                json!({"id":id,"sensor":id%2048,"reading":id%100})
            })
            .collect();
        s.run(json!({"op":"insert_many","table":"bench.samples","rows":rows}))?;
    }
    let sql =
        "select id,reading from bench.samples where sensor in (7,203,7,1001,1999,null) order by id";
    let mut baseline = V::Null;
    for indexed in [false, true] {
        if indexed {
            s.sql("create index sensor_key on bench.samples(sensor)", V::Null)?;
        }
        s.checkpoint()?;
        let plan = s.sql(&format!("explain {sql}"), V::Null)?;
        assert_eq!(plan["access"], if indexed { "sensor" } else { "scan" });
        let warm = s.sql(sql, V::Null)?;
        assert_eq!(warm.as_array().unwrap().len(), 32);
        if indexed {
            assert_eq!(warm, baseline);
        } else {
            baseline = warm;
        }
        let mut times = vec![];
        for _ in 0..60 {
            let start = Instant::now();
            let rows = s.sql(sql, V::Null)?;
            times.push(start.elapsed().as_micros() as u64);
            assert_eq!(rows, baseline);
        }
        times.sort_unstable();
        println!(
            "{}",
            json!({"input":16384,"iterations":60,"matches":32,"plan":plan,"p50_us":times[29],"p95_us":times[56]})
        );
    }
    Ok(())
}

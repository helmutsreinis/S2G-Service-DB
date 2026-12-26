//! Run with cargo run --release --example analytics
use pulsedb::Database;
use serde_json::{Value as V, json};
use std::{sync::Barrier, time::Instant};
fn main() {
    let dir = tempfile::tempdir().unwrap();
    let pw = "synthetic analytics test only";
    let db = Database::create(dir.path().join("store"), pw).unwrap();
    let mut s = db.login("admin", pw).unwrap();
    s.sql("create database bench", V::Null).unwrap();
    s.sql("create table bench.items(id int primary key, category int, qty int, price int, active boolean)",V::Null).unwrap();
    for base in (0..32768).step_by(512) {
        let rows = (base..base + 512)
            .map(|id| json!([id, id % 16, (id / 16) % 32, 100 + id % 256, id % 4 != 0]))
            .collect::<Vec<_>>();
        s.sql(
            "bulk insert into bench.items(id,category,qty,price,active) values @rows",
            json!({"rows":rows}),
        )
        .unwrap();
    }
    s.checkpoint().unwrap();
    let sql = include_str!("../benchmarks/analytics.sql")
        .lines()
        .collect::<Vec<_>>();
    let mut expected = vec![];
    for q in &sql {
        let now = Instant::now();
        let result = s.sql(q, V::Null).unwrap();
        println!("first {} {}", now.elapsed().as_micros(), result);
        expected.push(result);
        println!(
            "column {}",
            s.sql(&format!("explain analyze {q}"), V::Null).unwrap()["column_scan"]
        );
    }
    for clients in [1, 4, 8, 16] {
        let gate = Barrier::new(clients + 1);
        let mut sessions = (0..clients)
            .map(|_| db.login("admin", pw).unwrap())
            .collect::<Vec<_>>();
        for session in &mut sessions {
            for q in &sql {
                session.sql(q, V::Null).unwrap();
            }
        }
        let start = std::sync::OnceLock::new();
        std::thread::scope(|scope| {
            let threads = sessions
                .iter_mut()
                .enumerate()
                .map(|(lane, session)| {
                    let (gate, sql, expected, start) = (&gate, &sql, &expected, &start);
                    scope.spawn(move || {
                        let mut samples = Vec::new();
                        gate.wait();
                        start.get_or_init(Instant::now);
                        for i in 0..150 {
                            let k = (lane + i) % sql.len();
                            let now = Instant::now();
                            let result = session.sql(sql[k], V::Null).unwrap();
                            samples.push((k, now.elapsed().as_micros()));
                            assert_eq!(result, expected[k]);
                        }
                        samples
                    })
                })
                .collect::<Vec<_>>();
            gate.wait();
            let now = start.get_or_init(Instant::now);
            let samples = threads
                .into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect::<Vec<_>>();
            println!(
                "run {clients} {} {}",
                now.elapsed().as_micros(),
                json!(samples)
            );
        });
    }
}

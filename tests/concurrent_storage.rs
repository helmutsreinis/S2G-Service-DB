//! Keep this harness compatible with the PC17 baseline for paired runs.
use pulsedb::{Database, MemoryGroup, Result, RowLayout, Session, StorageProfile};
use serde_json::{Value as V, json};
use std::sync::Barrier;
use std::time::Instant;

const PW: &str = "isolated fixture only";

fn summary(mut times: Vec<u64>) -> V {
    times.sort_unstable();
    let percentile = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
    json!({"samples":times.len(),"p50":percentile(50),"p95":percentile(95),"p99":percentile(99),"max":times.last()})
}

fn write(s: &mut Session, lane: usize, round: usize, gate: &Barrier) -> Result<Vec<u64>> {
    gate.wait();
    let mut times = vec![];
    for step in 0..12 {
        let n = round * 12 + step + 1;
        let id = 2 * ((n - 1) % 24) + lane;
        let start = Instant::now();
        if step == 0 {
            s.sql(
                "update d.t set n=@n,body=@b where id=@id",
                json!({"n":n,"id":id,"b":format!("{n:04}{}","v".repeat(8188))}),
            )?;
        } else {
            s.sql("update d.t set n=@n where id=@id", json!({"n":n,"id":id}))?;
        }
        times.push(start.elapsed().as_micros() as u64);
    }
    Ok(times)
}

fn read(s: &mut Session, lane: usize, gate: &Barrier) -> Result<Vec<u64>> {
    gate.wait();
    let mut times = Vec::new();
    for i in 0..256 {
        let id = (i * 17 + lane) % 48;
        let start = Instant::now();
        let row = s.run(json!({"op":"get","table":"d.t","id":id,"select":["id","n"]}))?;
        times.push(start.elapsed().as_micros() as u64);
        assert_eq!(row["id"], id);
        assert!(row["n"].is_number());
        if i % 16 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    Ok(times)
}

#[test]
#[ignore = "measure concurrent checkpoints with two readers and two writers"]
fn concurrent_checkpoint_benchmark() -> Result<()> {
    let rounds = std::env::var("PULSE_BENCH_ROUNDS").map_or(32, |v| v.parse::<usize>().unwrap());
    assert!((2..=832).contains(&rounds) && rounds.is_multiple_of(2));
    for repeat in 0..3 {
        let mut policies = [RowLayout::Standard, RowLayout::Adaptive];
        policies.rotate_left(repeat % 2);
        for layout in policies {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("store");
            let group = MemoryGroup::new(1 << 20, 4 << 20, 4 << 20)
                .with_query_bytes(4 << 20)
                .with_transient_bytes(8 << 20)
                .with_temp_bytes(16 << 20);
            let db = Database::create_with_profile(
                &path,
                PW,
                StorageProfile {
                    memory: Some(group.clone()),
                    layout,
                    ..Default::default()
                },
            )?;
            let mut s = db.login("admin", PW)?;
            s.sql("create database d", V::Null)?;
            s.sql(
                "create table d.t(id int primary key,n int,body text)",
                V::Null,
            )?;
            let rows: Vec<_> = (0..48)
                .map(|id| json!([id, 0, format!("{id:04}{}", "v".repeat(8188))]))
                .collect();
            s.sql(
                "bulk insert into d.t(id,n,body) values @rows",
                json!({"rows":rows}),
            )?;
            s.checkpoint()?;
            let mut writers = [db.login("admin", PW)?, db.login("admin", PW)?];
            let mut readers = [db.login("admin", PW)?, db.login("admin", PW)?];
            let mut writes = vec![];
            let mut reads = vec![];
            let mut checkpoints = vec![];
            let mut locks = vec![];
            let mut carried = 0;
            let mut files = 0;
            let mut bytes = 0;
            let mut costs = vec![];
            let mut phases = vec![];
            let start = Instant::now();
            for round in 0..rounds {
                // A durable change before the cut guarantees a fresh checkpoint.
                s.sql("update d.t set n=@n where id=47", json!({"n":10000+round}))?;
                let gate = &Barrier::new(5);
                std::thread::scope(|scope| -> Result<()> {
                    let ws: Vec<_> = writers
                        .iter_mut()
                        .enumerate()
                        .map(|(lane, session)| {
                            scope.spawn(move || write(session, lane, round, gate))
                        })
                        .collect();
                    let rs: Vec<_> = readers
                        .iter_mut()
                        .enumerate()
                        .map(|(lane, session)| scope.spawn(move || read(session, lane, gate)))
                        .collect();
                    gate.wait();
                    let cut = s.checkpoint()?;
                    for w in ws {
                        writes.extend(w.join().unwrap()?);
                    }
                    for r in rs {
                        reads.extend(r.join().unwrap()?);
                    }
                    let cp = &db.write_stats()?["checkpoint"];
                    assert_eq!(cp["seq"], cut);
                    let p = &cp["pages"];
                    if p["stage_us"].is_number() {
                        phases.push(json!([
                            cp["elapsed_ns"].as_u64().unwrap() / 1000,
                            p["stage_us"],
                            p["file_sync_us"],
                            p["continuation_sync_us"],
                            p["publish_us"],
                            p["manifest_move_us"],
                            p["manifest_flush_us"],
                            p["manifest_dir_us"],
                            p["initial_wal_us"],
                            p["initial_dir_us"],
                            p["locked_sync_us"],
                            cp["lock_ns"].as_u64().unwrap() / 1000,
                            cp["cut_wait_us"],
                            cp["copy_wait_us"],
                            cp["catchup_wait_us"],
                            cp["handoff_wait_us"],
                            p["tail_sync_us"],
                            cp["mirrored_commits"]
                        ]));
                    }
                    checkpoints.push(cp["elapsed_ns"].as_u64().unwrap() / 1000);
                    locks.push(cp["lock_ns"].as_u64().unwrap() / 1000);
                    carried += cp["copied_bytes"].as_u64().unwrap();
                    files += cp["pages"]["staged_payloads"].as_u64().unwrap();
                    bytes += cp["segment_bytes"].as_u64().unwrap()
                        + cp["pages"]["staged_bytes"].as_u64().unwrap();
                    if let Some(n) = cp["pages"]["sync_cost_bytes"].as_u64() {
                        costs.push(n);
                    }
                    Ok(())
                })?;
            }
            let elapsed_us = start.elapsed().as_micros() as u64;
            drop((writers, readers, s, db));
            assert_eq!(group.stats()["transient"]["used_bytes"], 0);
            let mut check = Database::open(&path)?.login("admin", PW)?;
            assert_eq!(check.integrity()?["rows"], 48);
            for id in 0..48 {
                let row = check.run(json!({"op":"get","table":"d.t","id":id}))?;
                let n = (rounds - 2) * 12 + id / 2 + 1;
                assert_eq!(row["n"], n);
                let prefix = if (id / 2) % 12 == 0 { n } else { id };
                assert_eq!(row["body"], format!("{prefix:04}{}", "v".repeat(8188)));
            }
            println!(
                "CONCURRENT {}",
                json!({"layout":layout,"rounds":rounds,"repeat":repeat,"elapsed_us":elapsed_us,"checkpoint_us":summary(checkpoints),"lock_us":summary(locks),"write_us":summary(writes),"read_us":summary(reads),"copied_bytes":carried,"staged_files":files,"bytes":bytes,"costs":costs,"phases_us":phases})
            );
        }
    }
    Ok(())
}

# Membership queries and structured errors

## Embedded engine

Run `cargo run --release --locked --features ui --example membership` three times. The [Rust example](../examples/membership.rs) creates a disposable store of 16,384 samples from 2,048 sensors. The query projects the primary key and a reading, filters on four distinct sensors plus a duplicate and NULL, then sorts the 32 matches by ID. Every result must equal the baseline.

| Plan | Median p50 | Median p95 |
|---|---:|---:|
| Full scan | 37.567 ms | 46.738 ms |
| Four secondary probes | 0.190 ms | 0.296 ms |

[Raw results](membership.jsonl) include EXPLAIN plans. Each pair uses a checkpoint, one warmup and 60 measured SELECTs per plan. Each scan precedes creation of the index. Times include SQL parsing and execution. They exclude setup, checkpoint and index construction. Windows x64, Ryzen 5 3600, Rust release build. This measures a selective, warm query on the same engine. The baseline release did not support IN. Large result sets, cold storage and concurrent writers may behave differently.

## PR #1 integration regression

Run `node tests/shop.mjs target/release/pulsedb.exe` with OpenSSL on PATH. The original PR head be7057d used the 4023056 engine. The follow-up used the updated server, driver and clients. Both completed all 13 named scenarios including stable identity. The original diagnostic probe reproduced the Windows open-certificate failure. The follow-up succeeded and a separate Rust test verified old and new handles see independent snapshots.

The new error fields let the client classify a refusal in one request instead of three. Each burst had 100 buyers for 10 units. Sustained tests submitted 240 orders in waves of 24. All four settings reported zero transaction conflicts. Each cell below shows a single local p95 in milliseconds.

| Maintenance | Audit export | Burst before | Burst after | Sustained before | Sustained after |
|---|---|---:|---:|---:|---:|
| Off | Off | 646.9 | 297.6 | 48.8 | 58.5 |
| On | Off | 555.0 | 299.8 | 60.1 | 55.8 |
| Off | On | 541.9 | 290.4 | 60.1 | 53.5 |
| On | On | 559.9 | 284.7 | 67.1 | 66.1 |

Burst latency declined in every run. Sustained latency varied, including a 9.7 ms increase with both settings off. Background rotations did not occur in every enabled run. Catalogue database read p95 during bursts also increased from 24–43 ms to 86–109 ms. The short sampling windows and different scheduling leave the cause unresolved. Repeat under a fixed arrival rate before drawing capacity conclusions.

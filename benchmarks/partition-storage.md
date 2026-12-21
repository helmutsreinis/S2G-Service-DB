# Partition placement and mixed reads and writes

[Raw samples](partition-storage.jsonl) cover 72 mixed trials, 18 stable-field trials and 48 [page and memory trials](../tests/adaptive_storage.rs). [Field harness](../tests/field_storage.rs) and [operating limits](../docs/operations.md#adaptive-row-pages-and-shared-memory).

Rust 1.100.1 release, Windows x64 and Ubuntu 24.04 x64 under WSL on one machine. Platforms ran sequentially after compilation. Each trial used a fresh temporary store with normal durability. The OS cache remained enabled. Medians use three runs per configuration with alternating policy order. Engine byte counts exclude filesystem overhead and device amplification.

```sh
cargo test --locked --release --lib --tests
cargo test --locked --release --test adaptive_storage --test field_storage -- --ignored --nocapture --test-threads=1
cargo test --locked --release --lib smoke_log -- --ignored --nocapture
```

## Conversion cost

Repeat the [previous 48-row workload](field-storage.md) with 12 KiB bodies, eight rounds of updates and checkpoints, then 480 point reads projecting a counter. The first round includes scalar updates and the checkpoint that stages 48 files. Each file retains its durability barriers. Up to four threads now stage distinct digests concurrently.

| Platform | Prior adaptive first round ms | New adaptive first round ms | Standard first round ms | Adaptive eight rounds ms | Standard eight rounds ms | Adaptive projected reads ms | Standard projected reads ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Windows | 564.16 | 316.52 | 44.82 | 709.37 | 349.93 | 3.15 | 9.54 |
| Ubuntu | 353.68 | 189.55 | 38.47 | 460.35 | 332.39 | 1.85 | 10.99 |

First-round medians fell 43.9% and 46.4% respectively against the earlier run. These are historical comparisons. Host load and filesystem behavior can vary. Adaptive segment and payload bytes remained 826,552 compared with 4,897,739 for standard. Both added 43,288 WAL bytes. Projected point reads benefited most after conversion.

## Mixed workloads

Seed 32 distinct 8 KiB text bodies and checkpoint. Time four consecutive 100-operation transactions, each followed by a checkpoint and stats collection. Each write changes a counter. Every tenth write also replaces the body. Reads request the body for the first four keys and the counter elsewhere. Uniform access cycles through 32 keys with stride 17. Hot access directs four of every five operations to the first four keys and distributes the remaining requests across the table. Check every read, verify integrity and compare all final rows to the expected state. This is a single-session test of short runs including migration.

Limits are 32 KiB cache, 4 MiB dirty, 2 MiB metadata and 1 MiB query reservations. Peak charged query memory reached 9,274 bytes. Byte columns add segment and newly staged field bytes before deduplication, excluding WAL. Inline decisions count medium fields kept inline based on projection samples. Times are milliseconds for all 400 operations and four checkpoints. Byte counts and inline decisions matched across platforms.

| Reads/writes | Keys | Standard bytes | Adaptive bytes | Win standard | Win adaptive | Ubuntu standard | Ubuntu adaptive | Inline decisions |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 95/5 | uniform | 743528 | 198993 | 197.56 | 246.13 | 146.25 | 197.50 | 4 |
| 95/5 | hot | 874599 | 173193 | 165.78 | 191.98 | 143.47 | 166.01 | 12 |
| 50/50 | uniform | 1087047 | 538363 | 171.89 | 416.40 | 144.86 | 313.45 | 0 |
| 50/50 | hot | 1077578 | 394037 | 195.01 | 317.63 | 138.59 | 243.29 | 11 |
| 10/90 | uniform | 1091113 | 698302 | 175.08 | 498.15 | 148.57 | 307.39 | 0 |
| 10/90 | hot | 1082738 | 466912 | 230.58 | 506.54 | 147.41 | 281.62 | 0 |

Adaptive placement reduced these bytes by 36.0–80.2%. Standard completed sooner in every mix. The adaptive 10/90 uniform Windows run spent a median 451 ms in checkpoints out of 498 ms overall. Sparse projection evidence can still trigger conversion because the fallback is the existing stable-value policy. Keep standard as the default. Longer workloads should measure the break-even point before enabling conversion automatically.

## Verification

Each platform passed 295 tests across the library, binaries and 33 integration suites. Four storage benchmark tests and the WAL smoke benchmark ran separately. Tests include shared cursor pressure and release, query rejection, projection changes within a partition, deduplication and recovery after a failed worker.

The WAL smoke benchmark ran 200 operations per mode. Full-record p95 was 13.48 ms on Windows and 74.07 ms on Ubuntu during overlapping work. Idle reruns measured 5.20 and 11.46 ms respectively. The idle small-record p95 was 2.96 and 6.62 ms. These short runs do not establish the cause of the spike.

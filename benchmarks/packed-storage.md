# Packed fields and longer mixed workloads

[Raw samples](packed-storage.jsonl) cover 72 mixed trials, 18 stable-field trials and 48 [page and cache trials](../tests/adaptive_storage.rs). See the [field harness](../tests/field_storage.rs) and [operating limits](../docs/operations.md#adaptive-row-pages-and-shared-memory).

The embedded engine ran on Windows x64 and Ubuntu 24.04 x64 under WSL on one machine. Platforms ran sequentially after compilation with Rust 1.100.1 release, synthetic temporary stores and default durability. OS caches stayed enabled. Each configuration has three fresh trials with alternating policy order. Engine byte counts exclude device amplification and filesystem metadata.

```sh
cargo test --locked --release --lib --tests
cargo test --locked --release --test adaptive_storage --test field_storage -- --ignored --nocapture --test-threads=1
cargo test --locked --release --lib smoke_log -- --ignored --nocapture
```

## Conversion and point reads

Repeat the [previous migration experiment](partition-storage.md) with 48 distinct 12 KiB text bodies. Each of eight transactions changes every counter and checkpoints. Then read just the counter 480 times. First-round time includes the first transaction and migration checkpoint. PC17 produced three files instead of 48. Each file retains its own sync. The first round wrote 612,003 segment and staged bytes versus 600,286 for standard. Across eight rounds these counts were 861,704 and 4,897,739 respectively. Each added 43,288 WAL bytes.

| Platform | Prior adaptive first ms | Packed first ms | Standard first ms | Packed eight rounds ms | Standard eight rounds ms | Packed projected reads ms | Standard projected reads ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Windows | 316.52 | 99.91 | 56.68 | 566.37 | 382.08 | 3.93 | 10.44 |
| Ubuntu | 189.55 | 69.87 | 37.81 | 343.69 | 301.66 | 2.39 | 8.89 |

First-round medians were 68.4% and 63.1% lower than the historical adaptive runs. Host load can vary between revisions. The larger PC17 references increased projected page bytes from 6,412 to 10,792 and added 35,152 segment and payload bytes across eight rounds. Individual members can retain an entire pack until its final reference is retired.

## Mixed results

Each trial starts with 32 rows containing 8 KiB text bodies. Run 40 transactions of 100 operations each with a checkpoint after each transaction, ten times the earlier duration in operations. Uniform requests cycle through 32 keys with stride 17. Hot requests route four in five operations to the first four keys and distribute the rest across all keys. Reads request the body on the first four keys and the counter elsewhere. Every write changes the counter and every tenth write also replaces the body. The timer includes transactions, checkpoints and stats collection. Check reads during the trial, then verify integrity and all final values. This measures a single session with frequent checkpoints. It does not measure concurrent throughput or a long-running production workload.

The 72 trials executed 288,000 operations and 2,880 timed checkpoints. Limits were 32 KiB cache, 4 MiB dirty, 2 MiB metadata, 1 MiB query, 4 MiB transient and 8 MiB shared scratch disk. Peak charged transient buffers reached 589,970 bytes on both platforms. Transient and temporary charges returned to zero at trial end. The separate two-store spill test exercises shared disk exhaustion and release.

Byte columns sum segment and staged file bytes including pack framing, excluding WAL. Staging counts existing files submitted for verification. Deferred counts are new field placements rejected by the cost estimate. Files counts distinct payloads submitted per checkpoint, summed across the trial. The two platforms produced matching byte counts. Times are median wall milliseconds for all 4,000 operations.

| Reads/writes | Keys | Standard bytes | Adaptive bytes | Win standard | Win adaptive | Ubuntu standard | Ubuntu adaptive | Deferred | Files |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 95/5 | uniform | 8875704 | 2393465 | 1889.51 | 2077.01 | 1501.26 | 1559.00 | 4 | 17 |
| 95/5 | hot | 8641167 | 2701335 | 1880.31 | 1807.85 | 1470.05 | 1499.32 | 6 | 15 |
| 50/50 | uniform | 12269800 | 6758158 | 1944.31 | 2305.78 | 1523.28 | 1914.24 | 9 | 40 |
| 50/50 | hot | 11434348 | 4398141 | 1822.71 | 1986.01 | 1490.44 | 1694.97 | 47 | 21 |
| 10/90 | uniform | 12573946 | 8315637 | 1864.15 | 2468.25 | 1592.01 | 2103.92 | 0 | 40 |
| 10/90 | hot | 11849267 | 5376161 | 1985.31 | 2365.49 | 1607.82 | 1928.51 | 29 | 32 |

Checkpoint p95 in milliseconds uses the 38th sorted observation out of 40 for each trial, then the median across repeats.

| Reads/writes | Keys | Win standard | Win adaptive | Ubuntu standard | Ubuntu adaptive | Byte reduction |
|---|---|---:|---:|---:|---:|---:|
| 95/5 | uniform | 52.07 | 62.24 | 33.05 | 42.62 | 73.0% |
| 95/5 | hot | 48.42 | 52.00 | 31.55 | 38.30 | 68.7% |
| 50/50 | uniform | 50.65 | 53.70 | 32.29 | 43.41 | 44.9% |
| 50/50 | hot | 43.71 | 55.20 | 32.34 | 42.84 | 61.5% |
| 10/90 | uniform | 47.24 | 56.92 | 32.67 | 45.37 | 33.9% |
| 10/90 | hot | 52.54 | 57.67 | 31.97 | 42.38 | 54.6% |

Standard finished sooner in 11 of 12 platform and workload comparisons. Adaptive reduced bytes in every case but had a higher median checkpoint p95 throughout. The Windows 95/5 hot-key standard runs had maximum checkpoint times of 330, 46 and 118 ms. The corresponding adaptive maxima were 137, 51 and 69 ms. The cause of the 330 ms spike is unknown. The largest Ubuntu checkpoint was 59 ms. Keep standard as the default. The current model estimates byte savings and needs device-specific latency measurements before it can predict elapsed time.

## Verification

Each platform passed 300 tests. Set both PULSE_PC16_SERVER and PULSE_PREVIOUS_SERVER to the absolute path of a server built at f433966 to exercise the optional compatibility checks. The old server created a PC16 store and rejected the upgraded manifest. Both platforms also tested backup portability, member corruption, whole-file integrity, staging failure recovery, reader pinning, sparse placement decisions and quota failures.

Separate 200-operation WAL smoke runs measured small and full-record p95 of 4.15 and 5.21 ms on Windows and 6.22 and 12.09 ms on Ubuntu.

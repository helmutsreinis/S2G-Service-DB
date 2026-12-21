# Online checkpoint publication

During the manifest switch, the writer appends each commit to both recovery logs and waits for both syncs. This releases the writer mutex during the checkpoint's final tail sync and publication. Writers still serialize their own durable appends. The change trades additional WAL traffic and checkpoint latency for shorter writer stalls. No durability barrier was removed. See the [handoff protocol](../docs/architecture.md) and [raw results](online-publication.jsonl).

## Matched contention comparison

The same [256-round workload](checkpoint-endurance.md) ran on the same workstation as [the previous release](checkpoint-endurance.jsonl), at different times. Compare the previous final rows with the new mirror rows. Each measurement is the median of three trials per layout, each with 256 checkpoints, 6,144 updates and 131,072 projected reads. Trials ran sequentially, Ubuntu then Windows. Latencies are milliseconds.

| System | Layout | Version | Checkpoint p95 | Writer lock p95 | Update p95 | Update p99 | Wall seconds |
|---|---|---|---:|---:|---:|---:|---:|
| Windows | standard | fa8efae | 64.286 | 15.227 | 12.853 | 18.025 | 17.56 |
| Windows | standard | mirror | 70.317 | 0.309 | 12.239 | 14.145 | 17.65 |
| Windows | adaptive | fa8efae | 62.602 | 17.724 | 13.027 | 21.127 | 18.10 |
| Windows | adaptive | mirror | 73.630 | 0.289 | 12.375 | 14.835 | 18.50 |
| Ubuntu | standard | fa8efae | 63.045 | 12.365 | 16.512 | 19.585 | 25.58 |
| Ubuntu | standard | mirror | 82.740 | 0.150 | 13.743 | 18.237 | 24.45 |
| Ubuntu | adaptive | fa8efae | 59.557 | 12.093 | 16.425 | 18.042 | 24.21 |
| Ubuntu | adaptive | mirror | 84.314 | 0.159 | 13.794 | 18.135 | 25.66 |

Checkpoint writer-lock hold p95 fell by at least 97.9% across layouts. Update p95 fell in all four cases. Ubuntu adaptive update p99 rose slightly. Checkpoint p95 increased in all cases, most on Ubuntu adaptive (59.6 to 84.3 ms). Lock hold sums the checkpoint's critical sections and excludes waiting to acquire the lock. The old locked tail counter is zero for online publication. Individual requests can still wait for disk syncs. These trials cannot isolate changes in device load between builds.

## Two-hour simultaneous endurance runs

Windows x64 and Ubuntu 24.04 under WSL shared the same workstation. Each [test](../tests/long_storage.rs) used a fresh adaptive store with 128 rows and 8 KiB text bodies, capped history, two disjoint counter writers sleeping 20 ms after each update, and one projected reader sleeping 10 ms after each read. About every two seconds a fourth session requested an explicit checkpoint and reclamation. This exercises the online switch under paced traffic. The automatic scheduler has separate tests.

| Metric | Windows | Ubuntu |
|---|---:|---:|
| Elapsed seconds per test timer | 7,200 | 7,200 |
| Updates | 588,676 | 528,736 |
| Projected reads | 694,977 | 713,330 |
| Checkpoints | 3,446 | 3,449 |
| Mirrored sequence advances | 4,510 | 3,684 |
| Checkpoint writer-lock p95 (ms) | 0.442 | 0.122 |
| Publication p95 (ms) | 19.110 | 16.812 |
| Handoff lock wait p95 (ms) | 11.627 | 12.841 |
| Checkpoint p95 (ms) | 71.623 | 74.335 |
| Worst checkpoint (ms) | 604.424 | 688.264 |
| Update p95 (ms) | 5.635 | 10.593 |
| Update p99 (ms) | 11.361 | 16.713 |
| Worst update (ms) | 220.709 | 367.843 |

Both first attempts stopped with Denied near the one-hour session lifetime. The harness now logs in again between statements every 20 minutes without retrying writes or extending the server session lifetime. Both fresh runs completed. Each had 23 intermediate integrity checks and monotonic read assertions. On reopen the commit sequence and all 128 counters matched the acknowledged history. The runs used each platform's monotonic clock. The WSL timer advanced more slowly than the host timer and its run finished later. Raw progress tuples give elapsed seconds, checkpoint count, mirrored sequence count and published sequence. Short smoke runs are excluded.

## One million rows per platform

Each platform ran separately. The timer includes eight large seed rows, two seed checkpoints, 1,000 insert batches filling the rest of the table with small rows, and 20 checkpoints with reclamation. The first open uses an adaptive profile. Six seed bodies then change and one automatic turn compacts the sparse pack. The point probes select two integer columns using a deterministic stride. Each platform had one run, so these figures describe the fixture only.

| Metric | Windows | Ubuntu |
|---|---:|---:|
| Load including maintenance (s) | 18.150 | 22.299 |
| Checkpoint p95 across 20 cuts (ms) | 296.974 | 328.673 |
| First reopen (ms) | 63 | 52 |
| Compaction turn (ms) | 53.084 | 42.208 |
| Point read p95 across 10,000 probes (µs) | 29 | 11 |
| Final reopen and verification (ms) | 1,951 | 1,188 |

Both turns scanned 67 pages in one of 123 partitions, rewrote one pack and reused 8,270 pages. Both stores passed full integrity verification after reopening. This does not measure continuous million-row mutation, disk savings after all generations retire, or a dataset larger than RAM.

## Verification and reproduction

Both platform release suites passed 308 tests, including subprocess exits on either side of the manifest switch with a mirrored write, replay of pending deliveries, mirrored DDL, fail-stop on mirror sync error and bounded scheduler deferral. No physical power interruption was tested. Use the same historical server fixtures as the [previous measurements](concurrent-checkpoints.md). The default duration is 7,200 seconds. Keep the two opt-in workloads separate.

```sh
cargo test --locked --offline --release --lib --tests
cargo test --locked --offline --release --test long_storage million_rows -- --ignored --nocapture
cargo test --locked --offline --release --test long_storage sustained_publication -- --ignored --nocapture
PULSE_BENCH_ROUNDS=256 cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

In PowerShell set `$env:PULSE_BENCH_ROUNDS="256"` before the last Cargo command.

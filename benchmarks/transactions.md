# Transaction conflicts and cancellation

These tests compare [c8bb137](https://github.com/helmutsreinis/S2G-Service-DB/commit/c8bb1371d57dd029281ff1b961b9df0ae6afdd1c) with the transaction changes in this revision. The main comparison uses three runs per platform and build in separate temporary stores. All figures below are medians of the three per-run metrics unless stated otherwise.

## Overlapping inserts

The [HTTP driver](transactions.mjs) authenticates two sessions to a local release server. One session starts a transaction and inserts an order. The other commits a different order with its own primary key and unique tag, referencing the same customer. The first session then commits. On conflict it retries the whole transaction once. This forces the interleaving on every pair. The retry rate applies to this workload only.

After four warm-up pairs the driver times 48 pairs, including retries. It then uses the same primary key in both sessions on eight more pairs and requires a conflict each time. Reopening must return the expected 112 order IDs and 112 row events. The [raw observations](transactions-overlap.jsonl) include total milliseconds, pairs per second and nearest-rank latencies.

| System | Build | Retries across 144 pairs | Same-key conflicts | Pairs/s | Pair p50 ms | Pair p95 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Windows | c8bb137 | 144 | 24/24 | 100.426 | 9.682 | 11.943 |
| Windows | updated | 0 | 24/24 | 119.349 | 8.281 | 9.494 |
| Linux | c8bb137 | 144 | 24/24 | 56.020 | 17.591 | 19.939 |
| Linux | updated | 0 | 24/24 | 58.611 | 16.864 | 18.477 |

Removing retries raised median pair throughput by 18.8% on Windows and 4.6% on Linux in this workload. One updated Linux run fell to 12.713 pairs/s. Its cause is unknown. A [second Linux comparison](transactions-repeat.jsonl) in reverse build order measured 54.451 pairs/s on the updated build and 52.234 on the previous build. All three repeat runs per build preserved the conflict and recovery results. The tables here use the original runs, including the slow one.

Both versions rejected all deliberately conflicting commits. The updated validator replays compatible changes in order against the latest committed state. This avoids restarting the first transaction after an unrelated insert. [Dependency tests](../tests/dependencies.rs) also exercise unique value collisions, parent changes, concurrent child inserts, stale keys across checkpoint rotation and expiration of historical evidence.

## Statement deadlines

After recovery, the updated server loads 990 rows sharing a tag. An unindexed self-join counts 980,100 matches. The driver runs it to completion once, then repeats the query five times with a 5 ms server deadline. Each timed request must return `CANCELLED`. An immediate count must still return 990. The table shows the median full join and the median and maximum of all 15 cancelled HTTP round trips per platform. Deadlines are cooperative and exclude transport and session-lock waits.

| System | Full join ms | Cancelled calls | Median ms | Maximum ms |
| --- | ---: | ---: | ---: | ---: |
| Windows | 1097.585 | 15 | 5.856 | 6.061 |
| Linux | 616.740 | 15 | 5.987 | 6.259 |

## Scheduled writes over native TLS

The [Rust driver](../src/bench.rs) schedules 600 updates over four connections at 250 updates/s against 10,000 rows, 256-byte payloads and two secondary indexes. A reader pins a snapshot. A separate client checkpoints near the midpoint. The group limit is 32 and deliberate waiting is off. Each run checks recovery, event counts, integrity and the final values of changed keys. See [raw TLS results](transactions-tls.jsonl).

| System | Build | Updates/s | Response p50 ms | Response p95 ms | Response p99 ms | Scheduled p99 ms | Checkpoint ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | c8bb137 | 249.96 | 3.230 | 5.681 | 7.870 | 18.548 | 89.636 |
| Windows | updated | 249.87 | 3.320 | 6.120 | 10.296 | 18.797 | 94.270 |
| Linux | c8bb137 | 249.23 | 10.297 | 15.182 | 23.936 | 35.052 | 96.264 |
| Linux | updated | 249.47 | 10.176 | 14.402 | 22.833 | 38.101 | 99.847 |

The twelve TLS runs committed all 7,200 updates with zero conflicts or errors. Response timing starts at dispatch. Scheduled latency includes delays against the original arrival schedule. The offered rate limits throughput. Windows response p99 rose from 7.870 to 10.296 ms. Linux scheduled p99 rose from 35.052 to 38.101 ms. These brief trials cannot establish peak capacity or attribute differences in tail latency to a single change.

## Reproduction

The test host used an AMD Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Windows x64 build 26300 used NTFS and Node 22.15.1. Ubuntu 24.04 x86-64 on WSL2 used ext4 and Node 22.22.2 on the same host. Both builds used Rust 1.100.1, the system allocator, release optimization, networking, the bundled UI and durable commits. The runs used one environment at a time with the OS caches left in place.

Keep a copy of the preceding release in `previous`. Use the current driver for both overlap runs. Append `.exe` to native binary paths on Windows. The Node driver runs three trials. Repeat each native command three times with the matching server executable beside the driver.

```sh
node benchmarks/transactions.mjs previous/pulsedb
node benchmarks/transactions.mjs target/release/pulsedb --deadlines
previous/pulsedb-bench 10000 150 4 100 256 32 0 1 0 250 1 1
target/release/pulsedb-bench 10000 150 4 100 256 32 0 1 0 250 1 1
```

[Cancellation and shutdown instructions](../docs/operations.md#statement-cancellation) explain the commit boundary. [Verification](../docs/verification.md#transaction-and-shutdown-checks) covers interrupted commands and pending deliveries.

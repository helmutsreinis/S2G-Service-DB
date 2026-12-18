# Indexed reads and building indexes on populated tables

**4,096 indexed ID lookups fell from 199.46 to 30.09 ms** on a 65,536-row table with short keys. Reading an extra column from the same rows took 107.86 ms, down from 209.32 ms. With much wider keys, resident memory immediately after building the index fell from 78.75 to 6.75 MiB. The wide build and replay took longer.

## Method

The baseline is [f12924c](https://github.com/helmutsreinis/S2G-Service-DB/commit/f12924c3277c6b96fdd283b7eb77e6e35e99fb09). Both versions used the same [driver](../examples/index_build.rs), Rust 1.100.1 release builds and default durable commits. They ran on the same [development machine](README.md) under Ubuntu 24.04 on WSL with the Linux filesystem. One embedded client submitted requests sequentially. OS caches remained enabled. Results are medians of three trials per version and width. These small samples do not establish production throughput or predict cold-device latency.

Each trial loaded a new table with seven-digit integer IDs, a permuted text SKU, an integer tag and a 512-byte body. The driver committed every 256 inserts, checkpointed every 16,384 rows and kept the latest 1,024 change events. The cache and recent-body budgets were 4 MiB each. A fresh child then opened the table and ran one `CREATE INDEX` on SKU. It checked a lookup, closed the store before checkpointing, reopened to force WAL replay, checked a second lookup, checkpointed and closed. Each query pattern started with a separate read-only open and an empty database cache. Each run checked every answer and ended with full integrity inspection.

The following totals sum the timed SQL calls. Parsing and projection are included. Parameter construction, result verification, open and login are excluded. The p99 columns are medians of the three per-run nearest-rank p99s. The driver also records p50 and p95. The broad pattern steps by 3,571 modulo the row count. The hot pattern directs roughly 90% of requests to 128 IDs. These are deterministic, closed-loop workloads. The raw records contain application cache statistics and bytes read through the page loader. CPU, allocation counts, device-level I/O and queueing under externally scheduled arrivals were unmeasured.

## Reads

| SKU bytes | Projection and pattern | Before, total ms | After, total ms | Before p99 µs | After p99 µs |
| ---: | --- | ---: | ---: | ---: | ---: |
| 16 | ID, broad | 199.46 | 30.09 | 142.33 | 34.27 |
| 16 | ID and tag, broad | 209.32 | 107.86 | 146.88 | 61.84 |
| 16 | ID and tag, hot | 48.20 | 44.88 | 60.76 | 40.22 |
| 528 | ID, broad | 217.00 | 64.03 | 102.62 | 35.21 |
| 528 | ID and tag, broad | 214.28 | 127.95 | 98.85 | 59.93 |
| 528 | ID and tag, hot | 174.42 | 49.50 | 99.87 | 46.31 |

Raw short-key runs are available [before](lookup-before.jsonl) and [after](lookup-after.jsonl), as are the [wide-key baseline](lookup-wide-before.jsonl) and [wide-key results](lookup-wide-after.jsonl).

The short-key ID query now uses a covering index. Row-page misses were zero. Total page misses fell from 5,185 to 120 and the loader fetched 1,966,080 bytes, down from 341,919,062. Requesting the tag forces a data-page lookup. Its broad pattern recorded 4,096 row misses and 136 index misses. Smaller pages can increase the miss count even when they reduce bytes read. The wide non-covering workload had 8,322 misses after the change versus 8,229 before, while bytes read fell from 541,908,328 to 341,863,174.

The prior [unique SKU workload](../examples/indexed.rs) also ran unchanged against the [baseline](lookup-unique-before.jsonl) and the [updated engine](lookup-unique-after.jsonl). Median time for 1,024 ID lookups fell from 37.90 to 10.97 ms. Reopen RSS rose from 4,096 to 4,312 KiB. Median initial full checkpoint time rose from 363.91 to 375.47 ms. Nine localized checkpoints per version took 28.43 and 27.41 ms at the median. The slowest new checkpoint took 175.10 ms compared with 38.78 ms before. This test did not attribute that outlier to a specific cause.

## Build cost

| Measurement | 16 bytes before | 16 bytes after | 528 bytes before | 528 bytes after |
| --- | ---: | ---: | ---: | ---: |
| CREATE INDEX, ms | 135.82 | 102.98 | 240.63 | 348.30 |
| RSS after CREATE INDEX, KiB | 12,364 | 6,476 | 80,636 | 6,908 |
| Peak RSS through CREATE INDEX, KiB | 23,680 | 23,680 | 80,636 | 23,932 |
| Reopen with uncheckpointed index, ms | 138.93 | 113.10 | 203.46 | 355.86 |
| First checkpoint after replay, ms | 49.58 | 42.93 | 234.17 | 232.04 |
| New segment, bytes | 2,134,140 | 2,143,583 | 36,086,375 | 37,057,020 |

Linux `VmRSS` measures the child immediately after building. `VmHWM` includes the preceding open and password verification, which can dominate the smaller build. The wide build sorted 23 temporary runs and performed four merges. It wrote 106,561,536 temporary bytes and reached 71,041,024 bytes in simultaneous completed scratch files. The cost of this extra work shows up in build and replay time. Checkpoint after a bulk build to persist the pages.

### Index larger than the process limit

In a [separate constrained trial](lookup-scale.jsonl), the driver created the index **after** loading all 270,336 rows. Both the ingest and benchmark processes ran with a 128 MiB virtual address-space limit per process. The child built a 139.73 MiB index in 1.97 seconds from 93 sorted runs and 15 merges. Reopen and rebuild from the log took 1.97 seconds. The following checkpoint reused 4,506 table pages and wrote 8,721 index pages. All 12,288 probes and the integrity scan passed.

Peak child RSS was 23.64 MiB through creation and 36.51 MiB through the final integrity check. This excludes OS file caches. Completed temporary runs peaked at 279.47 MiB on disk during the build. The directory, sort slots, merge buffers and a single large membership still need memory. The experiment does not bound total memory across simultaneous builds or arbitrary key widths.

## Page size and joins

[Alternating development trials](lookup-page-targets.jsonl) compared 64 KiB then 16 KiB index targets three times on the wide workload. These trials applied the target to temporary and durable index pages and preceded checkpoint buffering. The smaller target reduced the hot workload median from 137.87 to 55.51 ms. It increased the number of durable index pages from 542 to 2,115, and median checkpoint time rose from 242 to 1,298 ms with substantial variability. The final implementation keeps 64 KiB scratch pages, uses a 16 KiB target for ordinary durable index entries, and buffers checkpoint I/O. Both policies keep the existing PC04 frame encoding.

The [join driver](../examples/lookup_join.rs) compared the same query before and after creating a secondary index on the right-hand column, using the new engine throughout. Each of three read-only opens per plan joined 500 parent rows and 1,000 child rows, verified 1,000 matches and checked the sum of child IDs. Median execution time fell from 466.73 to 2.27 ms. Page-loader bytes fell from 19,793,280 to 63,510. The [raw observations](lookup-join.jsonl) measure a small selective join. Wider fan-out and cache competition can change this result.

## Native server checks

The release binaries also ran over loopback TLS with an empty PATH. Each run held a snapshot open, requested a checkpoint midway through scheduled traffic, killed the server and checked the reopened store and changed keys. All six runs completed without conflicts or errors. The workloads differ by platform. They check recovery under traffic and do not measure covering SQL queries.

| Platform | Workload per run | Median ops/s | Median scheduled p99, ms | Median checkpoint, ms |
| --- | --- | ---: | ---: | ---: |
| [Windows](lookup-native-windows.jsonl) | 8 clients, 600 primary-key reads and 600 updates, two secondary indexes, 500 requests/s | 498.46 | 17.92 | 66.07 |
| [Ubuntu on WSL](lookup-native-wsl.jsonl) | 2 clients, 40 updates, no secondary index, 100 requests/s | 100.46 | 25.96 | 60.86 |

Medians use three runs each after compilation and testing finished. With only 40 samples the Linux p99 is the slowest request. An earlier Linux package check during concurrent builds and tests completed all 40 updates at 6.85 ops/s with a scheduled p99 of 5.46 seconds and 5.39 seconds of cumulative log synchronization time. That check was separate from the repeated trials. Storage contention was not isolated.

To repeat, run the sibling benchmark executable three times per platform from the package directory. On Windows set `PULSE_CACHE_BYTES` and `PULSE_DIRTY_BYTES` to `4194304` and run `.\pulsedb-bench.exe 10000 150 8 50 256 32 0 1 0 500 1 1`. On Linux use default budgets and run `./pulsedb-bench 1000 20 2 100 256 32 0 0 0 100 1 1`.

## Reproduction

Run in Bash from the repository root with several GiB free in the disk-backed temporary volume. Each executable writes JSON lines. The final command sets a limit only in its subshell.

```sh
cargo build --locked --release --no-default-features --example index_build --example indexed --example lookup_join
for run in 1 2 3
do
    target/release/examples/index_build 65536 16
done
for run in 1 2 3
do
    target/release/examples/indexed
done
for run in 1 2 3
do
    target/release/examples/index_build 65536 528
done
target/release/examples/lookup_join
(ulimit -v 131072 && target/release/examples/index_build 270336 528)
```

For baseline runs, copy only `examples/index_build.rs` to a separate checkout of the linked baseline, omit `--example lookup_join` from the build command and run the first three loops. The next experiment should compare merge fan-in and run size across several memory limits, with concurrent readers and small temporary volumes.

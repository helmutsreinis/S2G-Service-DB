# Disk indexes, bounded history and incremental checkpoints

The largest run built and verified **139.7 MiB of index entries under a 128 MiB address-space limit**. In the smaller comparison, reusing clean pages cut the median bytes written to a new segment by 99.27% after a localized change. Indexed lookups took 26% longer.

## Indexed workload

Compare [PC03 raw results](indexed-pc03.jsonl) from [8252df2](https://github.com/helmutsreinis/S2G-Service-DB/commit/8252df22079822917e096138b4793d0a75fcbda8) with [PC04 raw results](indexed-pc04.jsonl). Both builds used the same [driver](../examples/indexed.rs). Each column reports the median of three independent stores except for the small changes, which pool nine observations per version. Times are wall-clock measurements.

| Measurement | PC03 | PC04 |
| --- | ---: | ---: |
| Initial full segment, bytes | 40,784,490 | 40,656,975 |
| Initial checkpoint, ms | 373.63 | 355.84 |
| Segment after 64 adjacent updates, bytes | 40,784,451 | 297,420 |
| Checkpoint after those updates, ms | 267.88 | 30.01 |
| Writer lock held during that checkpoint, ms | 5.78 | 5.52 |
| Open after last checkpoint, ms | 107.35 | 29.00 |
| Resident memory immediately after open, KiB | 44,372 | 4,096 |
| Peak resident memory through open, KiB | 46,960 | 4,096 |
| 1,024 unique-index SQL lookups, total ms | 31.37 | 39.52 |

Each store had 65,536 integer keys, a 512-byte body, a unique text SKU and an indexed integer tag initially set to zero. The driver committed 512 rows per transaction and retained the latest 1,024 events. The database had a 4 MiB page cache and an 8 MiB recent-body budget. After a full checkpoint, each of three transactions changed the tag on keys 20,000 through 20,063, alternating 1, 0 and 1. Each change was followed by a checkpoint.

PC04 reused 614 pages from one earlier segment in each small checkpoint. Two or three pages were written, including 65,540 bytes of index entries. Each generation also wrote its full directory and catalog. Small checkpoint times ranged from 27.23 to 45.99 ms on PC04 and 250.43 to 297.58 ms on PC03. The final durable switch still holds the writer lock. No other writers ran during these measurements. More dispersed changes can touch many more pages. The small-change samples exclude the full rewrite required after seven incremental generations.

A fresh child measured read-only open before authentication. Linux `VmRSS` and `VmHWM` exclude the ingest process. Opening still hashes all referenced files. The child then logged in, checked every lookup against a deterministic sequence, verified the final tag count of 64 and checked all rows and indexes. An uncached equality probe can now fetch an index page in addition to the data page. Both compete for the same cache. A useful next experiment would compare a shared LRU with reserved index capacity under uniform and skewed reads, recording misses and p99 separately.

## Index larger than the process limit

The [scale driver](../examples/index_scale.rs) defined the unique index before importing 270,336 rows with ordered seven-digit IDs and 528-byte text keys. It committed every 256 rows, checkpointed every 8,192 rows and kept 1,024 change events. The page cache and recent-body budget were 2 MiB each. [One measured run](index-scale.jsonl) used a hard limit on virtual address space for the entire process, including ingest, reopen and integrity inspection.

| Measurement | PC04 |
| --- | ---: |
| Peak resident memory | 41.53 MiB |
| Full and incremental checkpoints | 5 and 28 |
| Final full segment | 302,822,487 bytes |
| Secondary index alone | 146,522,112 bytes in 2,235 pages |
| Cumulative new segment bytes | 1,064,171,597 |
| Load plus checkpoints | 21.75 s |
| Read-only open | 180 ms |
| 1,024 verified SQL lookups | 72 ms |
| Cache evictions during lookups | 2,025 |
| Integrity check over all 270,336 rows | 833 ms |

Each encoded membership takes 542 bytes. The final full generation has zero pending index keys. The address-space cap excludes the OS file cache. The test deliberately bounded uncheckpointed keys by checkpointing regularly. Creating an index in one statement over an existing large table can still exhaust memory. The catalog and sparse directory remain resident. Old generations remain on disk, so cumulative segment bytes include previous full checkpoints. WAL, manifests and filesystem overhead are additional.

## History limits

The [history driver](../examples/history.rs) issued 512 insert/delete pairs with no live rows at each checkpoint. Each of the 1,024 mutations committed separately with a unique operation ID and a freshly requested sequence. [Three paired runs](history.jsonl) used PC04 for both policies, default first. The capped policy retained 64 entries per category and allowed 1 MiB per terminal delivery class. The test verified state after restart, replayed the newest receipt and checked the oldest retry without advancing the sequence.

| Median per store | Default | Limited |
| --- | ---: | ---: |
| Segment after 512 operations, bytes | 163,815 | 25,075 |
| Segment after 1,024 operations, bytes | 327,982 | 25,178 |
| Retained receipts / events / audit entries | 1,024 / 1,024 / 514 | 64 / 64 / 64 |
| Reopen in same process, ms | 3.026 | 0.387 |
| Combined write loops, seconds | 6.087 | 7.778 |

The limited policy evicted 960 receipts and 451 audit entries, including the effect of auditing the policy change. A retry of the oldest operation returned `RECEIPT_EXPIRED`. Write times varied substantially, from 5.811 to 6.638 seconds for defaults and 6.029 to 10.301 seconds with limits. These short sequential trials do not isolate retention CPU cost from sync and scheduling delays. Delivery and approval behavior is covered in tests. No webhooks or approvals were created in this workload. See [retention and client migration](../docs/operations.md#history-limits-and-safe-retries).

## Reproduce

The measurements used Rust 1.100.1 release builds, Ubuntu 24.04 under WSL on the [development machine](README.md), the embedded engine, normal durable synchronization, one client and temporary stores on the Linux filesystem. OS caches were left warm. All reported runs completed with their correctness assertions enabled. CPU, allocation counts, device-level writes, tail latency and cold-cache behavior were unmeasured. The two comparison drivers ran without the scale test's process limit.

Run from the repository root in Bash. Allow several GiB of temporary disk and use a disk-backed temporary volume. The limit applies only to the last executable.

```sh
cargo build --locked --release --no-default-features --example indexed --example history --example index_scale
for run in 1 2 3
do
    target/release/examples/indexed
done
for run in 1 2 3
do
    target/release/examples/history
done
(ulimit -v 131072 && target/release/examples/index_scale)
```

For PC03, use a separate checkout at the linked revision, copy only `examples/indexed.rs` from this version, build with `cargo build --locked --release --no-default-features --example indexed` and repeat the first loop. Each output line is a separate JSON record.

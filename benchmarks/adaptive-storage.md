# Adaptive row pages and shared memory

[Raw samples](adaptive-storage.jsonl) and [test harness](../tests/adaptive_storage.rs). Run with Rust and Cargo 1.100.1 in a release checkout.

```sh
cargo test --release --locked --test adaptive_storage
cargo test --release --locked --test adaptive_storage -- --ignored --nocapture --test-threads=1
```

Windows x64 and Ubuntu 24.04 x64 under WSL on the same development machine. Embedded engine, default durability, temporary local files, no cache flush. Platforms ran sequentially after release compilation. Each row gives median wall time over three fresh stores or groups. Policy order rotates across repeats. Byte counts are identical across repeats and platforms. They measure engine I/O, excluding filesystem and device amplification.

## Sparse checkpoint workload

Seed 2,048 rows with integer primary keys and 1,024-byte text bodies and checkpoint once before timing. Each of 12 rounds changes one integer on eight rows in a single transaction and checkpoints. Repeated keys are 256 apart. Moving keys advance by 79 modulo 256 within each range. The timer includes transactions, stats collection and all 12 checkpoints, including the periodic full consolidation. Reopen, verify integrity and check updated values after timing.

| Keys | Row layout | Segment bytes | Row frame bytes | Windows ms | Ubuntu ms |
|---|---|---:|---:|---:|---:|
| Repeated | Standard | 9,998,153 | 8,036,808 | 587.11 | 467.37 |
| Repeated | Small | 5,230,773 | 2,947,416 | 530.39 | 436.68 |
| Repeated | Adaptive | 5,990,782 | 3,862,050 | 588.90 | 415.88 |
| Moving | Standard | 10,001,643 | 8,036,808 | 542.08 | 522.89 |
| Moving | Small | 5,233,851 | 2,947,416 | 516.56 | 426.98 |
| Moving | Adaptive | 7,341,756 | 5,145,108 | 589.41 | 459.35 |

Adaptive placement reduced total segment bytes by 40.1% for repeated keys and 26.6% for moving keys. Each run switched once. That checkpoint cost 696,259 and 696,391 bytes respectively, included above. Untouched pages retained their prior shape. The 96 updates added 11,716 WAL bytes in every layout. Smaller pages increased final directory size from 34 to 256 pages and charged metadata from 2,890 to 21,760 bytes. The fixed small policy wrote the fewest bytes in both sparse cases.

Ubuntu adaptive medians improved by 11–12%. Windows adaptive medians were 0.3% and 8.7% slower. Timing varies across these short samples. Keep standard as the default. Measure dense updates and scan-heavy workloads before choosing a different policy. A next experiment is to incorporate expected page reuse and directory headroom into the decision.

## Shared memory workload

Three simultaneous open stores each receive 512 rows, checkpoint and perform two passes of 64 spaced point reads. Work runs sequentially across stores. Both groups allow 2 MiB of metadata. The loose group allows 8 MiB each of cache and dirty bodies. The tight group allows 128 KiB and 256 KiB respectively.

| Group | Peak charged dirty bytes | Peak charged cache bytes | Spill bytes | Page read bytes | Windows ms | Ubuntu ms |
|---|---:|---:|---:|---:|---:|---:|
| Loose | 1,615,872 | 1,651,200 | 0 | 1,645,056 | 166.37 | 132.78 |
| Tight | 261,948 | 118,250 | 1,353,924 | 17,598,672 | 181.29 | 148.83 |

The tight budget cut peak charged dirty bytes by 84% and cache bytes by 93%. It raised page reads by 10.7×. Peak metadata was 94,461 bytes for both. These are separate accounting peaks, not process RSS. The test deliberately overcommits the cache. Stores cannot evict each other's retained pages. A separate concurrent test checks group ceilings and release after close.

## Checks

Both platforms passed 93 unit tests and 158 integration tests across 24 selected suites including the new five storage checks. The two ignored workload tests ran separately as shown above. The separate WAL smoke test also passed. Its small/full p95 was 3,017/5,355 µs on Windows and 11,447/10,038 µs on Ubuntu. The WAL runs overlapped other development work and are unsuitable for isolated performance comparisons.

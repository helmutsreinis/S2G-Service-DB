# Concurrent writes on a million-row inventory

Two changes reduce the cost of a point update after analytical scans. First, the in-memory column directory shares untouched batches across snapshots. Second, Windows servers with adaptive group commit enabled and no fixed wait default to at most 64 requests per flush. Explicit limits, non-adaptive grouping and embedded library defaults are unchanged. See [server controls](../docs/operations.md) and [Studio settings](../docs/studio.md).

## Unpaced writes

These are individual durable commits per second. Each step ran for 30 seconds with separate keys and no client think time, pacing or retries. The [previous measurements](concurrency-tls.md) came from earlier trials. PostgreSQL figures in the tables come from this rerun. Results describe the warm column-cache case. A competing log preview consumed CPU in the earlier Node.js saturation run, so its historical speedup is approximate. The new PostgreSQL comparison uses fresh trials.

| Driver | Writers | PulseDB before | PulseDB now | PostgreSQL now | PulseDB p95 / p99 (ms) | PostgreSQL p95 / p99 (ms) |
|---|---:|---:|---:|---:|---:|---:|
| .NET | 16 | 1,354 | 4,566 | 2,899 | 4.05 / 5.62 | 6.26 / 8.42 |
| .NET | 32 | 1,571 | 7,868 | 5,671 | 4.70 / 6.49 | 6.24 / 7.73 |
| .NET | 64 | 1,488 | 11,048 | 10,784 | 8.14 / 8.88 | 6.82 / 8.72 |
| Node.js | 16 | 1,183 | 3,550 | 2,764 | 7.02 / 7.65 | 6.12 / 25.31 |
| Node.js | 32 | 1,316 | 5,610 | 5,762 | 7.85 / 8.89 | 6.24 / 7.41 |
| Node.js | 64 | 1,122 | 9,028 | 10,858 | 9.12 / 10.52 | 7.03 / 8.50 |

At 32 writers the .NET result was 39% above PostgreSQL. At 64, the .NET rate was within 3% of PostgreSQL and PulseDB's p95 was higher. One trial per driver and engine is insufficient to establish a consistent lead at that margin. Node.js reached 97% of PostgreSQL throughput at 32 writers and 83% at 64. Its PulseDB groups averaged 36 frames per flush at 64 writers, compared with 51 for .NET. The counters alone cannot explain why fewer requests arrived together.

## Where throughput improved

The old snapshot clone copied every batch's column handle vector for each change. In this fixture, one quantity increment could visit about 3,900 cached batches even though only one batch changed. The new persistent directory shares branches across snapshots. A point update copies one directory path, the touched batch's references and the modified column chunk. Older readers keep their versions. Inserts, splits and removals preserve sorted key order.

A separate .NET run used the new directory with the original 32-request ceiling. The 64-writer rate rose from the earlier 1,488 to 8,226 commits/s before changing the group limit. Raising that ceiling to 64 added another 34%. At 16 and 32 writers the two ceilings gave nearly identical results.

| Run | Writers | Commits/s | Frames/flush | Preparation µs/frame | Sync ms/flush | p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| .NET, cap 32 | 16 | 4,557 | 15.93 | 24.52 | 2.639 | 4.05 |
| .NET, cap 32 | 32 | 7,899 | 31.76 | 22.22 | 2.638 | 4.70 |
| .NET, cap 32 | 64 | 8,226 | 31.99 | 27.91 | 2.642 | 8.61 |
| .NET, cap 64 | 16 | 4,566 | 15.92 | 24.48 | 2.634 | 4.05 |
| .NET, cap 64 | 32 | 7,868 | 31.73 | 22.30 | 2.647 | 4.70 |
| .NET, cap 64 | 64 | 11,048 | 51.31 | 21.48 | 2.646 | 8.14 |
| Node.js, cap 64 | 16 | 3,550 | 12.47 | 31.16 | 2.594 | 7.02 |
| Node.js, cap 64 | 32 | 5,610 | 20.11 | 25.79 | 2.628 | 7.85 |
| Node.js, cap 64 | 64 | 9,028 | 36.05 | 23.12 | 2.654 | 9.12 |

Counters are deltas from PulseDB write_stats outside the timed interval. The summary checks the number of frames against the total client acknowledgements. Sync latency is the mean per physical flush. Preparation excludes waiting in the queue. Every frame is still validated against its predecessor in FIFO order. WAL sync must succeed before publishing the group and sending successful replies. The PC17 encoding, WAL sync mechanism, checkpoint format and recovery rules are unchanged.

## Analytical and mixed workloads

Each pair below shows **PulseDB / PostgreSQL**. Inventory uses 16 readers issuing the [three inventory queries](analytics.sql). The grouping control uses [a separate query set](analytics-groups.sql) on a fixed-size fixture. Mixed traffic uses 12 inventory readers plus four writers paced to roughly 100 total commits/s for eight seconds. Each engine completed 800 writes per trial. The mixed test measures latency at a fixed offered load.

| Driver | Rows | Inventory q/s | Inventory p95 ms | Group control p95 ms | Mixed reads/s | Mixed read p95 ms | Mixed write p95 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| .NET | 32,768 | 4427.07 / 1061.11 | 4.43 / 25.43 | 4.62 / 9.49 | 3784.21 / 883.27 | 4.08 / 24.08 | 18.45 / 20.09 |
| .NET | 262,144 | 1348.04 / 87.97 | 12.92 / 411.29 | 3.99 / 11.47 | 914.92 / 90.79 | 19.57 / 255.69 | 18.31 / 32.14 |
| .NET | 1,000,000 | 417.60 / 32.68 | 40.82 / 766.26 | 10.70 / 9.20 | 300.89 / 29.78 | 42.21 / 598.64 | 18.57 / 38.79 |
| Node.js | 32,768 | 4474.23 / 1047.85 | 4.77 / 31.39 | 3.83 / 9.02 | 3647.96 / 1038.83 | 4.40 / 18.75 | 21.24 / 13.24 |
| Node.js | 262,144 | 1095.59 / 88.48 | 17.43 / 411.31 | 5.82 / 12.31 | 877.90 / 91.10 | 17.75 / 310.50 | 22.61 / 7.40 |
| Node.js | 1,000,000 | 374.23 / 31.08 | 46.96 / 784.98 | 11.65 / 9.61 | 256.16 / 28.33 | 57.63 / 621.76 | 21.19 / 6.59 |

The million-row inventory p95 remained under 50 ms for both drivers (96 samples each). Against the previous mixed trials, .NET read p95 fell from 50.48 to 42.21 ms. Node.js rose from 50.32 to 57.63 ms and its mixed write p95 rose from 17.18 to 21.19 ms. The Node.js mixed result warrants a longer repeat. The fixed-size grouping control also had lower PostgreSQL p95 on both million-row runs.

## How to repeat

Windows loopback with synthetic data only. See the [fixture and checks](scale-tls.md) and [launcher commands](concurrency-tls.md). Both stacks used TLS with a pinned PulseDB certificate and PostgreSQL server identity verification using the fixture CA. PostgreSQL 16.16 reported TLS 1.3, fsync, synchronous_commit and full_page_writes enabled, with fsync_writethrough. PulseDB used adaptive grouping and a 256 MiB scan cache. The drivers were PulseDB.Data and Npgsql 10.0.4 on .NET 10.0.16, and the PulseDB native pool and pg 8.23.1 on Node.js 22.15.1.

Run the saturation commands at one million rows with BENCH_GROUP_MAX unset. To reproduce the control, repeat .NET saturation with BENCH_GROUP_MAX=32. The saturation steps ran in ascending order, one connection per writer, one outstanding increment per connection, each writer using its own row. The harness checks final quantities by writer and restores them. It verifies the aggregate results after the run. The two final PulseDB runs accounted for 1,250,216 acknowledged increments. These tests do not measure contention on a single row, insert-heavy transactions or power-loss survival.

Repeat the ordinary scale commands at 32,768, 262,144 and 1,000,000 rows. The .NET trials started with PostgreSQL at the smallest and largest size and PulseDB at the middle size. Node.js used the reverse order. Saturation started with PulseDB for .NET and PostgreSQL for Node.js. Each number is from one trial. Cache warmth, scheduling and storage hardware can affect the results.

## Timing archive

Each CSV ends in either `pulse-timings.csv` or `pg-timings.csv`. The two final saturation trials are `w64net` and `w64node`. The .NET control with a 32-frame cap is `wbase`. Scale trials use `w` for .NET and `wn` for Node.js, followed by `32`, `262` or `1m` for the inventory size. Each record describes one timed operation. Latency, elapsed completion time (mixed trials only) and total test window use microseconds. The window is repeated for each operation in the same step. For throughput, divide the number of operations in a step by its window in seconds. Filter by provider, workload and client count first.

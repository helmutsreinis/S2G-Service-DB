# Million-row analytics and writer saturation over TLS

For the subsequent engine changes and new measurements, see [write scaling with 16–64 writers](write-scaling-tls.md).

## Warm inventory scans

With 16 readers the .NET PulseDB driver reached **45.87 ms p95**, down from [93.40 ms](scale-tls.md) at the same size. Throughput rose from 202.4 to 425.5 queries/s. Each trial uses the same [three inventory statements](analytics.sql), including the grouped product calculation. The results are for repeated requests on the same small set of statements. Unique predicates or frequently changing snapshots leave fewer opportunities to share work.

| Client | Rows | PulseDB q/s | PostgreSQL q/s | PulseDB p95 (ms) | PostgreSQL p95 (ms) |
|---|---:|---:|---:|---:|---:|
| .NET | 32,768 | 3,886 | 918 | 5.30 | 30.15 |
| .NET | 262,144 | 1,165 | 84.7 | 16.81 | 344.09 |
| .NET | 1,000,000 | 425.5 | 27.8 | 45.87 | 930.74 |
| Node | 32,768 | 3,882 | 998 | 6.74 | 34.78 |
| Node | 262,144 | 919 | 82.6 | 24.73 | 304.60 |
| Node | 1,000,000 | 377.1 | 28.0 | 49.10 | 944.43 |

The two Node million-row trials in the table used opposite engine orders and recorded PulseDB p95 of 49.68 and 42.74 ms. An earlier pair recorded 44.36 and 50.84 ms while a PowerShell log preview was consuming CPU. The four trials pooled give 49.57 ms for PulseDB and 971.61 ms for PostgreSQL. This is a narrow pass on a short test, with variability between runs. The preview also overlapped the Node 32,768-row run, driver comparison, Node saturation and part of the .NET scale sweep. Those numbers are indicative. The .NET million-row trials were completed before the preview.

A cold first statement and an already populated column cache behave differently. At one million rows the first .NET statement took 202.95 ms on PulseDB and 102.09 ms on PostgreSQL, including column population on PulseDB. File system caches were left intact. The separate 8,192-row text and UUID grouping control at 16 clients measured 15.11 ms p95 on PulseDB and 11.15 ms on PostgreSQL with the large .NET fixture. PulseDB's prior control measured 9.92 ms. This control does not use the new integer reduction path.

## Million-row mixed traffic

Twelve clients cycle through the inventory statements. Four other clients each increment one separate inventory record on a 40 ms schedule. The target is 100 commits/s in total. Both engines sustained the schedule. The write timings exclude scheduled delays. The harness verifies monotonic changes, unchanged fields and final counters.

| Client | Engine | Reads/s | Read p95 (ms) | Write p95 (ms) | Write p99 (ms) |
|---|---|---:|---:|---:|---:|
| .NET | PulseDB | 297.5 | 50.48 | 16.09 | 20.50 |
| .NET | PostgreSQL | 24.6 | 848.98 | 45.17 | 63.82 |
| Node | PulseDB | 272.7 | 50.32 | 17.18 | 21.43 |
| Node | PostgreSQL | 26.8 | 778.65 | 6.68 | 10.47 |

The 50 ms target applies to read-only inventory queries. Mixed p95 still slightly exceeded 50 ms on both PulseDB clients. On this host the Node/PostgreSQL pairing handled the paced updates with considerably lower latency than Node/PulseDB.

## Unpaced writer saturation

One 30-second step per engine at each level, in ascending order, with the million-row inventory already checkpointed and scanned. Each client owns a different primary key, issues one quantity increment at a time, and waits for the autocommit acknowledgement. Rates include draining the last in-flight commands. There is no think time, batching by the client, retry or rate cap. Every counter had to equal its lane's acknowledged operations before resetting for the next step. Affected row counts and post-run cross-engine aggregates also passed.

| Client | Writers | PulseDB commits/s | PostgreSQL commits/s | PulseDB p95 / p99 (ms) | PostgreSQL p95 / p99 (ms) |
|---|---:|---:|---:|---:|---:|
| .NET | 16 | 1,354 | 2,871 | 15.04 / 18.51 | 6.18 / 9.43 |
| .NET | 32 | 1,571 | 5,529 | 25.82 / 29.52 | 6.62 / 9.41 |
| .NET | 64 | 1,488 | 10,105 | 49.57 / 57.72 | 8.26 / 13.35 |
| Node | 16 | 1,183 | 2,931 | 16.27 / 19.86 | 6.10 / 7.80 |
| Node | 32 | 1,316 | 5,653 | 29.24 / 33.68 | 6.51 / 8.11 |
| Node | 64 | 1,122 | 9,909 | 73.93 / 98.61 | 8.11 / 11.08 |

PulseDB peaked at 32 writers with both drivers. PostgreSQL continued scaling through 64. Use 16 as a starting point for latency-sensitive writes on this host and measure before raising the connection count. These are brief saturation tests with distinct keys. They do not measure multiple writers on one row, recovery under power loss or sustained background checkpoint pressure.

## Node driver comparison

Node 22.15.1 can now use 1–64 connections in a PulseDB pool. The default stays at four. Request framing uses one output buffer. For ordinary replies without a potentially unsafe integer, parsing skips the per-value JSON reviver. Lossless mode still examines every number token. The native tests cover pinned certificates, rejected unsafe numbers, large integers, short decimal values, non-ASCII text, rollback and lost replies.

On the same PulseDB release, four connections ran each result size in old/new/new/old order. Each pass included 32 untimed warm-ups. The earlier driver was taken from commit 7062fe6. Rates below are the mean of the two trials per version, and p95 is pooled. These measurements isolate client version changes within a complete end-to-end request.

| Result | Calls per version | Old q/s | New q/s | Old p95 (ms) | New p95 (ms) |
|---|---:|---:|---:|---:|---:|
| 18 rows, 2 columns | 10,000 | 710 | 721 | 6.35 | 6.24 |
| 512 rows, 5 columns | 2,000 | 257 | 603 | 18.37 | 8.84 |

## Setup and sample sizes

These are local Windows loopback measurements on synthetic data. The [scale methodology](scale-tls.md) describes the generated rows, first-use order, checks and workload. Both client stacks used TLS. .NET 10.0.16 used PulseDB.Data and Npgsql 10.0.4. Node 22.15.1 used the native PulseDB pool and pg 8.23.1. PulseDB checked the pinned certificate. PostgreSQL 16.16 used the fixture CA with identity verification. PostgreSQL reported TLS 1.3, fsync, synchronous_commit, full_page_writes and fsync_writethrough. PulseDB used adaptive group commit and a 256 MiB scan allowance. PC17 was unchanged.

The .NET launcher created and verified both stores. In Node mode, it passed temporary credentials through the child process's standard input and obtained untimed reference results. Node sent the timed SQL itself. The harness checked normalized results, every writer's final quantity, all 8,192 control rows and per-category counts and weighted sums for large inventories. These checks do not compare a million rows individually. The 32,768-row fixture was compared in full.

The million-row .NET run used two trials with engine order reversed. PulseDB's individual 16-reader p95 values were 37.09 and 47.70 ms. Each trial had 96 timed requests at this concurrency. The smaller scale points used one trial per stack at each size. Each client executed 150, 18 or 6 inventory calls as row count increased. Throughput figures use the median of trial rates. Latencies use pooled nearest-rank percentiles. Connection setup, authentication and TLS handshakes were outside timing.

For a separate check, the original .NET read-only benchmark ran three times at 32,768 rows with default scan settings and PostgreSQL open_datasync, following the [original protocol](analytics-tls.md). PulseDB reached 4,308 q/s at 4.74 ms p95 for 16 readers versus PostgreSQL's 1,047 q/s at 25.45 ms. The grouping suite measured 5,903 q/s at 4.45 ms p95 versus 2,528 q/s at 9.30 ms.

## Reproduce

From the repository root, follow the [build steps](analytics-tls.md#reproduction), install the locked dependencies under tools/postgresql with npm ci, and run sequentially in a shell without DATABASE_URL. Node 22 or newer is required. Repeat with pg as the first provider for reversed order. Node mode requires the repository root as the working directory.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
dotnet $driver $server $pg pulse 1000000 > dotnet.log
dotnet $driver $server $pg pulse 1000000 node > node.log
dotnet $driver $server $pg pulse 1000000 saturate > dotnet-writes.log
dotnet $driver $server $pg pg 1000000 node-saturate > node-writes.log
node drivers/dotnet/Analytics/scale.mjs dotnet.log
node drivers/dotnet/Analytics/scale.mjs node.log
node drivers/dotnet/Analytics/saturation.mjs dotnet-writes.log
node drivers/dotnet/Analytics/saturation.mjs node-writes.log
```

For the client-only comparison, supply a trusted local copy of the previous driver. Each command creates a new temporary synthetic storefront.

```powershell
git show 7062fe6:drivers/node/index.mjs | Set-Content -Encoding utf8 .run/node-before.mjs
node drivers/node/benchmark.mjs $server .run/node-before.mjs small
node drivers/node/benchmark.mjs $server .run/node-before.mjs
```

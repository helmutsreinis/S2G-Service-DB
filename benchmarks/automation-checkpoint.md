# S2G-Pulse-Web automation on PulseDB and PostgreSQL

Four paired .NET 10 runs used [S2G-Pulse-Web main at 47b7306](https://github.com/helmutsreinis/S2G-Pulse-Web/commit/47b730634f5bb16ebb8152f44b9b72d2adb24bad) and a local PulseDB build based on `fa63c2f` with the [checkpoint and read changes](checkpoint-reads.md). The Git remote and clean local checkout matched. All four paired runs passed. Each database passed 27 workload checks and nine SQL checks per trial.

**Most useful result for Studio and Automation** — loading one complete editor graph took 2.15 ms at p95 on PulseDB versus 3.04 ms on PostgreSQL. Loading the personal workflow list with 50 workflows and 200 nodes took 14.14 ms versus 5.62 ms. PostgreSQL handled that list 2.43× as often per second. It won that test in all four pairs.

**Concurrent writes** — PulseDB delivered 73% more counter updates and 53% more independent lease renewals per second. The four-writer counter p99 was worse at 16.17 ms versus 11.29 ms. Single lease renewal throughput was within 1%.

## Writes

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 100 | 250.2 | 248.6 | +0.7% | 4.10 / 4.58 / 4.97 | 4.10 / 4.49 / 5.03 |
| EF tracked save | 100 | 243.3 | 211.9 | +14.8% | 4.15 / 4.66 / 5.73 | 4.63 / 5.59 / 5.86 |
| Four counter writers | 240 | 799.8 | 461.4 | +73.3% | 4.15 / 5.16 / 16.17 | 7.72 / 8.24 / 11.29 |
| Serial lease renewals | 240 | 242.9 | 228.1 | +6.5% | 4.08 / 4.92 / 6.76 | 4.33 / 5.30 / 7.27 |
| Four concurrent lease renewals | 240 | 904.6 | 592.5 | +52.7% | 4.08 / 6.09 / 9.01 | 7.43 / 7.91 / 11.82 |

## Reads and workflow execution

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Query Builder node and result mapping | 160 | 1835.0 | 1620.3 | +13.3% | 0.49 / 0.68 / 1.25 | 0.49 / 0.94 / 1.48 |
| Workflow execution lookup | 400 | 2193.4 | 1695.8 | +29.3% | 0.42 / 0.64 / 0.88 | 0.55 / 0.86 / 1.20 |
| Workflow with four nodes | 160 | 1450.5 | 1112.8 | +30.4% | 0.65 / 0.94 / 1.36 | 0.83 / 1.28 / 1.62 |
| Workflow with nodes by primary key | 160 | 1482.0 | 1254.1 | +18.2% | 0.62 / 0.92 / 1.31 | 0.75 / 1.09 / 1.32 |
| Full editor graph | 80 | 640.0 | 419.6 | +52.5% | 1.48 / 2.15 / 3.62 | 2.29 / 3.04 / 4.75 |
| Full graph via snapshot and split loads | 80 | 383.3 | 434.8 | -11.8% | 2.41 / 3.62 / 7.88 | 2.19 / 3.09 / 4.04 |
| 20 recent workflows | 160 | 1075.5 | 1388.3 | -22.5% | 0.87 / 1.22 / 1.50 | 0.69 / 0.92 / 1.18 |
| Top 10 workflows joined to executions | 120 | 1049.2 | 1117.2 | -6.1% | 0.90 / 1.26 / 1.64 | 0.83 / 1.25 / 1.43 |
| Group counts and totals by status | 80 | 2191.5 | 1263.8 | +73.4% | 0.43 / 0.58 / 1.42 | 0.72 / 1.09 / 1.70 |
| 50 personal workflows with 200 nodes | 40 | 86.8 | 210.8 | -58.8% | 11.77 / 14.14 / 14.86 | 4.63 / 5.62 / 6.34 |

Each entry is the median of four trial summaries, averaging the middle two. The percentage is the ratio of median throughputs minus one. Positive favors PulseDB. Latencies are medians of the four nearest-rank percentiles. Each test has 12 warm-ups per provider per trial. A high percentile on 40 samples is sensitive to individual outliers.

## Variation between trials

Rates are operations per second, in **PulseDB / PostgreSQL** order. PulseDB ran first in trials 1 and 3. PostgreSQL ran first in trials 2 and 4.

| Workload | Trial 1 | Trial 2 | Trial 3 | Trial 4 |
|---|---:|---:|---:|---:|
| Lease renewal | 295.4 / 292.8 | 310.0 / 294.7 | 190.8 / 186.7 | 205.0 / 204.3 |
| EF tracked save | 288.6 / 221.3 | 290.1 / 239.0 | 198.1 / 188.7 | 195.4 / 202.5 |
| Four counter writers | 960.8 / 610.5 | 1023.8 / 551.2 | 586.6 / 369.1 | 638.7 / 371.7 |
| Serial lease renewals | 304.7 / 291.8 | 280.6 / 259.8 | 191.3 / 184.9 | 205.3 / 196.3 |
| Four concurrent lease renewals | 1037.6 / 719.9 | 1071.3 / 735.2 | 771.7 / 465.1 | 748.6 / 376.6 |
| Query Builder node and result mapping | 1446.0 / 1939.1 | 2141.6 / 1427.4 | 1630.4 / 1813.1 | 2039.6 / 1393.6 |
| Workflow execution lookup | 2125.4 / 1677.6 | 2325.0 / 1760.9 | 2198.0 / 1569.1 | 2188.9 / 1714.1 |
| Workflow with four nodes | 1337.7 / 1047.7 | 1431.7 / 1155.1 | 1477.2 / 1107.6 | 1469.4 / 1117.9 |
| Workflow with nodes by primary key | 1461.3 / 1241.2 | 1544.0 / 1276.8 | 1417.7 / 1127.4 | 1502.7 / 1267.0 |
| Full editor graph | 491.3 / 445.7 | 733.5 / 428.2 | 546.4 / 410.9 | 741.0 / 365.4 |
| Full graph via snapshot and split loads | 333.8 / 449.9 | 448.2 / 455.5 | 335.1 / 419.6 | 431.5 / 405.8 |
| 20 recent workflows | 1229.0 / 1402.5 | 1086.7 / 1405.4 | 779.9 / 1238.4 | 1064.4 / 1374.2 |
| Top 10 workflows joined to executions | 1058.0 / 1077.9 | 1056.4 / 1141.4 | 730.9 / 1119.3 | 1041.9 / 1115.1 |
| Group counts and totals by status | 2236.5 / 1304.2 | 2204.4 / 1265.7 | 1628.1 / 1244.7 | 2178.6 / 1262.0 |
| 50 personal workflows with 200 nodes | 68.5 / 233.9 | 103.0 / 219.4 | 70.5 / 202.1 | 103.8 / 186.2 |

Order effects matter. The Query Builder node was faster for whichever provider ran second in all four pairs. EF tracked saves favored PulseDB in three pairs. Both engines had lower concurrent write rates in the last two pairs. The full graph, personal list and four-writer throughput comparisons all held their direction across the four runs.

## What was measured

The [automation harness](../drivers/dotnet/Automation/Automation.csproj) compiled the linked repository’s workflow entities, lease service, node execution manager, Query Builder and PostgreSQL node code. The [fixture adapter](../drivers/dotnet/Automation/FixtureQueryNode.cs) supplies disposable connections and sends the builder’s SQL with bound parameters through each driver. The [EF fixture](../drivers/dotnet/Automation/ApplicationDbContext.cs) maps a subset of the application. This measures database-facing paths, excluding ASP.NET startup, HTTP requests, the full application schema and external actions. It does not establish that the entire web application can switch providers unchanged.

Each provider started with 1,000 workflows for 20 owners, 4,000 nodes, 3,000 connections, 1,000 executions and 1,000 small canvas assets. A full graph includes incoming and outgoing links and the asset. The split path uses multiple loads under a consistent transaction. The four concurrent writers use independent keys. The harness checks final counters and all four lease fences. Both providers returned fence 64 after serial renewals and 127 after parallel renewals. SQL checks covered quoted names, LIKE with ESCAPE, IN with a list, IN with a subquery, ILIKE, a CTE, a window function, JSONB and aggregate FILTER.

Windows NTFS, .NET 10.0.16 and EF Core 10 ran over loopback. PulseDB used a pinned TLS certificate and adaptive group commit. Each PostgreSQL 16.16 fixture verified TLS 1.3, `fsync=on`, `synchronous_commit=on`, `full_page_writes=on` and `wal_sync_method=fsync_writethrough` before and after the main workload. There were no connections to deployed application databases.

## Where to investigate next

PulseDB’s separate server-side profile of a similar wide owner join recorded p50 between 2.37 and 2.92 ms. The personal list measured through EF had median p50 of 11.77 ms. Those are different tests. Measure the same query across result encoding, transport, driver decoding and EF object construction before assigning the difference to a specific layer. Compare a summary projection with the full graph when the list screen needs only names and counts.

## Reproduction

Follow the [automation setup](../drivers/dotnet/Automation/README.md) with the pinned S2G checkout as a sibling. Rebuild the .NET project and use the local release engine. Set `$server` to its path and `$pg` to the PostgreSQL 16 binary directory. Run from the repository root in an isolated shell.

```powershell
$env:DATABASE_URL = $null
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
$env:BENCH_ADAPTIVE = '1'
$env:BENCH_PROFILE = '1'
$env:BENCH_WRITES_ONLY = '0'
$env:BENCH_LONG_WRITES = '0'
$env:BENCH_WARM_POOL = '0'
foreach ($i in 1..4) {
    $env:PULSE_BENCH_FIRST = if ($i % 2) { 'pulse' } else { 'pg' }
    dotnet drivers/dotnet/Automation/bin/Release/net10.0/Automation.dll $server $pg *> "trial-$i.log"
    if ($LASTEXITCODE) { throw "Trial $i failed" }
}
```

[All 120 timed samples](automation-checkpoint.jsonl) · [Workload and assertions](../drivers/dotnet/Automation/Workload.cs) · [TLS fixture](../drivers/dotnet/Automation/PgFixture.cs)

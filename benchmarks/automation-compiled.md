# S2G personal workflow loading over TLS

In the first four pairs, the median cold p95 for PulseDB fell from **11.90 to 6.04 ms** (49% lower). PostgreSQL reached **5.16 ms** under the same runtime settings. PulseDB cleared 7 ms in three of four runs and PostgreSQL in four. Four further runs all cleared the target. Across all eight runs, the pooled PulseDB p95 was **7.08 ms**, just over target. The first request still takes much longer.

## First 40 personal lists with zero warmups

Each provider has already initialized its EF model and connection pool, created the schema, seeded data and checked counts. The timer starts before the first list query. It includes a new context, materialization, tracking, validation and disposal each time. It excludes fixture setup (see `init_ms`). No list is read during preparation. The [raw cold timings](automation-compiled-cold.jsonl) include every load in order.

Timings and rates show medians of per-run results. Time is in milliseconds. “First” starts after preparation. “Combined” adds preparation to the first request. The rate includes both. Medians are calculated independently, so the two median costs may not sum to the combined median.

| Profile | Database | p50 | p95 | Runs below 7 ms p95 | Prep | First | Combined | Lists/s incl. prep |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Default | PulseDB | 7.92 | 11.90 | 0/4 | 0.00 | 106.95 | 106.95 | 86.2 |
| Default | PostgreSQL | 5.84 | 11.88 | 0/4 | 0.00 | 116.14 | 116.14 | 100.8 |
| Preparation only | PulseDB | 7.93 | 11.49 | 0/2 | 82.21 | 82.00 | 164.21 | 93.8 |
| Preparation only | PostgreSQL | 5.81 | 10.20 | 0/2 | 99.67 | 76.85 | 176.52 | 95.5 |
| Runtime only | PulseDB | 5.08 | 8.85 | 0/2 | 0.00 | 183.83 | 183.83 | 98.3 |
| Runtime only | PostgreSQL | 5.02 | 11.47 | 0/2 | 0.00 | 279.23 | 279.23 | 75.8 |
| Server + prepared | PulseDB | 4.88 | 6.04 | 3/4 | 120.05 | 91.68 | 212.35 | 104.3 |
| Server + prepared | PostgreSQL | 4.07 | 5.16 | 4/4 | 196.02 | 99.51 | 295.52 | 91.2 |
| Server + prepared + ReadyToRun | PulseDB | 8.08 | 10.78 | 0/4 | 45.43 | 75.55 | 120.98 | 89.7 |
| Server + prepared + ReadyToRun | PostgreSQL | 7.81 | 10.82 | 0/4 | 52.12 | 86.53 | 138.31 | 91.3 |

### Provider order and startup cost

The first six time columns are p95 in ms. The final three show the first PulseDB request including preparation in ms. PG means PostgreSQL.

| Run | First provider | Default Pulse | Default PG | Server Pulse | Server PG | ReadyToRun Pulse | ReadyToRun PG | First default | First server | First ReadyToRun |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | PulseDB | 16.05 | 12.61 | 8.94 | 4.98 | 10.81 | 11.09 | 155.25 | 327.24 | 139.64 |
| 2 | PostgreSQL | 7.30 | 8.92 | 5.76 | 6.11 | 10.14 | 10.54 | 45.75 | 91.94 | 102.32 |
| 3 | PulseDB | 14.85 | 11.14 | 6.08 | 4.53 | 11.11 | 10.04 | 167.27 | 334.07 | 152.74 |
| 4 | PostgreSQL | 8.95 | 15.90 | 6.00 | 5.33 | 10.74 | 11.81 | 58.66 | 97.46 | 96.07 |

The first provider pays for shared .NET initialization. When PulseDB went first, server p95 was 8.94 and 6.08 ms. The initial request including preparation took 327 and 334 ms respectively. The nearest-rank p95 is observation 38 of 40 after sorting. Charging preparation to the slowest load leaves p95 unchanged. This test measures an early series of queries and cannot establish a first-request p95.

Median process allocation during the 40 PulseDB loads fell from 24.51 to 22.89 MB. GC pauses fell from 6.345 to 1.79 ms. Those counters exclude preparation and include background work. They do not measure retained memory.

Preparation alone and the server runtime alone both missed 7 ms in their two control runs. The combined profile was fastest in the initial comparison. With only two observations per control, the size of each contribution remains uncertain.

## Cold confirmation with the prepared query

A background directory listing overlapped the end of the standard suite, the single-change controls and the first ReadyToRun series. After it finished, I ran four additional matched pairs with no concurrent tests or builds. Both builds used server GC, disabled tiering and prepared the same query. [Confirmation timings](automation-compiled-confirm.jsonl) are separate from the initial measurements.

| Build | Database | Four p95 results in order (ms) | Median p95 | Below 7 ms | First incl. prep (ms) | Lists/s incl. prep |
|---|---|---|---:|---:|---:|---:|
| Server | PulseDB | 5.64 / 5.99 / 6.92 / 6.54 | 6.26 | 4/4 | 211.80 | 107.1 |
| Server | PostgreSQL | 5.38 / 5.37 / 5.13 / 4.76 | 5.25 | 4/4 | 285.71 | 94.5 |
| Server + ReadyToRun | PulseDB | 7.71 / 7.60 / 8.05 / 7.04 | 7.66 | 0/4 | 106.92 | 112.8 |
| Server + ReadyToRun | PostgreSQL | 9.22 / 6.98 / 7.15 / 8.26 | 7.70 | 1/4 | 111.65 | 111.8 |

Across both series with server GC, tiering disabled and the prepared query, PulseDB passed in 7 of 8 runs and PostgreSQL in 8 of 8. The median of those eight p95s was 6.04 vs 5.23 ms. Pooling 320 loads per provider, with preparation charged to the first of every 40, gives a different answer. The 304th sorted sample was 7.0832 ms on PulseDB and 6.1117 ms on PostgreSQL. PulseDB had 303 of 320 requests under 7 ms. The full distribution narrowly missed the target.

For a long-running service that prioritizes p95, use the prepared query with the server profile and budget for initialization before accepting requests. ReadyToRun cut the confirmation median for preparation plus the first PulseDB request from 211.80 to 106.92 ms. Its p95 was higher in every pair. Measure the effect on CPU and memory in the deployed service before adopting either runtime profile.

## Standard workload with 12 warmups

PulseDB reached **6.87 ms p95** for a tracked list of 50 workflows with 200 nodes, compared with 10.08 ms with default LINQ and runtime settings (-31.9%) and 5.22 ms on PostgreSQL. Two of four updated runs came in under 7 ms.

Each read uses a fresh EF Core context and the same tracked collection Include. The owner rotates across 20 users. Each list must return all 50 personal workflows, ordered from most recently updated, and all four nodes per workflow. The timer includes query execution, value conversion, relationship fixup, validation and context disposal.

| Pair | Provider first | Build first | Default p95 ms | Server p95 ms | PG p95 ms | Server lists/s | PG lists/s | Under 7 ms |
|---:|---|---|---:|---:|---:|---:|---:|:---:|
| 1 | PulseDB | Default | 13.275 | 8.43 | 5.137 | 173 | 238.9 | No |
| 2 | PostgreSQL | Server | 6.89 | 7.936 | 6.015 | 156.4 | 186.9 | No |
| 3 | PulseDB | Server | 13.345 | 5.798 | 5.302 | 201.2 | 229.4 | Yes |
| 4 | PostgreSQL | Default | 5.746 | 5.449 | 4.644 | 200.4 | 232 | Yes |

## Reads compared with the default profile

Throughput is completed operations per second. PG is the PostgreSQL control paired with the server profile.

| Operation | Default | Server | Change | PG | p95 default / server / PG in ms |
|---|---:|---:|---:|---:|---:|
| 50 personal workflows with 200 nodes | 140.8 | 186.7 | +32.6% | 230.7 | 10.08 / 6.87 / 5.22 |
| Full editor graph | 741.9 | 867.2 | +16.9% | 432.7 | 1.94 / 1.48 / 2.90 |
| Full graph via snapshot and split loads | 363.2 | 463.4 | +27.6% | 451.3 | 3.55 / 2.77 / 2.70 |
| Workflow with four nodes | 1541.8 | 1749.7 | +13.5% | 1302.2 | 0.89 / 0.79 / 1.10 |
| Workflow with nodes by primary key | 1610.3 | 1817.8 | +12.9% | 1427.2 | 0.87 / 0.79 / 0.93 |
| Top 10 workflows joined to executions | 1057.3 | 1184.0 | +12.0% | 1192.9 | 1.33 / 1.16 / 1.16 |
| 20 recent workflows | 1230.3 | 1393.3 | +13.2% | 1498.3 | 1.11 / 1.00 / 0.93 |
| Query Builder node and result mapping | 1693.5 | 1735.3 | +2.5% | 1849.2 | 0.78 / 0.75 / 0.69 |

## All 15 workloads

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 100 | 305.7 | 274.3 | +11.4% | 3.17 / 3.88 / 4.53 | 3.55 / 4.24 / 4.73 |
| EF tracked save | 100 | 274.3 | 238.6 | +15.0% | 3.58 / 4.17 / 4.62 | 4.02 / 4.96 / 6.35 |
| Four counter writers | 240 | 915.0 | 597.2 | +53.2% | 3.40 / 5.80 / 13.44 | 5.34 / 5.89 / 6.87 |
| Serial lease renewals | 240 | 304.1 | 288.1 | +5.6% | 3.19 / 3.77 / 4.89 | 3.41 / 3.92 / 4.63 |
| Four concurrent lease renewals | 240 | 1109.6 | 755.3 | +46.9% | 3.36 / 4.37 / 8.39 | 5.23 / 5.55 / 6.76 |
| Query Builder node and result mapping | 160 | 1735.3 | 1849.2 | -6.2% | 0.52 / 0.75 / 1.31 | 0.51 / 0.69 / 1.11 |
| Workflow execution lookup | 400 | 2418.8 | 1965.9 | +23.0% | 0.37 / 0.52 / 0.74 | 0.47 / 0.67 / 0.94 |
| Workflow with four nodes | 160 | 1749.7 | 1302.2 | +34.4% | 0.50 / 0.79 / 1.13 | 0.70 / 1.10 / 1.30 |
| Workflow with nodes by primary key | 160 | 1817.8 | 1427.2 | +27.4% | 0.50 / 0.79 / 1.03 | 0.65 / 0.93 / 1.20 |
| Full editor graph | 80 | 867.2 | 432.7 | +100.4% | 0.97 / 1.48 / 5.16 | 2.20 / 2.90 / 8.56 |
| Full graph via snapshot and split loads | 80 | 463.4 | 451.3 | +2.7% | 2.02 / 2.77 / 4.11 | 2.08 / 2.70 / 3.34 |
| 20 recent workflows | 160 | 1393.3 | 1498.3 | -7.0% | 0.64 / 1.00 / 1.34 | 0.59 / 0.93 / 1.12 |
| Top 10 workflows joined to executions | 120 | 1184.0 | 1192.9 | -0.7% | 0.78 / 1.16 / 1.46 | 0.77 / 1.16 / 1.35 |
| Group counts and totals by status | 80 | 2404.7 | 1198.6 | +100.6% | 0.39 / 0.56 / 0.82 | 0.79 / 1.09 / 1.51 |
| 50 personal workflows with 200 nodes | 40 | 186.7 | 230.7 | -19.1% | 5.13 / 6.87 / 7.95 | 4.14 / 5.22 / 9.02 |

PulseDB had higher median throughput on 11 of 15 workloads. The [240 trial summaries](automation-compiled.jsonl) include the PostgreSQL runs for both builds.

## How to use the profiles

[PulseCompiledQuery.Prepare](../drivers/dotnet/PulseDB.EntityFrameworkCore/PulseCompiledQuery.cs) uses EF Core's compiled async collection API. One invocation at startup creates the executor and materializer without enumerating. Keep the delegate per model, dispose the setup context and pass a fresh context and the actual owner per request. There is no row cache. [Example](../drivers/dotnet/README.md#preparing-a-collection-query) and [regression checks](../drivers/dotnet/EfTests/KeyGraphs.cs).

| Raw build | Host | Query |
|---|---|---|
| `old` | Default runtime, workstation GC | Ordinary LINQ |
| `query` | Default runtime, workstation GC | Prepared |
| `runtime` | Server GC, tiered compilation disabled | Ordinary LINQ |
| `new` | Server GC, tiered compilation disabled | Prepared |
| `ready` | Same as new plus win-x64 ReadyToRun publish | Prepared |

The server profile is opt-in for the benchmark process. Both drivers use the same profile within a trial. Only the personal list uses a different query path. Differences in other workloads reflect runtime or measurement variation. ReadyToRun precompiles eligible assembly code at publish time. EF still constructs its query executor at runtime.

## Method and scope

The [benchmark harness and build instructions](../drivers/dotnet/Automation/README.md#compiled-query-and-runtime-options) use linked sources from [S2G-Pulse-Web revision 47b7306](https://github.com/helmutsreinis/S2G-Pulse-Web/commit/47b730634f5bb16ebb8152f44b9b72d2adb24bad) with a reduced EF Core 10 model on Windows NTFS and .NET 10.0.16. Data is synthetic. The full web app, production databases and workflow listeners were outside this test. Each trial starts a fresh process and disposable loopback databases. Default and server outputs used byte-identical managed harness assemblies and the same PulseDB release server.

The standard workload retained its 12 warmups and original sample counts. The separate `BENCH_COLD_PERSONAL=1` mode skips other workloads. Each mode ran four default/server pairs with alternating provider order. Default ran first in pairs 1 and 4. Server ran first in pairs 2 and 3. The two single-change controls and initial ReadyToRun trials were separate cold experiments after those pairs. The confirmation series alternated the two prepared builds, starting with ReadyToRun in pairs 1 and 4. Earlier exploratory runs are excluded. Results are medians of per-run statistics. Rates are compared before rounding. Timing variation on a shared Windows host and small sample sizes limit attribution.

PulseDB used certificate pinning and adaptive durable commits. PostgreSQL 16.16 used Npgsql VerifyFull. Each run checked TLS 1.3, `fsync=on`, `synchronous_commit=on`, `full_page_writes=on` and `wal_sync_method=fsync_writethrough` before and after the PostgreSQL workload. Each provider passed 27 checks, nine SQL comparisons and both lease fence checks in every standard run. No server, PC17 or durability code changed.

The client, ADO.NET and EF Core tests ran against local packages with the same server. The EF tests verified that preparation issued zero reads, preserved tracking and returned current results across independent contexts. The foreign-key load test used its supported 15-second setting. The release format contract suite passed frozen-image replay and restore and the PC17 power-loss matrix. The baseline export tool remained disabled.

# S2G EF key conversion and relationship fixup over TLS

**Cold-query p95 fell from 12.26 to 10.89 ms, an 11.2% improvement. The 7 ms target remains open.** Three of four paired cold results improved, but only one run finished below 7 ms. The median first request remained about 96 ms. PostgreSQL had a lower cold median latency (6.05 versus 7.39 ms) and a higher cold p95 (13.23 versus 10.89 ms).

In the original benchmark, which includes warmups and earlier queries, personal-list p95 rose 1.9% from 8.38 to 8.54 ms. Throughput fell 9.0% from 158.2 to 143.9 lists/s. The four short runs show substantial order effects. They do not establish a general speedup. Full editor graph throughput was 779.9 loads/s versus 347.0 for PostgreSQL, a 1.4% increase over the prior PulseDB build.

## Cold personal workflow loads

These separate processes run the same query immediately after seeding and checking table counts. No workflow list or editor graph is warmed first. This tests a cold EF query with an initialized provider and connection pool. The databases are running and their OS file caches may be warm. Each run includes 40 requests, and the p95 is the 38th sorted observation. The two slowest requests do not determine p95. See the [complete request timings](automation-keys-cold.jsonl).

| Pair | Provider first | Prior p95 ms | Updated p95 ms | PG p95 ms | Updated first request ms | PG first request ms |
|---:|---|---:|---:|---:|---:|---:|
| 1 | PulseDB | 17.40 | 13.56 | 10.39 | 185.10 | 67.24 |
| 2 | PostgreSQL | 7.21 | 6.78 | 15.84 | 46.45 | 160.88 |
| 3 | PulseDB | 16.98 | 13.62 | 13.86 | 146.49 | 59.46 |
| 4 | PostgreSQL | 7.55 | 8.22 | 12.60 | 46.15 | 161.57 |

| Median across cold trials | Prior PulseDB | Updated PulseDB | Paired PG |
|---|---:|---:|---:|
| First request | 96.37 ms | 96.47 ms | 114.06 ms |
| p50 | 8.59 ms | 7.39 ms | 6.05 ms |
| p95 | 12.26 ms | 10.89 ms | 13.23 ms |
| p95 when run first | 17.19 ms | 13.59 ms | 14.22 ms |
| p95 when run second | 7.38 ms | 7.50 ms | 12.13 ms |

When PulseDB ran first, its cold p95 improved by 21.0%. When it ran second, it rose by 1.6%. Each of those comparisons has just two observations per build. With PulseDB first, the actual first requests took 185 and 146 ms. PostgreSQL’s corresponding first-provider requests took 161 and 162 ms. Query compilation and runtime initialization remain visible.

## Allocation and tracking diagnostics

Median process-wide managed allocations across the 40 cold requests fell from 26.97 to 24.53 MB (9.0%). The paired PostgreSQL processes allocated 30.45 MB. These counters include query compilation and background work and exclude database server memory. They do not measure retained heap.

A separate instrumented standard pass recorded 10,000 typed identity lookups and 10,000 already-linked entries over 40 loads. That is one lookup and one verified redundant fixup per tracked entity. The GUID and numeric readers handled 700 and 800 calls per list respectively. Managed allocations in that diagnostic averaged approximately 590 KB per list. Counters were excluded from the standard and cold comparisons.

## Original workload

Each read uses a fresh EF Core context and the same tracked collection Include. The owner rotates across 20 users. Each list must return all 50 personal workflows, ordered from most recently updated, and all four nodes per workflow. The timer includes query execution, value conversion, relationship fixup, validation and context disposal.

| Pair | Provider first | Build first | Prior p95 ms | Updated p95 ms | PG p95 ms | Updated lists/s | PG lists/s | Under 7 ms |
|---:|---|---|---:|---:|---:|---:|---:|:---:|
| 1 | PulseDB | Prior | 10.309 | 9.356 | 7.402 | 118.3 | 160.5 | No |
| 2 | PostgreSQL | Updated | 5.987 | 6.704 | 6.347 | 194.6 | 206.8 | Yes |
| 3 | PulseDB | Updated | 11.625 | 12.86 | 6.745 | 100.2 | 185.1 | No |
| 4 | PostgreSQL | Prior | 6.453 | 7.727 | 6.412 | 169.5 | 205.9 | No |

## Reads compared with the prior local build

Throughput is completed operations per second. PG is the PostgreSQL control paired with the updated build.

| Operation | Prior | Updated | Change | PG | p95 prior / updated / PG in ms |
|---|---:|---:|---:|---:|---:|
| 50 personal workflows with 200 nodes | 158.2 | 143.9 | -9.0% | 195.5 | 8.38 / 8.54 / 6.58 |
| Full editor graph | 768.8 | 779.9 | +1.5% | 347.0 | 1.72 / 1.70 / 3.53 |
| Full graph via snapshot and split loads | 411.8 | 412.3 | +0.1% | 389.9 | 3.25 / 3.13 / 3.09 |
| Workflow with four nodes | 1621.9 | 1571.1 | -3.1% | 1006.6 | 0.83 / 0.90 / 1.32 |
| Workflow with nodes by primary key | 1598.7 | 1600.2 | +0.1% | 1070.4 | 0.83 / 0.84 / 1.30 |
| Top 10 workflows joined to executions | 1079.2 | 1082.0 | +0.3% | 1070.7 | 1.26 / 1.28 / 1.25 |
| 20 recent workflows | 1333.6 | 1309.0 | -1.8% | 1236.8 | 1.01 / 1.13 / 1.10 |
| Query Builder node and result mapping | 1798.3 | 1808.8 | +0.6% | 1580.6 | 0.73 / 0.71 / 0.75 |

## All 15 workloads

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 100 | 277.6 | 263.9 | +5.2% | 3.51 / 4.39 / 5.38 | 3.79 / 4.41 / 5.02 |
| EF tracked save | 100 | 270.2 | 228.4 | +18.3% | 3.69 / 4.23 / 4.86 | 4.34 / 5.00 / 5.99 |
| Four counter writers | 240 | 929.2 | 585.1 | +58.8% | 3.44 / 5.78 / 10.33 | 5.39 / 6.00 / 9.92 |
| Serial lease renewals | 240 | 291.6 | 269.3 | +8.3% | 3.40 / 3.85 / 4.62 | 3.62 / 4.18 / 5.79 |
| Four concurrent lease renewals | 240 | 1063.0 | 747.9 | +42.1% | 3.40 / 4.70 / 7.32 | 5.30 / 5.55 / 5.91 |
| Query Builder node and result mapping | 160 | 1808.8 | 1580.6 | +14.4% | 0.50 / 0.71 / 1.01 | 0.56 / 0.75 / 1.14 |
| Workflow execution lookup | 400 | 2108.3 | 1431.4 | +47.3% | 0.44 / 0.62 / 0.88 | 0.67 / 0.95 / 1.15 |
| Workflow with four nodes | 160 | 1571.1 | 1006.6 | +56.1% | 0.57 / 0.90 / 1.35 | 0.96 / 1.32 / 1.54 |
| Workflow with nodes by primary key | 160 | 1600.2 | 1070.4 | +49.5% | 0.59 / 0.84 / 1.06 | 0.88 / 1.30 / 1.49 |
| Full editor graph | 80 | 779.9 | 347.0 | +124.8% | 1.18 / 1.70 / 3.70 | 2.80 / 3.53 / 7.81 |
| Full graph via snapshot and split loads | 80 | 412.3 | 389.9 | +5.7% | 2.24 / 3.13 / 7.03 | 2.48 / 3.09 / 3.70 |
| 20 recent workflows | 160 | 1309.0 | 1236.8 | +5.8% | 0.69 / 1.13 / 1.37 | 0.75 / 1.10 / 1.49 |
| Top 10 workflows joined to executions | 120 | 1082.0 | 1070.7 | +1.1% | 0.84 / 1.28 / 1.57 | 0.87 / 1.25 / 1.43 |
| Group counts and totals by status | 80 | 2029.7 | 1192.3 | +70.2% | 0.45 / 0.67 / 0.91 | 0.77 / 1.10 / 1.62 |
| 50 personal workflows with 200 nodes | 40 | 143.9 | 195.5 | -26.4% | 7.25 / 8.54 / 8.96 | 4.57 / 6.58 / 7.23 |

PulseDB had higher median throughput on 14 of 15 workloads. The [240 trial summaries](automation-keys.jsonl) include the PostgreSQL runs for both builds.

## Provider changes and checks

* The EF shaper uses a typed lookup in the current change tracker for single GUID keys. It avoids allocating a key array and boxing the GUID for each lookup. This is the existing EF identity map. A null-extended child stays absent. Composite keys, other types and standalone identity resolution retain the regular lookup.
* The reader can parse the canonical GUID directly from JSON and reuse parsed GUIDs and doubles for unchanged cells. Fallbacks retain noncanonical GUID strings and application converters. Reuse is per reader and stops at a changed cell. No data crosses contexts through a result cache.
* EF Core 10 sends a state change and a later tracking notification for newly materialized entities. The provider keeps the first fixup. The second can skip work on simple snapshot relationships only after checking for waiting dependents, a consistent relationship snapshot and the linked inverse collection. Event handlers, ambiguity and pending work retain EF’s normal fixup.
* [Regression tests](../drivers/dotnet/EfTests/KeyGraphs.cs) check reference identity, empty collections, nullable and custom converters, pending edits, independent identity resolution, reparenting, loading a child first and relationships observable during tracking callbacks. The provider uses EF Core 10 internal tracker interfaces. Rerun these tests on EF upgrades.

## Method and scope

The [harness](../drivers/dotnet/Automation/README.md) links [S2G-Pulse-Web revision 47b7306](https://github.com/helmutsreinis/S2G-Pulse-Web/commit/47b730634f5bb16ebb8152f44b9b72d2adb24bad) with its reduced EF Core 10 model on Windows NTFS and .NET 10.0.16. Data is synthetic. The full web app, production databases and workflow listeners were outside this test. Each trial starts a fresh process and disposable loopback databases. The first provider pays for more shared .NET startup work. The exact same harness and server executables were used in both builds. The control uses the local drivers from the [prior comparison](automation-relations.md).

The standard workload retained its 12 warmups and original sample counts. The separate `BENCH_COLD_PERSONAL=1` mode skips all other workloads and uses zero warmups. Each mode ran four pairs with alternating provider order. The prior build ran first in pairs 1 and 4, the updated build first in pairs 2 and 3. Reported aggregate percentiles and throughputs are medians of four per-run results. Rates are compared before rounding. Broad differences between provider orders and short samples limit attribution.

PulseDB used certificate pinning and adaptive durable commits. PostgreSQL 16.16 used Npgsql VerifyFull. Each run checked TLS 1.3, `fsync=on`, `synchronous_commit=on`, `full_page_writes=on` and `wal_sync_method=fsync_writethrough` before and after the PostgreSQL workload. Each provider passed 27 checks, nine SQL comparisons and both lease fence checks in every standard run. No server, PC17 or durability code changed.

The .NET client, ADO.NET and EF Core package tests used the same local server. The separate EF foreign-key load test used its supported 15-second setting. The benchmark process used its ordinary runtime defaults. Exploratory JIT and GC overrides were confined to separate trial processes and excluded from the tables. Disabling tiered compilation reduced some medians but substantially increased the first request time.

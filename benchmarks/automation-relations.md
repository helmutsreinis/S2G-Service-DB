# S2G tracked relationships over TLS

PulseDB reached **10.57 ms p95** for a tracked list of 50 workflows with 200 nodes, compared with 12.19 ms on the prior local build (-13.3%) and 8.26 ms on PostgreSQL. Only one of four updated runs came in under 7 ms.

**The sub-7 ms target remains open.** Three of four paired p95 results improved. In both runs with PulseDB first, the list still took over 13 ms at p95. The previous report's 10.58 ms p95 is virtually identical to this batch's 10.57 ms. The 13.3% improvement is relative to the fresh control. PostgreSQL also varied across runs, so these results do not establish a stable speedup of that magnitude.

## Original workload

Each read uses a fresh EF Core context and the same tracked collection Include. The owner rotates across 20 users. Each list must return all 50 personal workflows, ordered from most recently updated, and all four nodes per workflow. The timer includes query execution, value conversion, relationship fixup, validation and context disposal.

| Pair | Provider first | Build first | Prior p95 ms | Updated p95 ms | PG p95 ms | Updated lists/s | PG lists/s | Under 7 ms |
|---:|---|---|---:|---:|---:|---:|---:|:---:|
| 1 | PulseDB | Prior | 14.115 | 14.983 | 8.832 | 79.3 | 139.8 | No |
| 2 | PostgreSQL | Updated | 10.26 | 7.627 | 9.888 | 149.5 | 131.2 | No |
| 3 | PulseDB | Updated | 14.27 | 13.511 | 6.639 | 97.7 | 186.1 | No |
| 4 | PostgreSQL | Prior | 7.725 | 6.654 | 7.687 | 183.3 | 160.5 | Yes |

## Reads compared with the prior local build

Throughput is completed operations per second. PG is the PostgreSQL control paired with the updated build.

| Operation | Prior | Updated | Change | PG | p95 prior / updated / PG in ms |
|---|---:|---:|---:|---:|---:|
| 50 personal workflows with 200 nodes | 102.8 | 123.6 | +20.3% | 150.2 | 12.19 / 10.57 / 8.26 |
| Full editor graph | 499.7 | 549.9 | +10.0% | 313.9 | 2.82 / 2.42 / 4.09 |
| Full graph via snapshot and split loads | 299.4 | 313.4 | +4.7% | 299.4 | 4.67 / 5.09 / 4.33 |
| Workflow with four nodes | 1198.2 | 1363.7 | +13.8% | 715.5 | 1.36 / 1.13 / 1.86 |
| Workflow with nodes by primary key | 1119.7 | 1318.0 | +17.7% | 807.1 | 1.36 / 1.13 / 1.85 |
| Top 10 workflows joined to executions | 862.3 | 845.7 | -1.9% | 597.9 | 1.85 / 1.82 / 2.68 |
| 20 recent workflows | 1039.7 | 1005.6 | -3.3% | 933.9 | 1.51 / 1.51 / 1.52 |
| Query Builder node and result mapping | 1418.0 | 1297.1 | -8.5% | 1386.2 | 0.96 / 1.03 / 0.99 |

## All 15 workloads

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 100 | 254.8 | 239.2 | +6.5% | 3.87 / 4.46 / 4.79 | 4.17 / 5.01 / 5.56 |
| EF tracked save | 100 | 239.2 | 220.3 | +8.6% | 4.12 / 4.90 / 5.75 | 4.50 / 5.25 / 5.64 |
| Four counter writers | 240 | 822.4 | 589.9 | +39.4% | 3.76 / 7.26 / 14.38 | 5.41 / 5.98 / 8.12 |
| Serial lease renewals | 240 | 272.1 | 252.7 | +7.7% | 3.58 / 4.50 / 5.39 | 3.88 / 4.67 / 5.39 |
| Four concurrent lease renewals | 240 | 1033.3 | 658.6 | +56.9% | 3.48 / 6.28 / 8.11 | 5.76 / 7.47 / 15.61 |
| Query Builder node and result mapping | 160 | 1297.1 | 1386.2 | -6.4% | 0.71 / 1.03 / 2.02 | 0.64 / 0.99 / 1.35 |
| Workflow execution lookup | 400 | 1762.5 | 1216.4 | +44.9% | 0.53 / 0.82 / 1.01 | 0.75 / 1.24 / 1.68 |
| Workflow with four nodes | 160 | 1363.7 | 715.5 | +90.6% | 0.66 / 1.13 / 1.52 | 1.32 / 1.86 / 2.07 |
| Workflow with nodes by primary key | 160 | 1318.0 | 807.1 | +63.3% | 0.69 / 1.13 / 1.61 | 1.19 / 1.85 / 2.23 |
| Full editor graph | 80 | 549.9 | 313.9 | +75.1% | 1.74 / 2.42 / 5.08 | 3.15 / 4.09 / 5.59 |
| Full graph via snapshot and split loads | 80 | 313.4 | 299.4 | +4.7% | 3.02 / 5.09 / 7.77 | 3.27 / 4.33 / 6.50 |
| 20 recent workflows | 160 | 1005.6 | 933.9 | +7.7% | 0.91 / 1.51 / 1.88 | 0.99 / 1.52 / 2.25 |
| Top 10 workflows joined to executions | 120 | 845.7 | 597.9 | +41.5% | 1.08 / 1.82 / 2.08 | 1.48 / 2.68 / 3.17 |
| Group counts and totals by status | 80 | 1700.9 | 786.9 | +116.2% | 0.55 / 0.85 / 1.36 | 1.31 / 2.90 / 3.53 |
| 50 personal workflows with 200 nodes | 40 | 123.6 | 150.2 | -17.7% | 8.44 / 10.57 / 11.19 | 6.44 / 8.26 / 9.26 |

PulseDB had higher median throughput on 13 of 15 workloads. The [240 trial summaries](automation-relations.jsonl) include the PostgreSQL runs for both builds.

The updated build loaded personal lists 20.3% faster by throughput than the fresh control, but still trailed PostgreSQL by 17.7%. Full editor graph throughput rose 10.0% and led PostgreSQL by 75.1%. The split graph had worse p95 than both controls. Query Builder throughput fell 8.5% versus the prior PulseDB build, and the four-counter p99 rose from 8.48 to 14.38 ms. The changes do not modify writes. These short trials do not establish the cause of the variation.

## Longer runs and allocations

Two additional runs changed the personal sample count from 40 to 600 in a separate build, with the original 12 warmups. Each sequence below shows the p95 of successive nonoverlapping blocks of 100 loads. The whole-run p95 includes the first block. These runs are separate from the comparison above.

| First provider | Provider | All 600 p50 / p95 / p99 ms | p95 ms in each block of 100 |
|---|---|---|---|
| PulseDB | PulseDB | 5.10 / 9.35 / 11.57 | 11.83 · 7.97 · 6.32 · 5.81 · 5.59 · 5.89 |
| PulseDB | PostgreSQL | 4.27 / 5.58 / 6.61 | 5.03 · 5.27 · 5.27 · 5.70 · 6.61 · 5.15 |
| PostgreSQL | PulseDB | 4.85 / 6.29 / 7.06 | 6.72 · 6.57 · 6.01 · 5.99 · 5.97 · 5.50 |
| PostgreSQL | PostgreSQL | 4.95 / 6.57 / 7.27 | 6.65 · 6.64 · 5.51 · 6.27 · 6.37 · 7.18 |

A separate instrumented pass measured roughly 691 KB of .NET allocations per PulseDB list before the changes, 647 KB afterward (down 6.3%) and 720 KB on Npgsql. These estimates use the process-wide GC.GetTotalAllocatedBytes delta over the 40 timed loads. They include other managed work in the process. They exclude server memory and do not measure retained heap size.

## Where the time went

In a separate PulseDB-first diagnostic with the final binary, the 40 lists had a median of 10.06 ms and a p95 of 11.30 ms. The usual TLS response was 21,880 bytes. These measurements include instrumentation and are excluded from the comparison tables.

| Interval | p50 ms | p95 ms |
|---|---:|---:|
| Start of TLS write to reply header, including scheduling, server work and transport | 2.22 | 3.02 |
| Read response body | 0.011 | 0.016 |
| Parse JSON document | 0.24 | 0.38 |
| First reader call through end of rows, including value decoding, EF materialization, tracking and relationship fixup | 6.69 | 7.56 |

Each interval has its own distribution. The percentiles cannot be added to recover end-to-end latency. The reader interval excludes opening the context and issuing the query. It includes EF and driver work, so it cannot isolate relationship fixup alone. The p95 of that interval by itself exceeded the target. A useful next measurement is to separate EF key conversion, identity-map operations and collection fixup under both fresh and warmed runtimes.

With the original diagnostic client and only the server changes, the median wait for the reply header fell from 4.04 to 2.29 ms in preliminary runs. These are single-run observations before final byte-counting and serializer refinements.

## What changed

- Indexed two-table joins carry the matched records directly through projection. The iterator checks permissions, row filters, join predicates, cancellation and work limits. A left join still emits a parent with no matching child. Memory-governed joins retain the existing path.
- Eligible wide joins use one name layout with positional values through sorting and the native TLS response. Sort and result budgets still include the JSON names and separators. Permission checks, hidden ORDER BY columns, spill handling and query limits remain in place. The existing `reuse64` format carries the result. Unnegotiated clients continue to receive objects.
- The ADO.NET reader reuses the already validated row handles, skips runs of unchanged fields and rents a private buffer for replies at least 4 KiB long. It releases the document and clears the rented buffer on close or error. Escaping nested values are cloned. EF builds the object graph with its ordinary tracking, identity resolution and relationship fixup. There is no cross-query result cache, projection reduction, new tracking mode, WAL change or PC17 change.

## Method

The control is a rerun of the [previous local graph changes](automation-graphs.md). The [same harness](../drivers/dotnet/Automation/Workload.cs) links [S2G-Pulse-Web revision 47b7306](https://github.com/helmutsreinis/S2G-Pulse-Web/commit/47b730634f5bb16ebb8152f44b9b72d2adb24bad) with a reduced model on .NET 10.0.16 and EF Core 10. Each run seeds identical synthetic workflows and exercises the linked database code. It does not launch the web application. No production data was used.

Runs were sequential on Windows NTFS with disposable loopback fixtures, pinned PulseDB TLS and Npgsql VerifyFull. PulseDB used durable adaptive group commit. PostgreSQL 16.16 reported TLS 1.3, `fsync=on`, `synchronous_commit=on`, `full_page_writes=on` and `wal_sync_method=fsync_writethrough` before and after each run. Each provider passed 27 checks, nine SQL comparisons and both lease fence checks in every standard run.

Follow the [reproduction instructions](automation-checkpoint.md#reproduction) with each local build in the order above. Each workload warms up 12 times. Each provider reports nearest-rank percentiles and throughput for its own timed iterations. Tables use the median of four per-run results, without pooling samples. A 40-list p95 is the 38th sorted sample, so a few pauses can materially change it. The order comparison includes JIT, cache and machine load effects and cannot identify one cause on its own.

## Validation

Release Clippy passed with warnings denied. The Rust workspace had 366 passing tests, 0 failures and 9 ignored, including successful PC17 frozen-image replay and power-loss tests. The .NET client, ADO.NET and EF Core suites passed with freshly packaged libraries. Coverage includes prepared and unprepared joins, unselected order keys, null children, mask boundaries, retained JSON after reader disposal, tracked edits and recovery with a pending import. The separate EF foreign-key load test used its supported 15-second setting. The standard S2G benchmark settings were unchanged.

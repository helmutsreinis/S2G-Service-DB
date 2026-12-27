# S2G automation performance with compact results

Compared with a fresh run of the prior build, median PulseDB throughput rose **61% for personal workflow lists** and **33% for full editor graphs**. Both improved in all four pairs. PulseDB loaded full editor graphs 75% faster by throughput than PostgreSQL. PostgreSQL still led on the list, with p95 latency of 6.88 ms versus 10.58 ms on PulseDB.

## Changes in graph and list loads

Throughput is operations per second. PG is PostgreSQL in the updated build’s paired trial. The last column shows p95 in milliseconds in the same three-build order.

| Workload | Prior PulseDB | Updated PulseDB | Change | PG | Updated vs PG | p95 prior / updated / PG |
|---|---:|---:|---:|---:|---:|---:|
| 50 personal workflows with 200 nodes | 75.3 | 121.5 | +61.3% | 181.9 | -33.2% | 16.65 / 10.58 / 6.88 |
| Full editor graph | 440.1 | 585.2 | +33.0% | 334.9 | +74.7% | 2.79 / 2.32 / 3.52 |
| Full graph via snapshot and split loads | 294.3 | 330.0 | +12.1% | 347.0 | -4.9% | 4.17 / 3.87 / 3.60 |
| 20 recent workflows | 932.5 | 1031.3 | +10.6% | 1106.1 | -6.8% | 1.47 / 1.41 / 1.22 |
| Workflow with four nodes | 1297.1 | 1233.6 | -4.9% | 911.6 | +35.3% | 1.07 / 1.12 / 1.55 |
| Workflow with nodes by primary key | 1231.2 | 1247.5 | +1.3% | 999.0 | +24.9% | 1.15 / 1.19 / 1.46 |
| Query Builder node and result mapping | 1369.4 | 1559.2 | +13.9% | 1571.5 | -0.8% | 1.02 / 0.87 / 0.83 |
| Top 10 workflows joined to executions | 791.3 | 801.3 | +1.3% | 933.1 | -14.1% | 1.70 / 1.71 / 1.49 |

Each list returned all 50 owner workflows and all 200 nodes with EF tracking. Each full editor graph checked incoming and outgoing links, reference identity and canvas bytes. The split path uses a consistent transaction. The smaller four-node graph improved in two of four runs and had a 4.9% lower median throughput. Its primary-key variant was nearly flat. Results are sensitive to run order and system load.

## Per-run variation

Each entry reports prior PulseDB / updated PulseDB / paired PostgreSQL in operations per second.

| Pair | Provider first | Build first | Personal list | Full editor graph |
|---:|---|---|---:|---:|
| 1 | PulseDB | Old | 74.1 / 88.3 / 187.1 | 390.9 / 572.2 / 416 |
| 2 | PostgreSQL | New | 83.4 / 161.1 / 207.5 | 643.2 / 810.8 / 343.9 |
| 3 | PulseDB | New | 76.5 / 110.5 / 158.4 | 395 / 459.8 / 307.8 |
| 4 | PostgreSQL | Old | 72 / 132.4 / 176.6 | 485.2 / 598.1 / 325.9 |

## Why the transfer is smaller

The server reuses the layout of wide, ordered projections and checks the field name before reading a cached record position. The [native TLS reader](../drivers/dotnet/README.md#wide-results-and-ef-includes) sends column names once and uses a per-row integer mask for identical scalar cells. The driver validates every row before returning a reader. It reuses immutable cell handles and decoded strings while a value is unchanged. Sparse results and older peers keep the ordinary object representation. No disk format, durability, SQL result limit, tracking option or transaction isolation setting changed.

Separate diagnostic builds measured the personal-list reply before and after the change. The standard fixture uses the same 250-character configuration value for every node. The figures below are median JSON frame payload sizes before TLS overhead, excluding the four-byte length. Instrumentation ran outside the timed comparison.

| Node payload | Prior bytes | Updated bytes | Reduction |
|---|---:|---:|---:|
| Original repeated text | 165,372 | 21,880 | 86.8% |
| Distinct text per node | 165,373 | 75,808 | 54.2% |

Median client JSON parsing for the original fixture fell from 1.95 to 0.28 ms in the diagnostic trials. Transfer savings vary with the number and order of repeated fields. These measurements do not separate the time spent by EF on tracking, converters and relationship fixup.

[Diagnostic payload samples](automation-graph-frames.csv) record the four 40-response measurements. Frame length is the native reply length. Parse time measures the driver’s owned JSON parse with duplicate-property checking, before mask validation and EF materialization. The distinct-data diagnostic overlapped a test run. Its byte counts are deterministic for the given results. The table below uses separate runs with no diagnostic counters or concurrent test suite.

## Distinct node configurations

To check whether the repeated configuration exaggerated the speedup, two additional pairs used the same 250-character field length with a unique four-digit suffix per node. In an isolated copy of the workload seed, replace `new string('a', 250)` with `new string('a', 246) + (4 * i + n).ToString("D4")`. Query shape, validation and the rest of the payload stay the same.

| First provider | Prior PulseDB lists/s | Updated PulseDB lists/s | Paired PG lists/s | p95 prior / updated / PG ms |
|---|---:|---:|---:|---:|
| PulseDB | 48.7 | 74.0 | 196.6 | 25.60 / 17.66 / 6.23 |
| PostgreSQL | 92.7 | 146.3 | 200.5 | 14.39 / 8.48 / 6.41 |

PulseDB improved in both pairs, and PostgreSQL retained its lead. The variation between trials is substantial. These short tests cannot predict the savings on a production graph.

## All updated workloads

| Operation | N per run | PulseDB ops/s | PG ops/s | PulseDB vs PG | PulseDB p50 / p95 / p99 ms | PG p50 / p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 100 | 249.3 | 240.6 | +3.6% | 3.97 / 4.81 / 5.56 | 4.07 / 4.85 / 5.22 |
| EF tracked save | 100 | 237.4 | 214.9 | +10.5% | 4.14 / 5.08 / 5.71 | 4.59 / 5.27 / 6.86 |
| Four counter writers | 240 | 835.9 | 584.4 | +43.0% | 3.68 / 6.95 / 12.84 | 5.33 / 6.07 / 9.24 |
| Serial lease renewals | 240 | 283.8 | 257.3 | +10.3% | 3.48 / 3.90 / 5.02 | 3.85 / 4.23 / 4.95 |
| Four concurrent lease renewals | 240 | 1060.5 | 744.8 | +42.4% | 3.55 / 5.05 / 8.36 | 5.29 / 5.52 / 6.91 |
| Query Builder node and result mapping | 160 | 1559.2 | 1571.5 | -0.8% | 0.57 / 0.87 / 1.47 | 0.58 / 0.83 / 1.09 |
| Workflow execution lookup | 400 | 1741.5 | 1387.8 | +25.5% | 0.54 / 0.79 / 1.19 | 0.68 / 1.02 / 1.28 |
| Workflow with four nodes | 160 | 1233.6 | 911.6 | +35.3% | 0.76 / 1.12 / 1.78 | 1.03 / 1.55 / 1.75 |
| Workflow with nodes by primary key | 160 | 1247.5 | 999.0 | +24.9% | 0.74 / 1.19 / 1.85 | 0.93 / 1.46 / 1.78 |
| Full editor graph | 80 | 585.2 | 334.9 | +74.7% | 1.59 / 2.32 / 4.32 | 2.92 / 3.52 / 6.61 |
| Full graph via snapshot and split loads | 80 | 330.0 | 347.0 | -4.9% | 2.93 / 3.87 / 7.57 | 2.82 / 3.60 / 4.66 |
| 20 recent workflows | 160 | 1031.3 | 1106.1 | -6.8% | 0.89 / 1.41 / 1.76 | 0.86 / 1.22 / 1.67 |
| Top 10 workflows joined to executions | 120 | 801.3 | 933.1 | -14.1% | 1.16 / 1.71 / 2.12 | 1.01 / 1.49 / 1.76 |
| Group counts and totals by status | 80 | 1737.1 | 1024.0 | +69.6% | 0.55 / 0.79 / 1.30 | 0.91 / 1.29 / 2.30 |
| 50 personal workflows with 200 nodes | 40 | 121.5 | 181.9 | -33.2% | 8.06 / 10.58 / 11.14 | 5.28 / 6.88 / 7.59 |

PulseDB had higher median throughput in 10 of 15 workloads. Four-writer counters had a higher p99 on PulseDB despite higher throughput. Single lease renewals, tracked saves and point lookups measured lower throughput than in the fresh PulseDB control. These paths do not use compact multirow replies. The PostgreSQL controls also varied between runs. The [raw samples](automation-graphs.jsonl) include all 240 trial summaries, including the PostgreSQL control runs.

## Method and verification

- The linked [S2G-Pulse-Web revision](https://github.com/helmutsreinis/S2G-Pulse-Web/commit/47b730634f5bb16ebb8152f44b9b72d2adb24bad) matched the clean sibling checkout. The [harness](../drivers/dotnet/Automation/Automation.csproj) compiled the same source files, model subset and checks used in the [previous comparison](automation-checkpoint.md). It exercises database-facing code and the Query Builder node with synthetic workflows. It does not start the full web application or production listeners.
- Each build ran four times on Windows NTFS with .NET 10.0.16 and EF Core 10. The prior build used the earlier checkpoint binary with the driver sources from `fa63c2f`. The updated build adds this local change. The old and new builds ran consecutively in the order above. Each run created disposable loopback fixtures, used TLS with server verification, and verified PostgreSQL 16.16 with TLS 1.3, `fsync`, `synchronous_commit`, `full_page_writes` and `fsync_writethrough`. PulseDB used adaptive durable group commit. No live application data was accessed.
- Each provider passed 27 checks, nine SQL cases and lease fence verification in every run. Results use medians of four per-run rates and nearest-rank percentiles. The percentage compares unrounded median throughputs. Small differences and tail percentiles from short tests need repeated measurement.
- To reproduce, follow the [automation comparison instructions](automation-checkpoint.md#reproduction) for each build. Use identical harness files and the same S2G revision. Alternate builds in the table’s order. The control in this report is a fresh rerun, so it differs from the older report. The timing counters used for the payload diagnostic are excluded from both measured binaries.

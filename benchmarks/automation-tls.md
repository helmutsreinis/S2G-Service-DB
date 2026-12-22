# S2G automation with TLS on both databases

The [next benchmark series](automation-perf.md) repeats these TLS cases after engine and driver optimizations and adds an independent lease renewal experiment.

**PulseDB loaded the complete editor graph faster in all four main trials.** Its median was 2.365 ms against 2.899 ms for PostgreSQL, about 18% lower. At p95 the comparison was 3.061 ms against 3.692 ms. Execution lookup latency was 35% lower. The structured query node was close, with each provider leading in two trials.

**PostgreSQL retained a clear advantage on writes, large lists and reports.** PulseDB completed 859.3 increments/s against PostgreSQL's 1,306.2/s, or 65.8% of its throughput. Loading 50 workflows with 200 nodes took 2.93 times as long on PulseDB. Grouped reporting took 3.24 times as long. These results favor keeping PostgreSQL as the application database while investigating write latency and bulk materialization.

In the [earlier series](automation-upgrade.md), throughput was 925.4/s for PulseDB and 1,592.5/s for PostgreSQL. PulseDB's relative share rose from 58.1% to 65.8%, even as its own throughput fell 7%. PostgreSQL's measured throughput fell 18%. These changes describe two separate runs and do not isolate the cost of encryption.

## How the runs were matched

The [same .NET 10 workload](../drivers/dotnet/Automation/README.md) linked S2G-Pulse-Web revision `47b7306` and used the same release PulseDB binary as the [previous comparison](automation-upgrade.md). Both databases ran on Windows loopback, one workload at a time, with four pooled connections each. Each trial started fresh disposable servers and seeded 1,000 workflows, 4,000 nodes, 3,000 connections, 1,000 execution rows and 1,000 assets. The S2G web application and its configured PostgreSQL database were untouched.

* [PostgreSQL 16.16](../drivers/dotnet/Automation/PgFixture.cs) required TLS via a loopback-only hostssl rule. Npgsql used VerifyFull with a per-trial CA and IP address validation. Before each workload, pg_stat_ssl showed one encrypted connection. After each workload, it showed four encrypted connections. All used TLS 1.3 with TLS_AES_256_GCM_SHA384. The harness also checked fsync and synchronous_commit were on both times.
* [PulseDB](../drivers/dotnet/PulseDB.Client/Wire.cs) used its existing TLS client with a pinned server certificate. The client permits TLS 1.2 and 1.3. The harness did not record its negotiated cipher. PulseDB adaptive group commit was enabled in the four main runs and disabled in the two controls. Both modes keep the sync barrier.
* Main trials alternated which database ran first, starting with PulseDB. Each operation had 12 warm-ups per trial. Times include the client, database and result checks. These are warm pooled operations, so they do not measure fresh TLS handshakes. They cover selected automation paths in a reduced model, without running the full scheduler.
* The previous series used plaintext PostgreSQL and encrypted PulseDB. Changes between series include run-to-run variation on both databases. The main comparison here uses fresh measurements with TLS on both sides. A difference from the earlier series cannot be attributed entirely to TLS.

## All measured operations

N is the sample count per provider per main trial. Times are milliseconds. Each p50, p95 and throughput is the median of the four corresponding trial statistics. A ratio under 1 means lower PulseDB median latency. Only the historical PG p50 column uses the earlier plaintext runs.

| Operation | N | Historical PG p50 | Pulse p50 | PG p50 | Pulse/PG | Pulse p95 | PG p95 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Structured query node, sorted page of 10 | 160 | 0.496 | 0.612 | 0.603 | 1.01× | 0.960 | 0.936 | 1454.5 | 1469.0 |
| Execution lookup by workflow ID | 400 | 0.637 | 0.487 | 0.753 | 0.65× | 0.787 | 1.181 | 1867.3 | 1219.3 |
| Workflow with four nodes via SingleAsync | 160 | 0.932 | 0.886 | 1.171 | 0.76× | 1.357 | 1.577 | 1012.6 | 818.2 |
| Direct-key control for the same graph | 160 | 0.876 | 0.792 | 1.015 | 0.78× | 1.256 | 1.431 | 1149.5 | 929.3 |
| Complete editor graph in one statement | 80 | 2.583 | 2.365 | 2.899 | 0.82× | 3.061 | 3.692 | 416.1 | 325.4 |
| Complete graph in four reads | 80 | 2.413 | 2.921 | 2.997 | 0.97× | 3.913 | 3.883 | 325.8 | 322.0 |
| 50 personal workflows with 200 nodes | 40 | 5.978 | 17.475 | 5.964 | 2.93× | 22.111 | 7.646 | 54.3 | 161.9 |
| 20 most recent workflows for one owner | 160 | 0.791 | 1.086 | 0.884 | 1.23× | 1.627 | 1.359 | 855.2 | 1041.0 |
| Workflow and execution join, top 10 | 120 | 0.871 | 1.145 | 1.081 | 1.06× | 1.661 | 1.532 | 809.0 | 895.0 |
| Counts and sums grouped by status | 80 | 0.758 | 3.010 | 0.930 | 3.24× | 4.497 | 1.226 | 317.5 | 1059.0 |
| Lease renewal | 100 | 0.693 | 3.522 | 0.894 | 3.94× | 4.359 | 1.589 | 272.6 | 985.7 |
| Execution lookup and tracked save | 100 | 1.279 | 3.911 | 1.623 | 2.41× | 4.643 | 2.577 | 253.7 | 559.6 |
| Four writers incrementing counters | 240 | 0.839 | 3.622 | 0.978 | 3.70× | 5.571 | 1.820 | 859.3 | 1306.2 |

## Four concurrent writers

Each writer updated its own execution row. The two controls ran immediately before and after the main series. The first started with PostgreSQL and the last started with PulseDB. Adaptive grouping applies only to PulseDB. All six trials used TLS on both servers. PulseDB counters were sampled outside the timer. Sync and wait are cumulative times over all 240 frames.

| Trial | Adaptive | Frames | Flushes | Sync ms | Group wait ms | Pulse ops/s | PG ops/s |
|---|---|---:|---:|---:|---:|---:|---:|
| Control 1 | Off | 240 | 135 | 372.2 | 0.0 | 593.1 | 1373.1 |
| Main 1 | On | 240 | 72 | 191.1 | 15.8 | 839.4 | 1359.3 |
| Main 2 | On | 240 | 73 | 181.9 | 34.2 | 839.8 | 1253 |
| Main 3 | On | 240 | 68 | 188.1 | 17.7 | 890 | 1369.2 |
| Main 4 | On | 240 | 71 | 188.5 | 18.4 | 878.7 | 1210.8 |
| Control 2 | Off | 240 | 131 | 340.4 | 0.0 | 647 | 1352.3 |

PulseDB averaged 620.0 increments/s in the two controls. Adaptive grouping increased throughput by about 39% and reduced p95 from 7.04 to 5.57 ms. The median of trial p99s rose from 10.23 to 12.26 ms. Each trial has only 240 increments, so the p99 reflects the third slowest observation. For the sequential renewal and save cases, PulseDB still made 100 flushes per 100 writes, with about 2.7 ms per sync.

## Reproduction and checks

All six runs passed 25 workload checks and nine direct SQL checks per provider, including graph integrity, lease races, rollback and final counter readback. The [156 trial records](automation-tls.jsonl) match the [earlier records](automation-upgrade.jsonl) by provider, trial, grouping mode, operation, count and parallelism. The `first` field identifies the first provider tested. The `adaptive` field identifies the trial configuration on both providers' records.

The [.NET 10 harness](../drivers/dotnet/Automation/README.md) includes the six-run command. PulseDB executable SHA-256 was `62AF954AFAAFBA456B2E0D51779A3946F67466C36AC51BEB7E044DD13B1DD389`. The [previous report](automation-upgrade.md#correctness-and-compatibility) describes the SQL subset and the test model's limits.

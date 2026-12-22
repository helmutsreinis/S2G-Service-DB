# S2G automation after query and .NET reader optimizations

**The largest gains were in grouped reports and graph loading.** Relative to the prior TLS series, PulseDB median latency fell 70% for grouping, 40% for the complete editor graph and 38% for 50 workflows with 200 nodes. The complete graph was faster on PulseDB in all four main trials. Its p95 was 2.207 ms against PostgreSQL's 4.141 ms.

**PostgreSQL still led on large lists and writes.** The 50-workflow list took 34% longer on PulseDB, with a p95 of 15.478 ms against 10.514 ms. The PostgreSQL median for this case also changed from 5.964 ms in the prior series to 8.111 ms, so the smaller relative gap reflects changes on both sides. For grouped reports each provider led twice at p50, while PulseDB's p95 remained higher at 1.964 versus 1.163 ms.

## Method and limits

The [harness](../drivers/dotnet/Automation/README.md#optional-performance-probes) uses the linked S2G lease service, entities and query builder from `47b7306` in a reduced .NET 10 model. Each run starts disposable local stores on Windows. The standard fixture still has 1,000 workflows, 4,000 nodes, 3,000 links, 1,000 executions and 1,000 assets. These tests exercise specific database calls. They do not measure production scheduler capacity or the entire web application.

Four main trials alternated the first provider. Two controls with adaptive grouping disabled ran before and after the main series. The standard cases match the [previous TLS benchmark](automation-tls.md) by operation, provider, run order, parallelism and sample count. Each has 12 warm-ups per trial. All runs used the existing sync barrier and four pooled connections per database. PostgreSQL 16.16 reported TLS 1.3 with TLS_AES_256_GCM_SHA384 on all four sessions after each standard workload. Each trial also verified fsync and synchronous_commit. PulseDB used its existing pinned TLS connection.

## Standard workloads

Times are milliseconds. Each p50, p95 and throughput is the median of the four trial statistics. N is the number of timed samples per provider per main trial. The historical PulseDB p50 is from the prior TLS series. The Pulse/PG ratio uses fresh median latencies. A value below 1 means PulseDB took less time. The prior series ran separately, so small changes can reflect host variation.

| Operation | N | Old Pulse p50 | Pulse p50 | PG p50 | Pulse/PG | Pulse p95 | PG p95 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Structured query node, sorted page of 10 | 160 | 0.612 | 0.531 | 0.552 | 0.96× | 0.826 | 0.832 | 1631.8 | 1611.7 |
| Execution lookup by workflow ID | 400 | 0.487 | 0.435 | 0.706 | 0.62× | 0.663 | 1.135 | 2089.7 | 1309.4 |
| Workflow with four nodes via SingleAsync | 160 | 0.886 | 0.644 | 0.939 | 0.69× | 1.025 | 1.386 | 1408.6 | 982.8 |
| Direct-key control for the same graph | 160 | 0.792 | 0.647 | 0.928 | 0.70× | 1.044 | 1.373 | 1394.5 | 1005.4 |
| Complete editor graph in one statement | 80 | 2.365 | 1.413 | 3.107 | 0.45× | 2.207 | 4.141 | 632.5 | 311.6 |
| Complete graph in four reads | 80 | 2.921 | 2.385 | 2.847 | 0.84× | 3.319 | 3.876 | 383.6 | 332.9 |
| 50 personal workflows with 200 nodes | 40 | 17.475 | 10.893 | 8.111 | 1.34× | 15.478 | 10.514 | 89.5 | 121.1 |
| 20 most recent workflows for one owner | 160 | 1.086 | 0.840 | 0.771 | 1.09× | 1.376 | 1.229 | 1050.4 | 1164.6 |
| Workflow and execution join, top 10 | 120 | 1.145 | 1.046 | 0.887 | 1.18× | 1.605 | 1.370 | 893.5 | 1005.5 |
| Counts and sums grouped by status | 80 | 3.010 | 0.889 | 0.798 | 1.11× | 1.964 | 1.163 | 925.6 | 1128.2 |
| Lease renewal | 100 | 3.522 | 3.761 | 0.757 | 4.97× | 4.319 | 1.385 | 263.6 | 1160.1 |
| Execution lookup and tracked save | 100 | 3.911 | 3.990 | 1.308 | 3.05× | 5.079 | 2.210 | 243.8 | 665.8 |
| Four writers incrementing counters | 240 | 3.622 | 3.613 | 0.891 | 4.05× | 5.683 | 1.838 | 829.6 | 1377.7 |

## Engine and driver changes

* [Integer grouping](../src/window.rs) accumulates eligible counts, sums and averages for up to 64 integer keys without building per-row JSON arrays. It keeps checked decimal totals. It transfers state to the usual grouping path before an unsupported value or a 65th group. Queries with joins, shared memory limits or more than 16 output columns use the general path. Existing filters, row visibility and column permissions still apply.
* [Two-table joins](../src/join_graph.rs) can pass the actual matching row into the projection instead of creating a second object with renamed, cloned fields. Unmatched children still yield nulls. Value scans on tables with only recent writes skip primary-key copies. The native server moves results into the response envelope and the query engine measures result sizes without allocating a serialized copy per row.
* The [.NET reader](../drivers/dotnet/PulseDB.Data/PulseReader.cs) verifies that every row has the same field names in the same order. For rectangular results at least four columns wide it reuses a single buffer of JSON element handles. Sparse results continue to use a union of names and per-field lookup.

### Server timing probes

The following are PulseDB EXPLAIN ANALYZE timings in milliseconds. One preliminary baseline run used the prior server. The new column is the median of four main trials. Each query ran five warm-ups followed by 40 samples. The separately written probes run after the timed cases and exclude TLS, final response encoding, the client and EF materialization. They help locate costs but cannot be subtracted directly from the workload measurements.

| Probe | Prior p50 | New p50 |
|---|---:|---:|
| Count 1,000 execution rows | 0.317 | 0.296 |
| Status, count and sum over 1,000 executions | 1.815 | 0.303 |
| Indexed left join projecting all mapped workflow and node columns for 200 result rows | 5.089 | 2.565 |

## Independent lease renewals

The optional experiment uses the original S2G lease service after the standard cases. Both phases renew the same four distinct keys. The serial phase cycles through them. The concurrent phase gives each caller a separate key. Each phase performs 12 warm-ups and 240 timed calls per provider. The harness verifies all four owners and fencing tokens after each phase. Tokens advanced from 1 to 64 and then 127 in every trial.

| Callers | Provider | p50 ms | p95 ms | Renewals/s |
|---:|---|---:|---:|---:|
| 1 | PulseDB | 3.528 | 4.232 | 274.9 |
| 1 | PostgreSQL | 0.813 | 1.379 | 1061.8 |
| 4 | PulseDB | 3.734 | 5.719 | 976.8 |
| 4 | PostgreSQL | 0.895 | 1.296 | 4076.0 |

PulseDB sustained 3.55 times as many renewals per second with four callers. It needed 61–65 flushes for 240 concurrent renewals, down from 240 sequential flushes. The tradeoff was a higher p95 per call. PostgreSQL also benefited from parallelism and sustained 4,076 renewals/s. This experiment supports bounded concurrency across independent keys when the application has enough renewal time left. It provides no evidence for overlapping operations on the same lease. The web application was unchanged.

## Remaining write costs

No write or durability setting changed from the prior TLS series. Single-key lease renewal and tracked save medians increased by 0.239 and 0.079 ms. Each still required 100 syncs per 100 writes. The median of trial mean sync times was 2.76 ms for renewal and 2.83 ms for save. Those costs alone exceed PostgreSQL's total median latency for the corresponding operations on this host.

Four independent counters reached 829.6 increments/s, about 60% of PostgreSQL's 1,377.7/s. PulseDB previously reached 859.3/s. The two current controls averaged 632.9/s. The main trials with adaptive grouping enabled achieved 31% more throughput than those controls. Individual write latency remains a concern. The main trials' median p99 for the four writers was 14.91 ms on PulseDB and 4.54 ms on PostgreSQL. At 240 samples, p99 is only the third slowest observation.

| Trial | Adaptive | Frames | Flushes | Sync ms | Group wait ms | Pulse ops/s | PG ops/s |
|---|---|---:|---:|---:|---:|---:|---:|
| Control 1 | Off | 240 | 131 | 362.8 | 0.0 | 595.1 | 1374.2 |
| Main 1 | On | 240 | 70 | 178.3 | 40.6 | 851.1 | 1349.5 |
| Main 2 | On | 240 | 71 | 200.3 | 23.8 | 815 | 1399 |
| Main 3 | On | 240 | 70 | 192.0 | 30.5 | 844.3 | 1356.4 |
| Main 4 | On | 240 | 70 | 204.4 | 18.1 | 814.9 | 1488.3 |
| Control 2 | Off | 240 | 134 | 332.5 | 0.0 | 670.6 | 1300.1 |

## Validation and next steps

The Windows release suite passed 325 tests with nine ignored, including format compatibility. The [group and join tests](../tests/automation_sql.rs) compare optimized and general aggregation across the handoff, before and after checkpoint, with nulls, signed totals, decimal precision and sums beyond i64. The [packaged driver tests](../drivers/dotnet/Tests/Program.cs) covered wide and sparse readers. EF integration, a 15-second foreign-key load, crash recovery with 100,000 rows and a pending import, formatting and Clippy all passed.

Every trial passed 27 checks per provider plus nine direct SQL checks. The [180 records](automation-perf.jsonl) include the 156 standard results and 24 additional lease results. Each PulseDB group record includes the count and grouping probes in microseconds. The personal workflow record includes the wide join probe. PulseDB server SHA-256 was `E9D9B13EA09D34D6B7B884A19A0550F5883C0420F2FF4E4054DF3EDC3603CCB9`.

The next useful comparisons are a durable write run on Linux/ext4 and separate measurements of wire decoding and EF tracking for large lists. Keep PostgreSQL as the application database while these gaps remain.

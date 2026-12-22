# S2G automation on PulseDB and PostgreSQL 16

This series used plaintext PostgreSQL and encrypted PulseDB. See the [repeat with TLS on both databases](automation-tls.md) for the matched transport comparison.

**The single-statement editor graph reached practical parity in this fixture.** PulseDB and PostgreSQL each led in two of four trials. The four-read path cut PulseDB median latency by 63%. Four concurrent writers reached 58% of PostgreSQL throughput. Keep PostgreSQL as the application database while single writes, larger lists and grouped reports remain substantially slower on PulseDB.

## What changed

* The [EF Core provider](../drivers/dotnet/PulseDB.EntityFrameworkCore/Queries.cs) translates the workflow editor's nested left joins into one statement. It checks the derived projection and join directions before flattening. A separate four-read version holds a stable snapshot. In that version, PulseDB now unions the source and target node index hits for the link query, deduplicates by primary key and rechecks the predicate. It falls back when a required index is missing or the candidate set is too large. Queries also resolve projected, filtered and grouped columns before processing rows.
* The [S2G query node adapter](../drivers/dotnet/Automation/FixtureQueryNode.cs) sends the query builder's original SQL and separately bound values. The previous benchmark stripped quotes and explicit LIKE escapes. The signed payload and parameter checks still run.
* [Adaptive group commit](../docs/operations.md) lets concurrent requests share a flush following a slow sync. This is opt-in on the server. The main trials use `PULSE_GROUP_ADAPTIVE=1` with no fixed wait. Frame and byte limits still apply. Every successful write waits for durable publication.

## Test boundaries

Use the [local comparison project](../drivers/dotnet/Automation/README.md) to reproduce this run. The same [baseline workload](automation-dotnet.md) used S2G-Pulse-Web revision `47b7306` and the local PulseDB tree based on `6ad2191`. This is a reduced EF Core 10 host linked to selected S2G source including the lease service and query builder. The .NET 9 web application, migrations and scheduler stayed on PostgreSQL. No live database participated.

Each trial started new loopback servers on Windows with fresh stores. The fixture has 1,000 workflows, 4,000 nodes, 3,000 links, 1,000 execution rows and 1,000 assets. Each provider has four pooled connections. PostgreSQL 16.16 used local TCP without TLS with fsync and synchronous_commit checked on. PulseDB used native TLS. GUID, timestamp, coordinate and binary mappings differ as described in the baseline. This measures the client and server together.

The four measured trials alternated which database ran first, beginning with PulseDB. Each operation had 12 warm-ups per trial. Counts are per trial per provider. The table shows medians of the four trial p50, p95 and throughput values. Latency is in milliseconds. The ratio is PulseDB p50 divided by PostgreSQL p50, so below 1 means PulseDB took less time. The historical PulseDB p50 is separate from the fresh comparison. These small local samples give no basis for projecting production throughput or treating a small difference as a stable lead.

| Operation | N | Old Pulse p50 | Pulse p50 | PG p50 | Ratio | Pulse p95 | PG p95 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Structured query node, sorted page of 10 | 160 | 0.591 | 0.684 | 0.496 | 1.38× | 0.930 | 0.702 | 1346.3 | 1761.0 |
| Execution lookup by workflow ID | 400 | 0.465 | 0.479 | 0.637 | 0.75× | 0.750 | 0.915 | 1942.2 | 1486.2 |
| Workflow with four nodes via SingleAsync | 160 | 0.823 | 0.804 | 0.932 | 0.86× | 1.193 | 1.310 | 1154.4 | 1030.9 |
| Direct-key control for the same graph | 160 | 0.865 | 0.842 | 0.876 | 0.96× | 1.251 | 1.210 | 1123.3 | 1069.4 |
| Complete editor graph in one statement | 80 | Unsupported | 2.459 | 2.583 | 0.95× | 3.300 | 3.292 | 392.2 | 370.6 |
| Complete graph in four reads | 80 | 7.803 | 2.889 | 2.413 | 1.20× | 3.695 | 3.074 | 335.0 | 395.6 |
| 50 personal workflows with 200 nodes | 40 | 19.407 | 16.770 | 5.978 | 2.81× | 21.325 | 7.921 | 56.5 | 163.8 |
| 20 most recent workflows for one owner | 160 | 1.232 | 1.003 | 0.791 | 1.27× | 1.470 | 1.173 | 934.4 | 1170.2 |
| Workflow and execution join, top 10 | 120 | 1.174 | 0.962 | 0.871 | 1.10× | 1.402 | 1.332 | 948.6 | 1065.0 |
| Counts and sums grouped by status | 80 | 3.683 | 2.692 | 0.758 | 3.55× | 4.139 | 1.081 | 345.7 | 1220.2 |
| Lease renewal | 100 | 3.598 | 3.366 | 0.693 | 4.86× | 4.220 | 1.347 | 283.0 | 1277.9 |
| Execution lookup and tracked save | 100 | 3.561 | 3.726 | 1.279 | 2.91× | 4.287 | 2.252 | 268.3 | 746.9 |
| Four writers incrementing counters | 240 | 5.444 | 3.429 | 0.839 | 4.09× | 4.777 | 1.596 | 925.4 | 1592.5 |

The editor graph's p95 was within 0.01 ms of PostgreSQL. Personal lists improved by 14% against the original PulseDB result and grouped counts and sums improved by 27%. The structured query node, execution lookup and tracked save had higher PulseDB medians than in the original runs. Those historical comparisons include run-to-run variation and changes to both the server and driver.

## Write throughput and latency

These are four writers incrementing separate execution rows with one durable statement per increment. Lease contention has separate correctness checks. The two controls ran immediately before and after the main trials with the same new binary and adaptive grouping off. Control 1 ran PostgreSQL first and control 2 ran PulseDB first. In the harness set `BENCH_ADAPTIVE=0` for the controls and `BENCH_ADAPTIVE=1` for the main trials. Sync and group wait are cumulative server times across all 240 frames. Counter reads are outside the throughput timer.

| Trial | Adaptive | Frames | Flushes | Sync ms | Group wait ms | Pulse ops/s | PG ops/s |
|---|---|---:|---:|---:|---:|---:|---:|
| Control 1 | Off | 240 | 133 | 352.9 | 0.0 | 632.2 | 1618.9 |
| Main 1 | On | 240 | 71 | 179.5 | 16.9 | 943.6 | 1488.9 |
| Main 2 | On | 240 | 70 | 175.3 | 14.2 | 951.7 | 1591.9 |
| Main 3 | On | 240 | 72 | 186.1 | 20.8 | 907.1 | 1702.5 |
| Main 4 | On | 240 | 73 | 203.8 | 31.3 | 748.1 | 1593.1 |
| Control 2 | Off | 240 | 133 | 351.7 | 0.0 | 637 | 1524.9 |

PulseDB rose from 653 increments/s in the original benchmark to 925.4/s here (+42%). The same-build controls averaged 634.6/s, giving a 46% gain with adaptive grouping. Both controls needed 133 flushes. The main trials needed 70–73. The median of trial p95s improved from 6.04 to 4.78 ms against controls. **The tail worsened.** The median of trial p99s rose from 6.41 to 9.99 ms and the slowest trial reached 14.57 ms at p99. With 240 samples, p99 is only the third slowest observation in each run. Measure the tail on the deployment hardware before enabling this option.

Standalone renewals and tracked saves still issued 100 flushes for 100 writes in each main trial. Median per-trial mean sync time was 2.67 ms for renewals and 2.62 ms for saves. Single-writer sync latency is the largest measured component. The change leaves the sync barrier in place. A forced sync failure test also checked that both grouped callers receive an uncertain outcome and neither row becomes visible.

## Correctness and compatibility

All nine direct SQL queries produced the expected result on each provider. PulseDB previously matched two. The two membership checks still pass. The new matches cover simple lowercase quoted identifiers, an explicit backslash LIKE escape, ILIKE, one projection and filter CTE, ROW_NUMBER over one sort key, a top-level JSONB key test over JSON text, and one ungrouped COUNT with FILTER. See the [SQL limits](../docs/operations.md#automation-sql-subset) and [positive and negative tests](../tests/automation_sql.rs). These results cover specific statements. PostgreSQL collations, general window and CTE support, full JSONB operations and migration compatibility remain outside the test.

In addition to measuring the graph, the harness checks incoming and outgoing references, exact canvas bytes, an absent parent, empty collections, two assets and multiple links that multiply joined rows. The extra fixtures are added after all timed samples. Both providers also passed the signed builder's read and mutation cases, lease ownership and fencing checks, 20 two-client lease races per trial, rollback, cleanup and execution counter readback.

[Trial records](automation-upgrade.jsonl) include p99, throughput and PulseDB write counter deltas. The records distinguish the four main runs from the two control runs. The [original records](automation-dotnet.jsonl) remain separate.

## Local validation

The Windows release suite passed 323 tests with 9 ignored, including format compatibility checks against earlier binaries. The packaged .NET 10 EF tests passed, including crash recovery with 100,000 rows and a pending import. This iteration used a 15-second foreign-key load phase. Rust formatting and Clippy with decoder checks passed. These runs do not establish physical power-loss safety, Linux performance or production readiness.

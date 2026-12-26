# Composite grouping under concurrency

The 16-client text × UUID query dropped from **19.03 ms to 8.11 ms p95** across three matched trials, a 57% reduction. PostgreSQL measured 9.50 ms in the new runs. PulseDB met the pooled 10 ms goal, with one trial above it. This is a latency measurement for a specific query in a mixed workload.

## Composite query

The [third grouping statement](analytics-groups.sql) scans 8,192 rows, aggregates 2,048 text × UUID pairs and returns the first 32 ordered groups with SUM and COUNT. Each client rotates through all three grouping statements, issuing this one ten times per trial. At 16 clients that gives 480 timed composite calls per engine. Values below are pooled p50 / p95 in milliseconds, using nearest rank. The [previous run](analytics-tls.md) is a historical baseline on the same host.

| Clients | PulseDB before | PulseDB now | PostgreSQL now |
|---:|---:|---:|---:|
| 1 | 2.62 / 4.27 | 0.79 / 1.06 | 3.60 / 4.36 |
| 4 | 4.08 / 4.89 | 0.97 / 1.28 | 3.28 / 3.99 |
| 8 | 5.90 / 7.93 | 1.41 / 2.15 | 4.44 / 5.33 |
| 16 | 12.36 / 19.03 | 2.48 / 8.11 | 6.44 / 9.50 |

| 16-client trial | First engine | PulseDB p95 (ms) | PostgreSQL p95 (ms) | PulseDB calls ≥10 ms | PostgreSQL calls ≥10 ms |
|---|---|---:|---:|---:|---:|
| 1 | PulseDB | 3.81 | 8.90 | 0 | 0 |
| 2 | PostgreSQL | 4.69 | 8.96 | 0 | 2 |
| 3 | PulseDB | 10.28 | 10.18 | 13 | 10 |

All three grouping queries slowed down on PulseDB in trial 3. With only 160 composite observations per trial, the tail is sensitive to brief stalls. The measurements do not identify their cause.

## Both suites

Median queries per second across the three trials and pooled p95 in milliseconds. Each rate covers all three queries in that suite. At 16 clients grouping throughput more than doubled from 2,534 q/s. The separate inventory workload was slightly slower than the previous 1,507 q/s and 14.60 ms p95.

| Suite | Clients | PulseDB q/s | PostgreSQL q/s | PulseDB p95 | PostgreSQL p95 |
|---|---:|---:|---:|---:|---:|
| Grouping | 1 | 1,111 | 388 | 1.41 | 4.01 |
| Grouping | 4 | 3,765 | 1,566 | 1.57 | 3.60 |
| Grouping | 8 | 5,042 | 2,328 | 2.38 | 5.17 |
| Grouping | 16 | 5,693 | 2,551 | 7.40 | 8.75 |
| Inventory | 1 | 319 | 181 | 3.82 | 10.71 |
| Inventory | 4 | 1,118 | 704 | 4.39 | 9.12 |
| Inventory | 8 | 1,570 | 1,003 | 6.58 | 14.13 |
| Inventory | 16 | 1,446 | 1,123 | 16.20 | 24.53 |

| Query | PulseDB first use | PostgreSQL first use | PulseDB 16-client p95 | PostgreSQL 16-client p95 |
|---|---:|---:|---:|---:|
| Inventory aggregates | 5.89 | 5.38 | 16.04 | 16.89 |
| Filtered totals | 3.04 | 4.82 | 15.89 | 17.84 |
| Category groups | 7.03 | 8.63 | 16.53 | 29.46 |
| Text groups | 5.83 | 3.73 | 7.40 | 7.84 |
| UUID groups | 4.51 | 2.94 | 4.94 | 7.32 |
| Text × UUID | 1.18 | 3.78 | 8.11 | 9.50 |

First use is the median first call in milliseconds in the order shown. Prior statements can warm the same columns.

## Repeatability check

After the release tests finished, a fourth fresh pair ran PostgreSQL first. At 16 clients the composite p95 was 4.33 ms on PulseDB and 12.34 ms on PostgreSQL. Including this follow-up gives **7.34 ms versus 10.08 ms** across 640 composite samples per engine at 16 clients. Three of four PulseDB trials individually met the target. The tables above keep the original three-trial protocol for comparison. The four runs together verified 41,760 timed results.

## Implementation and reproduction

PulseDB snapshots each eligible key dictionary once per query. It assigns each combination a slot using the rank of each key and the number of possible values on each axis, including NULL. Observed groups share a contiguous array of accumulators. When the complete key specifies the ordering and HAVING is absent, only the requested prefix including OFFSET needs result construction. The scan still aggregates every input row. Larger domains and unsupported types retain the existing fallback. The [scan limits](../docs/operations.md) and PC17 storage format are unchanged.

Use the [same build and trial commands](analytics-tls.md#reproduction). Windows loopback, .NET 10.0.16, PulseDB.Data with pinned TLS and Npgsql 10.0.4 with VerifyFull against PostgreSQL 16.16 over TLS 1.3. All three fresh pairs of synthetic databases passed full comparisons of 32,768 inventory rows and 8,192 region rows. Across both engines the harness checked 31,320 timed results. Connections were open before timing. These measurements cover read-only traffic and a bounded result set. Returning every group, concurrent writes and remote networks require separate measurements.

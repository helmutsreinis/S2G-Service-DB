# Concurrent aggregate scans on Windows

This earlier embedded comparison predates the text and composite grouping changes. See [the matched .NET TLS comparison](analytics-tls.md) for the updated client and server results.

On this machine PulseDB reached 1,138 queries per second with 16 clients, against 903 for PostgreSQL 16.16. PostgreSQL led at four clients and on every first-use query. These results describe the two client paths and this synthetic data set. They do not establish an engine-only advantage.

## Repeated queries

Throughput is the median of three trials in queries per second. Trial rates are rounded to whole queries. The latency columns show the median and nearest-rank p95 in milliseconds pooled across all three trials at each concurrency level.

| Clients | PulseDB q/s | PostgreSQL q/s | PulseDB median / p95 | PostgreSQL median / p95 |
|---:|---:|---:|---:|---:|
| 1 | 190 | 163 | 4.45 / 7.96 | 5.50 / 10.88 |
| 4 | 554 | 578 | 5.85 / 11.10 | 6.40 / 12.86 |
| 8 | 1,004 | 737 | 6.91 / 12.45 | 8.43 / 17.20 |
| 16 | 1,138 | 903 | 12.97 / 20.99 | 13.25 / 32.80 |

| Clients | PulseDB trials | PostgreSQL trials |
|---:|---|---|
| 1 | 197, 190, 189 | 172, 163, 135 |
| 4 | 625, 553, 554 | 640, 578, 463 |
| 8 | 931, 1,017, 1,004 | 853, 737, 736 |
| 16 | 1,279, 1,138, 1,056 | 1,033, 903, 826 |

At 16 clients the category query accounts for much of the difference. PostgreSQL returned the two global aggregates faster at the median. PulseDB had a shorter p95 for all three queries.

| Query | PulseDB first | PostgreSQL first | PulseDB 16 clients median / p95 | PostgreSQL 16 clients median / p95 |
|---|---:|---:|---:|---:|
| All items | 29.07 | 5.30 | 11.76 / 17.68 | 9.13 / 25.91 |
| Active items, price × quantity | 16.79 | 5.14 | 11.46 / 17.64 | 10.11 / 26.24 |
| Totals by category | 25.83 | 8.53 | 16.05 / 23.54 | 19.35 / 37.67 |

First use is the median of one observation per fresh store, in query order. Each successive PulseDB query adds one or more missing columns to the cache. OS caches were left intact. PostgreSQL had already loaded and verified its rows. Startup, connection and setup times are excluded.

## What changed

The optimized executor evaluates numeric aggregates on cached columns, including a product of two fields. One integer or Boolean grouping key supports up to 64 distinct groups including NULL. Aggregate states are recomputed for each query. Warm PulseDB calls still validate the underlying checkpoint pages. First use still pays for projection and decoding. For larger group sets, joins, tenant-scoped reads and unsupported expressions the row executor remains available.

A separate short comparison on the same local codebase before and after enabling aggregate scans measured 7 → 237 q/s at one client and 48 → 1,281 q/s at 16 clients. Those exploratory runs used only 30 queries per client and a slightly different timer boundary. Use the longer trials above for the cross-engine comparison.

## Method and reproduction

* Both stores contain 32,768 synthetic rows with the same five fields, integer prices, 16 categories and a primary key on id. PulseDB checkpointed the table and PostgreSQL ran VACUUM ANALYZE. No Dils records or external services were used.
* Each engine ran the [same three queries](analytics.sql) on a fresh store per trial. Each client warmed all three queries before running 150 requests sequentially, rotating the starting query by client. Each engine executed 13,050 timed requests. Engines ran separately, PulseDB first in trials 1 and 3. No concurrent writers were present.
* Each harness checked timed results against its first result. Cross-engine comparison matched every output field and all 16 groups after conversion of PostgreSQL numeric strings to numbers. All expected values in this workload are small integers or halves. PostgreSQL verified all input rows against the generator. PulseDB reported column_scan for all three queries.
* PulseDB ran as embedded Rust with a thread per client. PostgreSQL used Node pg over IPv4 loopback without TLS, on a private cluster with SCRAM authentication. Client scheduling, serialization and transport differ. End-to-end throughput includes validation and client scheduling. Per-call latency excludes result assertions. No network-server, disk-cold, write or Linux comparison was performed.
* Run the commands below from the repository root on Windows with Rust, Node 22+, PostgreSQL 16 binaries and the dependencies in tools/postgresql installed. Use a shell without DATABASE_URL. The PostgreSQL harness creates a temporary cluster on 127.0.0.1 port 57384 and removes it on completion. Repeat each command three times in the order above. Each run line gives client count, elapsed microseconds and pairs of zero-based query index and call latency in microseconds.

```powershell
cargo run --release --locked --example analytics
node tools/postgresql/analytics.mjs 'C:\Program Files\PostgreSQL\16\bin'
```

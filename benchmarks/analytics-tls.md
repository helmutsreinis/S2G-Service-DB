# Matched .NET 10 analytical benchmark over TLS

See the [composite grouping follow-up](composite-tls.md) and [inventory follow-up](inventory-tls.md) for subsequent concurrent results. This report preserves the baseline.

## What was measured

Both servers ran on Windows on the same machine, using separate loopback ports. One .NET 10.0.16 process used ADO.NET on both sides, with the local PulseDB.Data driver over the native TLS protocol and Npgsql 10.0.4 against PostgreSQL 16.16. PulseDB pinned the trial certificate and checked the server name and validity. Npgsql used VerifyFull with a temporary CA. PostgreSQL accepted only hostssl sessions. The harness checked pg_stat_ssl at load and after the run. PostgreSQL reported TLS 1.3, fsync, synchronous_commit and full_page_writes enabled, with open_datasync on Windows. The workload is read-only during measurement.

Each trial used a new pair of stores, generated locally without marketplace data, external services or application connection strings. PulseDB checkpointed both tables. PostgreSQL ran VACUUM ANALYZE. There was a primary key on id and no analytical secondary indexes. A post-run comparison read all 32,768 items and 8,192 region rows in primary-key order on both sides. Every timed call had to return the same normalized fields as its reference result, including row order. The harness checks column_scan on all six PulseDB plans.

For each of three trials one engine ran at a time, PulseDB first in trials 1 and 3. Driver initialization used an unrelated one-row table. First use is one call per query in the listed order per trial, with the OS file cache left intact. Later queries can reuse columns loaded by earlier ones. This measures the first call of each statement in a session, not six independent cold starts.

After an untimed warm-up per session, each client issued one command at a time, rotating through its suite. The [original inventory suite](analytics.sql) ran 150 calls per client. The [additional grouping suite](analytics-groups.sql) ran 30 calls per client. All results were fully read and normalized. Timed work excludes connection setup, data loading and TLS handshakes. Each client had a dedicated open connection. There were 15,660 timed calls per engine. The two suites have different table sizes and output widths.

## Results

### Warm throughput and tail latency

Rates are median queries per second. The three trial rates are shown in parentheses. p95 is in milliseconds. Each engine ran 13,050 timed inventory queries and 2,610 timed additional grouping queries.

| Inventory clients | PulseDB q/s (trials) | PostgreSQL q/s (trials) | PulseDB p95 | PostgreSQL p95 |
|---:|---:|---:|---:|---:|
| 1 | 300 (272, 300, 372) | 167 (171, 151, 167) | 4.25 | 10.97 |
| 4 | 928 (928, 972, 928) | 457 (449, 459, 457) | 5.26 | 14.92 |
| 8 | 1,436 (1,436, 1,470, 1,410) | 862 (862, 848, 875) | 7.07 | 15.34 |
| 16 | 1,507 (1,509, 1,363, 1,507) | 1,099 (1,087, 1,111, 1,099) | 14.60 | 24.79 |

| Grouping clients | PulseDB q/s (trials) | PostgreSQL q/s (trials) | PulseDB p95 | PostgreSQL p95 |
|---:|---:|---:|---:|---:|
| 1 | 622 (533, 732, 622) | 378 (378, 399, 360) | 3.36 | 3.75 |
| 4 | 1,795 (1,795, 1,718, 1,804) | 1,091 (1,091, 1,140, 1,079) | 4.59 | 5.35 |
| 8 | 2,546 (2,470, 2,659, 2,546) | 2,087 (2,117, 2,087, 2,052) | 7.25 | 5.62 |
| 16 | 2,534 (2,534, 2,445, 2,865) | 2,753 (2,753, 2,675, 2,776) | 16.47 | 8.75 |

### First use and individual queries

All times in milliseconds. First is the median across three trials. The other columns give median / p95 at 16 clients. Each query has 2,400 timed samples at 16 clients in the inventory suite, or 480 in the grouping suite.

| Query | PulseDB first | PostgreSQL first | PulseDB 16 clients | PostgreSQL 16 clients |
|---|---:|---:|---:|---:|
| All items | 6.61 | 5.16 | 10.57 / 14.26 | 9.65 / 17.05 |
| Active inventory value | 3.44 | 5.03 | 10.37 / 14.47 | 10.73 / 18.31 |
| Category (16 groups) | 8.04 | 7.86 | 11.14 / 14.85 | 18.88 / 28.38 |
| Text (128 groups) | 5.77 | 3.68 | 2.90 / 5.39 | 4.95 / 7.82 |
| UUID (16 groups) | 4.77 | 3.42 | 1.98 / 4.02 | 3.80 / 7.08 |
| Text × UUID (2,048 groups, first 32 ordered) | 3.24 | 3.72 | 12.36 / 19.03 | 6.56 / 10.00 |

The slowest of the 18 PulseDB first calls took 9.38 ms. On the first pass, the narrow inventory table also populated the remaining eligible integer and Boolean fields. In the previous three trials without this optimization, the corresponding inventory first-use medians were 6.64, 6.45 and 10.85 ms. The difference is small for the first query and substantial on the following two. Results depend on query order and schema width.

With 16 clients the original mix reached 37% higher median throughput on PulseDB. In the grouping mix, PulseDB was 8% behind and its p95 was 88% higher. Text and UUID separately were faster on PulseDB at that concurrency. Ordering the first 32 out of 2,048 composite groups is the largest remaining latency gap. The short grouping trials are sensitive to scheduling noise and the two engines' throughput ranges overlap at 16 clients.

## Engine behavior

Up to eight grouping columns can combine integer, Boolean, text, varchar and UUID fields. The fast path falls back to ordinary grouping above 4,096 groups or when key storage exceeds its bounds. Tests compare all 4,096 groups against the row executor and exercise fallback at 4,097. The benchmark uses a smaller 2,048-group result with LIMIT 32. Each scan verifies checkpoint pages and recomputes aggregates. Ordered queries that cover the entire group key can select the required groups before constructing result rows when there is no HAVING predicate. See [operations](../docs/operations.md) for eligibility and limits. PC17 remains unchanged.

## Reproduction

Build the release server and the [benchmark project](../drivers/dotnet/Analytics/Program.cs) with Rust and .NET 10. Use a shell without DATABASE_URL. Supply the bin directory of a PostgreSQL distribution containing initdb and pg_ctl. The local .NET NuGet configuration defaults to cached packages. For an empty cache, restore Npgsql 10.0.4 from your approved package source. Run each trial to completion before starting the next.

```powershell
cargo build --locked --release --bin pulsedb
dotnet build drivers/dotnet/Analytics -c Release
$server = 'target/release/pulsedb.exe'
$pg = 'C:\Program Files\PostgreSQL\16\bin'
$driver = 'drivers/dotnet/Analytics/bin/Release/net10.0/Analytics.dll'
dotnet $driver $server $pg pulse > trial1.log
dotnet $driver $server $pg pg > trial2.log
dotnet $driver $server $pg pulse > trial3.log
node drivers/dotnet/Analytics/summarize.mjs trial1.log trial2.log trial3.log
```

A run line lists provider, suite number, clients, wall-clock microseconds, and JSON pairs of zero-based query index and call duration in microseconds. A first line records the first request separately. Compare the rate per trial using calls divided by wall time, then take the median across trials. Compute p95 using nearest rank across all samples at the same client count for that workload. Short trials, a single host and a synthetic distribution limit generalization. These results do not measure write durability, cold disks, large joins or Linux performance.

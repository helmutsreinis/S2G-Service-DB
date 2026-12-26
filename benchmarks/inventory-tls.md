# Inventory analytics at 16 clients

**PulseDB reached 5.23 ms p95 at 16 clients**, down 68% from the [previous 16.20 ms](composite-tls.md). Median throughput rose from 1,446 to 4,081 queries per second. PostgreSQL measured 28.17 ms p95 and 1,010 queries per second in the new trials.

All three PulseDB trials cleared the 10 ms p95 goal. Of 7,200 inventory calls per engine at this concurrency, one PulseDB call reached 10 ms or more (maximum 12.48 ms). PulseDB p99 was 6.49 ms and PostgreSQL p99 was 38.01 ms. The target concerns the 95th percentile, so these results do not guarantee a maximum latency.

See the [million-row and mixed-workload follow-up](scale-tls.md) for larger tables and the original benchmark rerun.

## Inventory trials

Each row covers 2,400 timed calls per engine at 16 clients. Each connection ran the same three [inventory queries](analytics.sql) 50 times apiece. Times are milliseconds.

| Trial | First engine | PulseDB q/s | PostgreSQL q/s | PulseDB p95 | PostgreSQL p95 |
|---|---|---:|---:|---:|---:|
| 1 | PulseDB | 4,081 | 917 | 5.32 | 31.89 |
| 2 | PostgreSQL | 4,116 | 1,010 | 4.97 | 26.88 |
| 3 | PulseDB | 3,972 | 1,087 | 5.38 | 24.87 |

## Concurrency sweep

Throughput is the median of the three per-trial rates. Latencies are pooled nearest-rank p50 / p95 in milliseconds. “Before” uses the previous three-trial PulseDB baseline. Rates are for each mix as a whole.

| Inventory clients | Before p95 | PulseDB p50 / p95 | PostgreSQL p50 / p95 | PulseDB q/s | PostgreSQL q/s |
|---:|---:|---:|---:|---:|---:|
| 1 | 3.82 | 2.36 / 3.36 | 5.85 / 11.08 | 414 | 150 |
| 4 | 4.39 | 2.97 / 3.93 | 7.00 / 13.99 | 1,301 | 464 |
| 8 | 6.58 | 3.10 / 4.15 | 7.96 / 15.53 | 2,519 | 847 |
| 16 | 16.20 | 3.80 / 5.23 | 14.39 / 28.17 | 4,081 | 1,010 |

| [Grouping](analytics-groups.sql) clients | Before p95 | PulseDB p50 / p95 | PostgreSQL p50 / p95 | PulseDB q/s | PostgreSQL q/s |
|---:|---:|---:|---:|---:|---:|
| 1 | 1.41 | 0.98 / 1.94 | 2.65 / 4.23 | 937 | 353 |
| 4 | 1.57 | 1.13 / 1.78 | 3.04 / 5.09 | 3,446 | 1,142 |
| 8 | 2.38 | 1.63 / 3.08 | 4.16 / 7.61 | 4,484 | 1,583 |
| 16 | 7.40 | 2.46 / 4.68 | 5.54 / 9.97 | 5,617 | 2,522 |

Grouping at 1, 4 and 8 clients was slower than the previous PulseDB measurements. At 16 clients grouping throughput was close to the prior 5,693 q/s and p95 improved. PostgreSQL also varied across runs. Historical comparisons include machine and scheduling variability.

## Individual statements

First use is the median first call in the listed order, with OS caches intact. The last two columns show warm p95 with 16 clients. All values are milliseconds.

| Statement | PulseDB first | PostgreSQL first | PulseDB p95 | PostgreSQL p95 |
|---|---:|---:|---:|---:|
| Inventory SUM, AVG, MIN, MAX | 5.84 | 5.11 | 4.93 | 21.49 |
| Filtered price × quantity and aggregates | 2.59 | 4.58 | 4.96 | 21.45 |
| Inventory grouped by category | 6.53 | 8.73 | 5.50 | 31.89 |
| Text groups | 6.99 | 3.95 | 5.13 | 8.70 |
| UUID groups | 6.75 | 3.01 | 3.53 | 7.61 |
| Text × UUID, first 32 of 2,048 | 1.21 | 3.66 | 4.47 | 11.97 |

## Changes and safeguards

- Concurrent readers of the same eligible immutable checkpoint base can share a page verification pass started after they requested verification. Requests arriving during I/O require a subsequent pass. Failed checks and cancellations cannot satisfy waiters. Serial scans still read and validate the pages every time. See [eligibility and limits](../docs/operations.md).
- Each query still evaluates its own predicate and aggregates. For eligible integer inputs the engine selects rows within a block and binds the operand columns once per aggregate per block. It preserves row order within each reduction, skips NULL operands and falls back on checked integer overflow. Sparse or NULL grouping keys retain the general loop.
- A separate exploratory trial with only the verification change reached 2,773 q/s and 8.06 ms p95 for 16-client inventory. It is excluded from all tables. A single intermediate run cannot establish the exact effect of each change.
- PC17, WAL, checkpoint encoding and durability settings are unchanged.

## Reproduction and limits

Use the [same commands and sampling protocol](analytics-tls.md#reproduction). Both servers ran locally on Windows with .NET 10.0.16, PulseDB.Data over pinned TLS and Npgsql 10.0.4 using VerifyFull against PostgreSQL 16.16. PostgreSQL reported TLS 1.3, fsync, synchronous_commit and full_page_writes enabled, with open_datasync. Each trial used fresh synthetic stores, checkpointed on PulseDB and vacuum-analyzed on PostgreSQL. All 32,768 inventory rows and 8,192 region rows matched after each trial. The harness compared normalized results across 31,320 timed calls on the two engines.

The workload used dedicated warm connections, no concurrent writers and no secondary analytical indexes. Connection setup and TLS handshakes were outside timing. The 4.04× inventory throughput ratio applies to this synthetic mix on this host. Real application data, concurrent writes, remote networks and Linux need separate measurements.

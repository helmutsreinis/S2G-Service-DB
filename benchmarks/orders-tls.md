# Inventory reservations, inserts and atomic orders over TLS

For three-SKU baskets, payment records, restocking and concurrent checkpoints, see [sustained ecommerce over TLS](store-tls.md).

At 64 logical writers, grouping ready orders raised PulseDB throughput from 9,802 to **12,150 orders/s** on .NET (+24%) and from 8,290 to **12,235 orders/s** on Node.js (+48%). Order p99 fell from 9.71 to 7.61 ms on .NET and from 11.47 to 6.79 ms on Node.js. The largest differences from PostgreSQL occurred when all orders needed the same SKU. The independent insert control shows the smaller gap without that bottleneck.

Grouping did not always help. At 32 .NET writers the direct reservation path was slightly faster and had a lower p99 (7.63 vs 10.97 ms). Node.js direct inserts trailed PostgreSQL at every concurrency level. Use batches for independent work that is already available.

## Results

Rates are completed business operations per second. PG is PostgreSQL. Direct and pipeline are PulseDB. A pipeline uses 16 independent operations per request, so 64 logical writers use four concurrent requests. PostgreSQL and direct PulseDB use one request per writer.

| Driver | Writers | Task | PG/s | Direct/s | Pipeline/s | PG p99 ms | Direct p99 ms | Pipeline p99 ms |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| .NET | 16 | reserve | 347 | 4,392 | 4,359 | 186.60 | 7.51 | 4.24 |
| .NET | 16 | insert | 2,978 | 4,102 | 4,242 | 9.81 | 10.10 | 7.75 |
| .NET | 16 | order | 351 | 3,291 | 4,543 | 191.80 | 16.56 | 4.05 |
| .NET | 32 | reserve | 345 | 8,082 | 7,962 | 442.13 | 7.63 | 10.97 |
| .NET | 32 | insert | 5,628 | 7,727 | 8,804 | 7.18 | 4.89 | 5.41 |
| .NET | 32 | order | 347 | 7,581 | 8,496 | 402.41 | 5.24 | 4.93 |
| .NET | 64 | reserve | 330 | 8,934 | 15,125 | 970.90 | 16.58 | 5.28 |
| .NET | 64 | insert | 10,241 | 10,920 | 13,535 | 10.90 | 9.29 | 6.26 |
| .NET | 64 | order | 328 | 9,802 | 12,150 | 968.82 | 9.71 | 7.61 |
| Node.js | 16 | reserve | 349 | 2,569 | 4,587 | 192.29 | 12.73 | 5.78 |
| Node.js | 16 | insert | 3,081 | 2,636 | 3,959 | 6.63 | 13.65 | 8.56 |
| Node.js | 16 | order | 354 | 2,659 | 4,194 | 196.17 | 12.73 | 4.43 |
| Node.js | 32 | reserve | 341 | 4,972 | 7,908 | 424.15 | 11.24 | 7.44 |
| Node.js | 32 | insert | 5,330 | 5,055 | 7,836 | 13.61 | 9.47 | 7.56 |
| Node.js | 32 | order | 349 | 4,848 | 7,505 | 424.59 | 11.21 | 7.20 |
| Node.js | 64 | reserve | 340 | 8,826 | 13,631 | 960.83 | 11.06 | 9.17 |
| Node.js | 64 | insert | 9,434 | 8,907 | 14,646 | 10.46 | 10.02 | 6.73 |
| Node.js | 64 | order | 340 | 8,290 | 12,235 | 948.67 | 11.47 | 6.79 |

All 18 verification checks passed across 258,048 timed operations, plus warm-ups. No extra order was inserted after stock ran out.

## What each operation does

- **reserve** decrements the same SKU by one with `UPDATE ... SET qty=qty-1 WHERE id=1 AND qty>=1`. Every timed request must affect exactly one row.
- **insert** inserts one unique event into an initially empty table. This is the independent write control.
- **order** reserves one unit of the same second SKU and creates a uniquely keyed order in the same commit. PulseDB uses one guarded atomic member per order. PostgreSQL uses one data-modifying CTE with `UPDATE ... RETURNING` feeding `INSERT ... SELECT`. A separate PulseDB test checks that a duplicate order rolls the stock change back.

Each trial uses fresh tables and one integer primary key per table. Four untimed warm-up rounds and 128 timed rounds per logical writer, no retries or think time. At each concurrency level the engines receive the same IDs and initial stock. The verifier checks zero remaining stock on both SKUs, attempts one extra reservation and order, and checks both the exact row count and every expected ID range and SKU. The unique key plus range and count checks rule out missing and duplicate records. This is a compact synthetic ordering workload without secondary indexes, payment processing, external services, or preexisting order history.

## How to read the comparison

Each driver opens 16, 32 or 64 TLS sessions. The direct cases issue one outstanding operation per session. In the pipeline cases ready writes are grouped by 16, so 16/32/64 **logical writers** have 1/2/4 simultaneous requests respectively. Every member is a separate autocommit. The order's two steps form one member. The timer includes creating the ready group, the round trip, and checking the replies. Pipeline latency is the time to receive the entire group and is never divided by 16. There is no waiting for arrivals. PostgreSQL used unbatched Npgsql and pg, without PostgreSQL pipeline mode. Compare the direct columns for equal in-flight request counts.

One run per configuration on Windows loopback. PulseDB used native pinned TLS, adaptive grouping, zero fixed wait, a 64-member group ceiling and a 256 MiB scan budget. PostgreSQL 16.16 used verified TLS 1.3, fsync, synchronous_commit, full_page_writes and fsync_writethrough. .NET 10.0.16 used PulseDB.Client and Npgsql 10.0.4. Node 22.15.1 used the native pool and pg 8.23.1. The .NET run tested the pipeline first and PostgreSQL last, and Node reversed that order. No PC17, WAL, sync-before-acknowledgement or recovery changes.

The shared row serializes conflicting updates in PostgreSQL. PulseDB can validate successive changes to the same row in FIFO order before a shared flush. The large ratios here apply to that contention pattern. Several fast steps finish in under a second, with only 128–512 timed pipeline requests per step. Tail percentiles are indicative. Repeat with more rounds before sizing a deployment.

## Repeat locally

Use the [release build and launcher setup](concurrency-tls.md) from the repository root with DATABASE_URL unset. Both commands create disposable synthetic databases with temporary credentials. Argument four is the number of timed rounds per writer, from 1 to 1024.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
$env:BENCH_GROUP_MAX = $null
$env:BENCH_ADAPTIVE = '1'
dotnet $driver $server $pg pulse 128 orders
dotnet $driver $server $pg pg 128 node-orders
```

See the [.NET launcher and verifier](../drivers/dotnet/Analytics/OrderBench.cs), [Node runner](../tools/postgresql/node-orders.mjs) and [all 54 measurements](orders-tls.csv). Each output line beginning with `orders` contains driver, mode, workload, logical writers, request width, operation count, operations/s, and p50, p95 and p99 milliseconds. Require nine successful verification lines and a final WAL and TLS check per driver.

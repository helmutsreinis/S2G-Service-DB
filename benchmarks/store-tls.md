# Sustained ecommerce over TLS

With 64 direct clients and three background checkpoints per two-minute run, PulseDB completed **2.61× as many checkouts per second on .NET** and **2.45× on Node.js** as PostgreSQL. All six trials used the same basket rules and fully synchronous writes. The workload concentrates demand on eight popular SKUs. The [earlier single-SKU test](orders-tls.md) measured a simpler order and a different contention pattern.

The pipeline added 2.4% on .NET and 5.1% on Node.js over direct PulseDB. Replenishment showed a larger improvement. Its p99 fell from 24.91 to 11.46 ms on .NET and from 25.56 to 14.35 ms on Node.js. The pipeline also reduces the number of simultaneous requests, which can affect contention.

**Remaining gaps.** PostgreSQL completed checkpoints faster and served indexed payment lookups faster in both direct runs. PulseDB direct Node.js payment p95 was 6.83 ms versus 0.64 ms. PulseDB's third checkpoint took 4.26–4.81 seconds across trials, up from 2.86–3.23 seconds for the first. Completed order counts continued rising throughout all 18 checkpoint intervals. The databases held different numbers of rows at the same wall-clock time, so duration alone cannot establish relative checkpoint efficiency.

**Verification.** Across both databases the verifier checked 1,858,176 sales, 5,574,528 lines, 1,858,176 payment records and 264 closing inventory balances per trial. All balances matched. Each run also validated its indexed lookups. The six runs included 116,136 three-SKU refills.

## Checkout throughput and latency

| Runtime | Mode | Orders | Orders/s | p50 ms | p95 ms | p99 ms | Worst ms |
|---|---|---:|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 149,264 | 1,235 | 32.09 | 140.85 | 265.53 | 2393.74 |
| .NET | PulseDB direct | 387,088 | 3,224 | 18.57 | 24.45 | 28.42 | 55.00 |
| .NET | PulseDB pipeline | 396,288 | 3,300 | 18.27 | 24.39 | 28.09 | 64.94 |
| Node.js | PostgreSQL | 154,176 | 1,277 | 31.17 | 132.11 | 268.86 | 2132.39 |
| Node.js | PulseDB direct | 375,968 | 3,127 | 19.07 | 24.64 | 29.17 | 50.78 |
| Node.js | PulseDB pipeline | 395,392 | 3,287 | 18.23 | 23.79 | 28.45 | 43.78 |

## Checkpoints under load

| Runtime | Mode | First s | Second s | Third s | Orders completed during checkpoints | Checkout p99 during ms | Checkout p99 outside ms |
|---|---|---:|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 1.29 | 1.15 | 1.12 | 3,159 | 391.32 | 261.44 |
| .NET | PulseDB direct | 3.23 | 3.98 | 4.80 | 32,634 | 37.13 | 27.13 |
| .NET | PulseDB pipeline | 2.86 | 3.54 | 4.54 | 31,616 | 31.75 | 27.66 |
| Node.js | PostgreSQL | 1.38 | 1.04 | 0.99 | 3,124 | 398.95 | 265.17 |
| Node.js | PulseDB direct | 2.89 | 3.59 | 4.81 | 31,596 | 32.69 | 27.93 |
| Node.js | PulseDB pipeline | 2.95 | 3.35 | 4.26 | 30,144 | 31.83 | 27.73 |

## Inventory and payment traffic

Each completed cycle includes one replenishment and one indexed payment read per buyer. Each count below applies separately to both operations.

| Runtime | Mode | Cycles | Refill p95 ms | Refill p99 ms | Payment read p95 ms | Payment read p99 ms |
|---|---|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 9,329 | 146.05 | 280.23 | 0.50 | 1.84 |
| .NET | PulseDB direct | 24,193 | 20.25 | 24.91 | 1.84 | 3.30 |
| .NET | PulseDB pipeline | 24,768 | 7.69 | 11.46 | 0.41 | 0.67 |
| Node.js | PostgreSQL | 9,636 | 133.45 | 294.29 | 0.64 | 1.64 |
| Node.js | PulseDB direct | 23,498 | 20.90 | 25.56 | 6.83 | 7.39 |
| Node.js | PulseDB pipeline | 24,712 | 7.88 | 14.35 | 1.39 | 1.87 |

## Throughput as the tables grew

These are orders per second. Counts are based on completed replies. The first interval includes startup and the last includes draining partial cycles.

| Runtime | Mode | 0–30 s | 30–60 s | 60–90 s | 90 s to end |
|---|---|---:|---:|---:|---:|
| .NET | PostgreSQL | 1,265 | 1,228 | 1,227 | 1,222 |
| .NET | PulseDB direct | 3,570 | 3,199 | 3,099 | 3,026 |
| .NET | PulseDB pipeline | 3,509 | 3,061 | 3,351 | 3,276 |
| Node.js | PostgreSQL | 1,288 | 1,273 | 1,286 | 1,261 |
| Node.js | PulseDB direct | 3,252 | 3,041 | 3,161 | 3,053 |
| Node.js | PulseDB pipeline | 3,531 | 3,181 | 3,317 | 3,122 |

## What the clients did

Each fresh store starts with 264 SKUs, 4,096 units per SKU and empty sales, line and payment tables. Each basket selects one of eight popular items and two items from different groups of 128. It uses quantities 1, 2 and 1. The buyer and cycle number determine the basket. Both drivers and engines use the same generator. The runs use a fixed duration, so faster configurations commit more orders and do more checkpoint work.

- **Checkout** reserves inventory in ascending SKU order, writes one order and three lines, and records the payment amount in integer cents. All eight changes commit together. PostgreSQL uses one server-side PL/pgSQL function call per transaction. PulseDB uses one guarded atomic command per transaction. There is no payment processor, external delivery or real customer data.
- **Replenishment** returns the units sold in each 16-order cycle in a separate three-SKU transaction. Buyers replenish while other buyers continue to place orders. This is a closed-loop workload without a separate warehouse service, think time or automatic retries. Initial stock covers all overlapping cycles. The measured traffic targets successful checkouts.
- **Indexes** include sales by customer, lines by order, lines by SKU, and a unique payment key by order. Each buyer reads the last payment by order ID once per cycle and checks the amount. The lookup is against an indexed column. Plans were not forced.
- **Checkpoints** use one separate TLS session. The client requests checkpoints at 30, 60 and 90 seconds after an initial untimed checkpoint. The overlap measure includes requests that began before a checkpoint finished and ended after it started. Completion counts only include replies received during the checkpoint. The intervals include network and scheduling time. These intervals are observational. There was no separate checkpoint-disabled control.
- **Verification** streams every persisted row visible at the end of the run. The verifier derives expected IDs, customer, SKUs, quantities and payment totals from per-buyer progress. It checks key membership, unique row counts, matches each payment to its expected order, and requires every SKU to finish at 4,096 units. A separate [rollback and replay test](../tests/transactions.rs) exercises a duplicate payment, an unavailable third SKU and a reopen after a checkpoint.

## Measurement limits

Windows loopback with synchronous durable writes. The clients used .NET 10.0.16 with PulseDB.Client and Npgsql 10.0.4, and Node.js 22.15.1 with the native PulseDB pool and pg 8.23.1. PostgreSQL 16.16 negotiated TLS 1.3. The PulseDB driver pins the server certificate. The PostgreSQL fixture uses verified TLS, fsync, synchronous_commit, full_page_writes and fsync_writethrough. PulseDB uses adaptive grouping with no fixed wait and a maximum group of 64. No storage format or durability changes were made. The timing window includes the first orders on empty tables and draining the last cycle, and excludes connection establishment, setup and final verification. The final quarter includes drain time.

Both direct configurations use 64 sessions with one outstanding request each. The opt-in PulseDB pipeline groups eight independent checkouts in one request on each of eight sessions. Replenishments use the same width. Payment reads run individually. Pipeline latency measures the whole group with validation, without dividing by eight. No PostgreSQL pipeline was tested. Each configuration ran once. Differences between runs can reflect machine load, contention and table size. These results describe the specified ordering pattern and do not establish production sizing or power-loss survival.

## Reproduction

Follow the [analytics setup](concurrency-tls.md) and build the current local server and drivers. Run from the repository root with DATABASE_URL unset. The program creates disposable loopback fixtures, measures just the named provider and disposes both stores. Each run should finish with four verified row counts and a final `store verified` line. The first PostgreSQL connection check also runs during fixture setup on PulseDB trials.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
$env:BENCH_GROUP_MAX = $null
$env:BENCH_ADAPTIVE = '1'
$env:BENCH_SHARED_ROW = $null
dotnet $driver $server $pg pulse 120 store > spnet.log
dotnet $driver $server $pg pg 120 store > sgnet.log
dotnet $driver $server $pg pulse 120 store-batch > sbnet.log
dotnet $driver $server $pg pulse 120 node-store-batch > sbnode.log
dotnet $driver $server $pg pg 120 node-store > sgnode.log
dotnet $driver $server $pg pulse 120 node-store > spnode.log
node drivers/dotnet/Analytics/store.mjs spnet.log sgnet.log sbnet.log sbnode.log sgnode.log spnode.log > store.csv
```

[.NET workload and common verifier](../drivers/dotnet/Analytics/StoreBench.cs) · [Node.js workload](../tools/postgresql/node-store.mjs) · [Summary validator](../drivers/dotnet/Analytics/store.mjs) · [Measurement CSV](store-tls.csv)

CSV latencies and boundaries use milliseconds. The three checkpoint rows give completed checkouts in the operations column, one checkpoint request, and the checkpoint duration in max_ms. Quarter rows group requests by completion time. Reported p50, p95 and p99 use the nearest rank over responses.

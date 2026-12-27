# Node.js write scheduling and shared-row contention over TLS

## Same SQL on both engines

One million synthetic inventory rows on Windows loopback. Each writer repeatedly ran `UPDATE bench.items SET qty=qty+1 WHERE id=…` with one outstanding autocommit. The distinct test uses one key per writer, spaced 512 rows apart. The shared test directs every writer to id 0. No pacing, automatic retries or concurrent readers. The runs used the original adaptive deadline. See [the preceding measurements](write-scaling-tls.md) and [fixture details](scale-tls.md).

| Driver | Keys | Writers | PulseDB commits/s | PostgreSQL commits/s | PulseDB p95 / p99 ms | PostgreSQL p95 / p99 ms |
|---|---|---:|---:|---:|---:|---:|
| Node.js | Distinct | 16 | 3,271 | 2,908 | 7.32 / 8.05 | 6.21 / 7.79 |
| Node.js | Distinct | 32 | 5,368 | 5,581 | 8.21 / 9.26 | 6.75 / 8.92 |
| Node.js | Distinct | 64 | 8,583 | 10,080 | 9.94 / 11.83 | 7.81 / 9.41 |
| Node.js | Shared | 16 | 3,287 | 350 | 7.34 / 8.12 | 128.00 / 195.90 |
| Node.js | Shared | 32 | 5,525 | 348 | 7.95 / 8.92 | 279.37 / 444.09 |
| Node.js | Shared | 64 | 8,815 | 334 | 9.18 / 28.69 | 651.66 / 1,064.35 |
| .NET | Distinct | 16 | 4,413 | 2,920 | 4.28 / 6.25 | 6.02 / 7.39 |
| .NET | Distinct | 32 | 7,528 | 5,665 | 5.32 / 7.43 | 6.24 / 7.84 |
| .NET | Distinct | 64 | 10,386 | 10,764 | 8.66 / 10.05 | 6.97 / 9.13 |
| .NET | Shared | 16 | 4,664 | 358 | 3.92 / 5.63 | 127.33 / 187.91 |
| .NET | Shared | 32 | 8,181 | 353 | 4.55 / 6.35 | 281.55 / 432.10 |
| .NET | Shared | 64 | 11,368 | 341 | 7.90 / 8.75 | 667.19 / 1,068.59 |

A hot counter is a special case. PostgreSQL serializes conflicting updates to one row until each transaction releases its lock. PulseDB can prepare successive increments against the previous pending value and share one durable sync. Independent rows gave a much closer result. The single-row advantage cannot be extrapolated to arbitrary SQL, long transactions or multi-row writes.

The Node driver dispatches immediately on an idle connection and reads replies with one listener per session, including fragmented frames. Parameterless primitive SQL strings use a fixed envelope with JSON string escaping. Parameterized requests keep the normal numeric and command checks. The ordinary SQL trials did **not** show a p99 improvement over the preceding report. At 64 distinct writers Node rose from 10.52 to 11.83 ms and the unchanged .NET client rose from 8.88 to 10.05 ms. These are separate short runs subject to machine load. A longer server deadline, deferral to the end of the Node poll turn and a smaller server I/O pool were also tried. None was retained.

## Node.js native counter pipeline

The Node pool's [increment method](../drivers/node/README.md) schedules up to 32 independent positive increments together. It sends full groups immediately and flushes smaller groups on the next microtask. Each increment still has its own authorization, outcome, and WAL frame for an applied change. An invalid member can fail independently. No retries are automatic. This feature requires an updated server and driver.

```js
const results = await Promise.allSettled(
  items.map(({ id, amount, operationId }) =>
    pool.increment("bench.items", id, "qty", amount, operationId),
  ),
);
```

Check each result for rejection or `affected: 0`. Use a unique operation ID per intended change when retry safety is needed. The timed trials omit operation IDs and never retry. Await pending calls before closing the pool.

Here the writers are logical callers. The pool opened the same number of TLS sessions, but at 64 callers two 32-member requests can carry a whole round. PostgreSQL still ran individual SQL updates. This is a comparison of ways to perform a counter operation. No PostgreSQL pipeline or multi-row statement was tested.

| Keys | Writers | PulseDB increments/s | PostgreSQL SQL updates/s | PulseDB p95 / p99 ms | PostgreSQL p95 / p99 ms |
|---|---:|---:|---:|---:|---:|
| Distinct | 16 | 4,733 | 2,705 | 3.90 / 4.46 | 6.54 / 25.89 |
| Distinct | 32 | 8,323 | 5,598 | 4.54 / 5.42 | 6.63 / 8.55 |
| Distinct | 64 | 14,392 | 10,198 | 5.23 / 5.75 | 7.55 / 8.97 |
| Shared | 16 | 4,845 | 339 | 3.80 / 4.45 | 131.70 / 219.70 |
| Shared | 32 | 8,906 | 349 | 4.13 / 4.78 | 282.83 / 464.73 |
| Shared | 64 | 15,444 | 330 | 4.88 / 5.60 | 664.52 / 1,069.09 |

At 64 distinct writers, throughput increased 68% over the ordinary Node SQL run and p99 fell 51%. Average frames per flush increased from 37.04 to 64.00. At 64 shared writers, throughput increased 75% and p99 fell 80%. These gains apply to the explicit increment method. General SQL is unchanged at the server. The pipeline trials used the same storage and scheduling settings as the SQL trials with increment support added to the allowed native commands.

## Million-row analytical checks

The [queries](analytics.sql), cache allowance and client counts match the preceding trials. Inventory ran with 16 readers. Mixed ran for about eight seconds with 12 readers and four writers issuing 800 SQL updates at a combined target of 100/s. These timings use **PulseDB / PostgreSQL** in ms.

| Driver | Inventory p95 | Fixed grouping p95 | Mixed read p95 | Mixed write p95 | Mixed write p99 |
|---|---:|---:|---:|---:|---:|
| Node.js | 43.53 / 841.56 | 12.50 / 11.11 | 47.36 / 718.63 | 19.69 / 6.58 | 22.99 / 7.65 |
| .NET | 41.09 / 773.08 | 10.57 / 9.33 | 41.78 / 695.73 | 18.62 / 28.53 | 21.13 / 40.88 |

## Measurement and reproduction

Single trials per configuration. Each write step lasted 30 seconds plus time to finish outstanding requests, ascending from 16 to 32 to 64 writers. Client latency includes queueing and the TLS round trip. Percentiles use nearest rank over all completed operations. Before resetting counters, each writer had to complete at least one operation. The quantity stored in each row had to equal the sum of all acknowledgements for that row. The harness also validates the aggregate after reset and compares acknowledged PulseDB writes with WAL frame deltas.

The Windows loopback fixture used Node.js 22.15.1 with the native pool and pg 8.23.1, and .NET 10.0.16 with PulseDB.Data and Npgsql 10.0.4. PulseDB pinned TLS, adaptive group commit, zero fixed wait, 64 maximum requests and a 256 MiB scan cache. PostgreSQL 16.16 verified TLS 1.3, server identity, fsync, synchronous_commit, full_page_writes and fsync_writethrough. No changes to PC17, recovery or the durability boundary. A successful response still requires synchronization before publication. This test does not simulate physical power cuts.

Follow the [build and launcher instructions](concurrency-tls.md) with no DATABASE_URL or inherited benchmark overrides. Use the same one-million-row saturation commands with these settings in a fresh PowerShell session. PulseDB ran first for distinct SQL, PostgreSQL first for shared SQL. Use the ordinary scale commands for mixed trials.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
$env:BENCH_GROUP_MAX = $null
$env:BENCH_NODE_INCREMENT = $null
$env:BENCH_SHARED_ROW = '0'
dotnet $driver $server $pg pulse 1000000 node-saturate > nfinalnode.log
dotnet $driver $server $pg pulse 1000000 saturate > nnet.log
$env:BENCH_SHARED_ROW = '1'
dotnet $driver $server $pg pg 1000000 node-saturate > nhotnode.log
dotnet $driver $server $pg pg 1000000 saturate > nfinalhotnet.log
$env:BENCH_NODE_INCREMENT = '1'
$env:BENCH_SHARED_ROW = '0'
dotnet $driver $server $pg pulse 1000000 node-saturate > nincnode.log
$env:BENCH_SHARED_ROW = '1'
dotnet $driver $server $pg pg 1000000 node-saturate > nsharedincnode.log
$env:BENCH_SHARED_ROW = $null
$env:BENCH_NODE_INCREMENT = $null
node drivers/dotnet/Analytics/saturation.mjs nincnode.log nsharedincnode.log
```

See [per-trial totals, latency and writer counts](hot-row-tls.json). Each timing CSV is labeled by trial and database. The mixed and read-only files use nmixnode and nmixnet. Durations are in microseconds. The window column repeats for each operation in a step.

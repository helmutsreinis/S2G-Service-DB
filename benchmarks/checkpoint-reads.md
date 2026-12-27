# Checkpoint and payment lookup latency under write load

**All 12 PulseDB checkpoints in the original .NET and Node configurations finished in 1.11–1.86 seconds.** In the [previous runs](store-tls.md) they took 2.86–4.81 seconds. PostgreSQL still had shorter checkpoints in each corresponding trial.

**The Node.js pipeline with eight worker threads reached both targets in the same trial.** It handled 3,324 orders/s, with 0.479 ms payment lookup p95 and 1.15, 1.49 and 1.87 second checkpoints. PostgreSQL with eight workers delivered 1,244 orders/s and 0.601 ms lookup p95. The direct 64-session PulseDB run with eight workers reached 1.724 ms p95 and had the one checkpoint above target, at 2.49 seconds. The server measured 244 ms of WAL copy lock waits and 316 ms of catch-up lock waits during that checkpoint. Across all six PulseDB configurations 17 of 18 checkpoints finished within two seconds.

**One Node event loop still missed the read target.** Direct lookup p95 was 6.915 ms, similar to the previous 6.833 ms. The single-loop pipeline improved from 1.389 to 1.272 ms. Spreading the same buyers over workers reduced client-observed latency. This comparison cannot isolate the engine’s contribution from scheduling and contention.

Across nine trials the verifier checked 2,850,768 sales, 8,552,304 line items, 2,850,768 payments and all 264 inventory balances per trial. All checks passed.

## Same client layout as the previous benchmark

| Runtime | Mode | Prior third checkpoint s | Current third checkpoint s | Time reduction | Prior lookup p95 ms | Current lookup p95 ms |
|---|---|---:|---:|---:|---:|---:|
| .NET | PulseDB direct | 4.80 | 1.83 | 61.9% | 1.836 | 1.721 |
| .NET | PulseDB pipeline | 4.54 | 1.83 | 59.8% | 0.414 | 0.330 |
| Node.js | PulseDB direct | 4.81 | 1.86 | 61.3% | 6.833 | 6.915 |
| Node.js | PulseDB pipeline | 4.26 | 1.83 | 57.0% | 1.389 | 1.272 |

## Checkout throughput and latency

| Runtime | Mode | Orders | Orders/s | p50 ms | p95 ms | p99 ms | Worst ms |
|---|---|---:|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 151,392 | 1,253 | 29.73 | 141.25 | 284.64 | 1556.40 |
| .NET | PulseDB direct | 398,336 | 3,314 | 18.13 | 22.86 | 27.96 | 56.62 |
| .NET | PulseDB pipeline | 433,152 | 3,602 | 16.69 | 21.29 | 25.57 | 41.63 |
| Node.js | PostgreSQL | 149,248 | 1,233 | 28.55 | 148.32 | 315.18 | 2375.11 |
| Node.js | PulseDB direct | 377,056 | 3,136 | 18.81 | 25.25 | 30.90 | 69.63 |
| Node.js | PulseDB pipeline | 405,888 | 3,376 | 17.67 | 22.87 | 27.22 | 48.83 |

## Checkpoints under load

| Runtime | Mode | First s | Second s | Third s | Orders completed during checkpoints | Checkout p99 during ms | Checkout p99 outside ms |
|---|---|---:|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 0.84 | 0.90 | 1.24 | 2,538 | 440.61 | 280.25 |
| .NET | PulseDB direct | 1.15 | 1.60 | 1.83 | 12,174 | 33.14 | 26.40 |
| .NET | PulseDB pipeline | 1.24 | 1.68 | 1.83 | 13,552 | 30.75 | 23.92 |
| Node.js | PostgreSQL | 0.83 | 1.05 | 1.21 | 2,841 | 506.41 | 310.17 |
| Node.js | PulseDB direct | 1.11 | 1.70 | 1.86 | 11,401 | 55.62 | 29.62 |
| Node.js | PulseDB pipeline | 1.21 | 1.44 | 1.83 | 12,064 | 40.04 | 26.11 |

## Inventory and payment traffic

Each completed cycle includes one replenishment and one indexed payment read per buyer. Each count below applies separately to both operations.

| Runtime | Mode | Cycles | Refill p95 ms | Refill p99 ms | Payment read p95 ms | Payment read p99 ms |
|---|---|---:|---:|---:|---:|---:|
| .NET | PostgreSQL | 9,462 | 145.48 | 305.70 | 0.47 | 1.71 |
| .NET | PulseDB direct | 24,896 | 19.34 | 23.31 | 1.72 | 3.00 |
| .NET | PulseDB pipeline | 27,072 | 16.89 | 21.23 | 0.33 | 0.48 |
| Node.js | PostgreSQL | 9,328 | 148.23 | 313.27 | 0.69 | 1.81 |
| Node.js | PulseDB direct | 23,566 | 21.81 | 30.95 | 6.92 | 7.51 |
| Node.js | PulseDB pipeline | 25,368 | 16.90 | 20.07 | 1.27 | 1.81 |

## Throughput as the tables grew

These are orders per second. Counts are based on completed replies. The first interval includes startup and the last includes draining partial cycles.

| Runtime | Mode | 0–30 s | 30–60 s | 60–90 s | 90 s to end |
|---|---|---:|---:|---:|---:|
| .NET | PostgreSQL | 1,276 | 1,234 | 1,250 | 1,254 |
| .NET | PulseDB direct | 3,599 | 3,267 | 3,231 | 3,159 |
| .NET | PulseDB pipeline | 3,842 | 3,541 | 3,518 | 3,508 |
| Node.js | PostgreSQL | 1,267 | 1,295 | 1,206 | 1,165 |
| Node.js | PulseDB direct | 3,343 | 3,167 | 3,011 | 3,024 |
| Node.js | PulseDB pipeline | 3,552 | 3,383 | 3,345 | 3,224 |

## Node.js with eight worker threads

### Checkout throughput and latency

| Runtime | Mode | Orders | Orders/s | p50 ms | p95 ms | p99 ms | Worst ms |
|---|---|---:|---:|---:|---:|---:|---:|
| Node.js | PostgreSQL | 150,160 | 1,244 | 30.96 | 142.31 | 278.24 | 1525.82 |
| Node.js | PulseDB direct | 386,176 | 3,214 | 18.26 | 23.54 | 28.72 | 55.61 |
| Node.js | PulseDB pipeline | 399,360 | 3,324 | 17.95 | 24.72 | 28.44 | 47.17 |

### Checkpoints under load

| Runtime | Mode | First s | Second s | Third s | Orders completed during checkpoints | Checkout p99 during ms | Checkout p99 outside ms |
|---|---|---:|---:|---:|---:|---:|---:|
| Node.js | PostgreSQL | 0.81 | 1.12 | 1.14 | 2,726 | 462.69 | 273.07 |
| Node.js | PulseDB direct | 1.39 | 1.81 | 2.49 | 14,330 | 39.18 | 26.30 |
| Node.js | PulseDB pipeline | 1.15 | 1.49 | 1.87 | 12,160 | 33.97 | 27.14 |

### Inventory and payment traffic

Each completed cycle includes one replenishment and one indexed payment read per buyer. Each count below applies separately to both operations.

| Runtime | Mode | Cycles | Refill p95 ms | Refill p99 ms | Payment read p95 ms | Payment read p99 ms |
|---|---|---:|---:|---:|---:|---:|
| Node.js | PostgreSQL | 9,385 | 147.63 | 295.45 | 0.60 | 2.02 |
| Node.js | PulseDB direct | 24,136 | 22.57 | 27.59 | 1.72 | 2.25 |
| Node.js | PulseDB pipeline | 24,960 | 7.24 | 10.64 | 0.48 | 0.67 |

### Throughput as the tables grew

These are orders per second. Counts are based on completed replies. The first interval includes startup and the last includes draining partial cycles.

| Runtime | Mode | 0–30 s | 30–60 s | 60–90 s | 90 s to end |
|---|---|---:|---:|---:|---:|
| Node.js | PostgreSQL | 1,252 | 1,254 | 1,255 | 1,216 |
| Node.js | PulseDB direct | 3,442 | 3,194 | 3,193 | 3,027 |
| Node.js | PulseDB pipeline | 3,529 | 3,253 | 3,202 | 3,314 |

## What changed

- Large checkpoints stream page output and the existing catalog in parallel. The writer emits the same JSON tuple and hashes the segment in order. Windows can start flushing the file earlier. The final segment, manifest and WAL durability barriers still apply. The test for legacy composite keys compares the parallel output against the serial bytes.
- The continuation copy uses larger chunks while catching up with writers. The final locked tail remains capped at 128 KiB. One old in-memory generation may be released after publication. The next checkpoint, reclamation or shutdown waits for that work. Reported checkpoint durations include the durable reply and exclude any subsequent background release.
- An indexed equality probe can find a recent non-null unique key in the in-memory changes without fetching a base index page. Deletes, nonunique indexes and missing matches use the normal merge. Uniqueness checks during writes still use the full index.
- Node can optionally divide the same 64 logical buyers and sessions across eight worker threads. This is a load generator option. It does not automatically change scheduling in a single-loop application. Each worker uses the same queries and waits for each payment read. All workers share a start time. Only one observer drives the checkpoints.

See [memory and timing details](../docs/operations.md#checkpoint-timing-and-memory) and [Studio checkpoint diagnostics](../docs/studio.md#inspect-the-latest-checkpoint). Parallel encoding can queue up to 100 MiB per checkpoint in addition to buffers and snapshots. Explicitly memory-managed stores keep the serial encoder. The PC17 ceiling, event retention and catalog limit are unchanged.

## How to interpret the runs

The [original store workload](store-tls.md#what-the-clients-did) uses synthetic data on Windows loopback. Each isolated run starts with 264 SKUs, empty order tables and 64 buyers. A checkout reserves three SKUs and writes one sale, three lines and one payment atomically. Buyers refill after 16 orders and check the last payment by its unique sale ID. Each run lasts 120 seconds plus cycle drain. Client timings include TLS, client scheduling and response handling. Checkpoints start at 30, 60 and 90 seconds over a separate connection. Each run ends with verification of every persisted row and all closing balances.

Direct trials use 64 sessions. PulseDB pipeline trials use eight sessions with eight separate checkouts per request. Each checkout retains its own transaction boundary. Lookup timings measure individual requests. PostgreSQL uses one server-side function call per checkout. A comparison of pipeline and direct trials includes differences in request concurrency.

Both drivers pin or verify the server certificate. The fixture checks PostgreSQL 16.16 TLS 1.3, `fsync=on`, `synchronous_commit=on`, `full_page_writes=on` and `wal_sync_method=fsync_writethrough`. PulseDB uses durable adaptive group commit. These runs measure application latency on the same host. They do not simulate a physical power cut. Faster runs commit more rows before each checkpoint. Each configuration ran once. Small differences may reflect run-to-run variation.

## Reproduce

Use the [original setup](store-tls.md#reproduction) from the repository root with DATABASE_URL unset, a freshly built release server and the .NET Analytics launcher. The launcher creates and removes its own loopback stores. Redirect both output streams to retain the Node worker count and checkpoint diagnostics.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
$env:BENCH_GROUP_MAX = $null
$env:BENCH_ADAPTIVE = '1'
$env:BENCH_SHARED_ROW = '0'
$env:BENCH_NODE_WORKERS = '1'
dotnet $driver $server $pg pulse 120 store *> spnet.log
dotnet $driver $server $pg pg 120 store *> sgnet.log
dotnet $driver $server $pg pulse 120 store-batch *> sbnet.log
dotnet $driver $server $pg pulse 120 node-store-batch *> sbnode.log
dotnet $driver $server $pg pg 120 node-store *> sgnode.log
dotnet $driver $server $pg pulse 120 node-store *> spnode.log
node drivers/dotnet/Analytics/store.mjs spnet.log sgnet.log sbnet.log sbnode.log sgnode.log spnode.log > checkpoint-reads.csv
$env:BENCH_NODE_WORKERS = '8'
dotnet $driver $server $pg pulse 120 node-store-batch *> wbatch.log
dotnet $driver $server $pg pg 120 node-store *> wpg.log
dotnet $driver $server $pg pulse 120 node-store *> wdirect.log
node drivers/dotnet/Analytics/store.mjs wbatch.log wpg.log wdirect.log > checkpoint-workers.csv
$env:BENCH_NODE_WORKERS = $null
```

[Original topology CSV](checkpoint-reads.csv) · [Eight-worker CSV](checkpoint-workers.csv) · [Validator](../drivers/dotnet/Analytics/store.mjs) · [Node workload](../tools/postgresql/node-store.mjs) · [.NET workload and verifier](../drivers/dotnet/Analytics/StoreBench.cs)

CSV times use milliseconds. The checkpoint rows use `max_ms` for duration, `operations` for replies during the interval and `start_ms` and `end_ms` for boundaries. The overlap percentiles include orders that straddled a boundary.

# Grouping durable audit decisions

At 32 concurrent sessions the median protected read rate rose from **355 to 1,700 requests/s on Windows** and from **151 to 1,502 on Ubuntu under WSL**. For 192 decisions the median sync count fell from 192 to 28 and 17 respectively. Each decision still has a separate sequence, correlation ID and recoverable WAL frame. Protected results wait for publication.

## Measurements

These are medians of three trials per build and platform. Each percentile is the median of three per-trial percentiles. See the [raw trials](audit.jsonl), [driver](audit.mjs) and [previous release](https://github.com/helmutsreinis/S2G-Service-DB/commit/b89abdfe7dd286964a1904c43d13681891058d1c). Sync counts for the prior release follow from its single synchronous commit per read. The grouped release reports actual successful writer flushes.

| System | Sessions | Previous reads/s | Grouped reads/s | Speedup | Previous p95 ms | Grouped p95 ms | Grouped syncs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows x64 | 1 | 276.7 | 292.6 | 1.06× | 4.21 | 4.01 | 192 |
| Windows x64 | 4 | 337.1 | 728.9 | 2.16× | 12.58 | 6.29 | 97 |
| Windows x64 | 16 | 354.5 | 1,585.6 | 4.47× | 56.64 | 14.53 | 38 |
| Windows x64 | 32 | 355.5 | 1,699.9 | 4.78× | 97.61 | 32.19 | 28 |
| Ubuntu 24.04 on WSL | 1 | 131.2 | 146.4 | 1.12× | 8.74 | 8.71 | 192 |
| Ubuntu 24.04 on WSL | 4 | 157.7 | 344.1 | 2.18× | 29.55 | 12.96 | 96 |
| Ubuntu 24.04 on WSL | 16 | 159.3 | 1,065.1 | 6.69× | 107.72 | 19.76 | 25 |
| Ubuntu 24.04 on WSL | 32 | 150.8 | 1,501.9 | 9.96× | 233.86 | 35.34 | 17 |

At one session both paths still needed 192 syncs. Single-reader WSL results ranged from 51 to 145 reads/s on the earlier release and from 61 to 155 on the grouped release. This variability is too large to infer a reliable improvement for one reader. At 32 sessions the Windows median p50 fell from 86.41 to 13.43 ms and the WSL median from 210.91 to 16.39 ms.

## What was measured

The Node 22 driver runs a native Rust release server with a fresh temporary database and 32 separate loopback HTTP bearers for the same tenant reader. Each session has at most one outstanding request. Setup, sign-ins, a foreign-tenant visibility check and one warmup per active session are outside the timed interval. Each load then checks 192 two-field primary-key reads of one hot row. Times include client, transport, query, queue, sync and response processing. Group settings use the defaults of 32 frames, 4 MiB and no deliberate wait.

All 12 trials recovered **822 distinct read decisions** each. The driver checkpoints after the four-session result, stops the server after the final load, reopens and pages through every matching decision in descending sequence order. It verifies tenant, count and distinct correlation IDs. The 192-request spans added 48,711 bytes at one session and 48,768 bytes at each higher concurrency on both builds. The difference comes from the length of sequence numbers. Grouping saves syncs, while WAL volume stays the same.

In each new-build trial the administrator then set a 100-entry, 8,192-byte [audit budget](../docs/security.md#audit-storage). The retained suffix used 8,001 bytes for 37 entries and 827 had expired. Another checkpoint and restart verified the budget and accounted for the new login. Prior WAL files and generations still require regular rotation and cleanup.

These short, closed-loop trials use synthetic data on one development host with separate native and WSL filesystems. They do not measure a sustained arrival rate, cold pages, production storage, external network traffic or receiver throughput. See [policy costs](security.md) for a separate historical comparison of plain and protected queries.

## Reproduce

Build the current and previous server separately. Run one command at a time from the current source tree. Pass the previous executable built from `b89abdf` for the serial case.

```sh
cargo build --locked --release --features ui --bins
node benchmarks/audit.mjs /path/to/previous/pulsedb serial
node benchmarks/audit.mjs target/release/pulsedb grouped
```

```bat
node benchmarks\audit.mjs C:\previous\pulsedb.exe serial
node benchmarks\audit.mjs target\release\pulsedb.exe grouped
```

The driver emits one JSON line per trial. Published lines also identify the platform and build. The [fault tests](../src/faults.rs) cover queue saturation, byte splits and the unknown outcome after sync independently of these timing runs.

## Tenant webhook delivery

The [signed delivery driver](tenant-hooks.mjs) inserted 8,192 rows in 16 groups of 512, alternating between two tenants. Every row matched the numeric filter. The service identity could read the north tenant's key, title and filter column. It could not read notes. The receiver checked each signature, key and projected object, including the absence of the tenant label, filter-only column and notes. All six trials delivered exactly **4,096 distinct north rows and zero south rows**, in 32 requests of 128 events. Reopening after a checkpoint verified delivery history, the original binding and zero pending work.

| System | Ingestion ms | Ingestion through last acknowledgment ms | Delivered events/s |
| --- | ---: | ---: | ---: |
| Windows x64 | 446.983 | 1301.433 | 3147.3 |
| Ubuntu 24.04 on WSL | 467.897 | 1547.507 | 2646.839 |

These are medians of [three trials per system](tenant-hooks.jsonl). Delivery runs concurrently with ingestion. Four workers share one signed loopback receiver with a per-host and per-hook limit of four. The total includes waiting for the pending count to reach zero, polled every 10 ms after the last insert. Rates use the delivered count divided by this total. WAL bytes include writes, batch membership and acknowledgment frames. No external service was called.

Run from the repository root with Node 22 and a built release server.

```sh
node benchmarks/tenant-hooks.mjs target/release/pulsedb
```

```bat
node benchmarks\tenant-hooks.mjs target\release\pulsedb.exe
```

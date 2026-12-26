# Scaling inventory analytics to one million rows

With one million inventory rows and 16 concurrent readers, PulseDB completed **202.4 queries/s at 93.40 ms p95**. PostgreSQL completed **29.9 queries/s at 952.80 ms p95**. This 6.8× throughput ratio applies to the warmed synthetic read mix with an explicit PulseDB scan budget. The default 8 MiB allowance ran out and the first scans took several seconds.

## Warm inventory scans

Two trials per row count, reversing engine order. The read-only suite uses all 16 connections for queries. Rates cover all three statements together.

| Inventory rows | PulseDB q/s | PostgreSQL q/s | PulseDB p95 (ms) | PostgreSQL p95 (ms) |
|---:|---:|---:|---:|---:|
| 32,768 | 4,009 | 940 | 5.25 | 29.39 |
| 262,144 | 703 | 92.7 | 30.48 | 340.88 |
| 1,000,000 | 202.4 | 29.9 | 93.40 | 952.80 |

PulseDB's 16-reader p95 increased about 18× for a 30.5× increase in inventory size. The earlier sub-10 ms target held only at the smallest size. All three queries still visit the entire table.

| Million-row readers | PulseDB q/s | PostgreSQL q/s | PulseDB p50 / p95 (ms) | PostgreSQL p50 / p95 (ms) |
|---:|---:|---:|---:|---:|
| 1 | 27.3 | 7.85 | 34.62 / 45.88 | 113.51 / 172.28 |
| 4 | 71.9 | 19.1 | 54.12 / 67.76 | 178.58 / 263.01 |
| 8 | 130.1 | 23.5 | 57.08 / 74.57 | 265.34 / 568.10 |
| 16 | 202.4 | 29.9 | 67.99 / 93.40 | 444.21 / 952.80 |

The separate 8,192-row grouping control had a slower tail on PulseDB at the largest inventory size. With 16 clients PulseDB recorded 2,679 q/s and 9.92 ms p95 versus 2,536 q/s and 9.10 ms on PostgreSQL. At the smallest inventory size the corresponding PulseDB numbers were 5,830 q/s and 4.43 ms. The measurements do not isolate the cause.

## Mixed reads and writes

Both engines sustained the scheduled 100 writes/s within 0.4% at each size. Each cell below shows PulseDB / PostgreSQL. There were 1,600 commits per engine at each size.

| Rows | Reads/s | Read p95 (ms) | Write p95 (ms) | Write p99 (ms) |
|---:|---:|---:|---:|---:|
| 32,768 | 3,337 / 969 | 4.91 / 20.66 | 18.95 / 15.07 | 21.25 / 32.17 |
| 262,144 | 674 / 85.6 | 22.86 / 254.52 | 9.57 / 28.21 | 19.47 / 36.62 |
| 1,000,000 | 159.9 / 28.6 | 111.30 / 673.36 | 23.12 / 27.60 | 40.24 / 37.10 |

At one million rows PulseDB completed 5.6× as many reads per second while meeting the same write schedule. PostgreSQL had a lower write p99 there and a lower write p95 at 32,768 rows. Reader count drops from 16 to 12 when adding writers, so the rate change between suites cannot be attributed solely to writes.

## First use and memory

A separate one-million-row probe with the default PulseDB settings confirmed all three inventory plans fell back to the row executor. The scale runs set **PULSE_SCAN_CACHE_BYTES=268435456** on the temporary server only. They verified all six plans used column scans. The default page cache stayed at 8 MiB. No durability or PC17 settings changed in PulseDB. See [scan cache configuration](../docs/operations.md).

| First call in statement order (ms) | PulseDB default, one probe | PulseDB configured, two-trial median | PostgreSQL, two-trial median |
|---|---:|---:|---:|
| Inventory aggregates | 3,048 | 173.34 | 108.06 |
| Filtered totals | 3,281 | 33.47 | 109.75 |
| Category groups | 4,039 | 46.07 | 169.32 |

PulseDB spent more time on the first statement than PostgreSQL when building the column cache. Subsequent statements can reuse columns. These are first calls on a running server with OS caches intact.

The million-row scan cache held 115.6 MiB after the six plan checks and peaked at 135.2 MiB after the additional verification queries, with no rejected allocations. This measures charged scan data only. It excludes process overhead, other caches, the database files and the OS cache. The allowance is shared across tables and snapshots. Servers with multiple wide tables may require more headroom.

## Original benchmark rerun

A separate three-trial run followed the [original protocol](analytics-tls.md#reproduction) with the default PulseDB cache, PostgreSQL open_datasync, no concurrent writes and 31,320 timed calls on the two engines combined. All rows matched after each trial. The [previous inventory run](inventory-tls.md) measured 4,081 q/s at 5.23 ms p95 on PulseDB at 16 readers.

| Suite | Readers | PulseDB q/s | PostgreSQL q/s | PulseDB p95 (ms) | PostgreSQL p95 (ms) |
|---|---:|---:|---:|---:|---:|
| Inventory | 1 | 470 | 151 | 3.11 | 11.33 |
| Inventory | 4 | 1,308 | 452 | 3.91 | 14.99 |
| Inventory | 8 | 2,482 | 843 | 4.61 | 15.48 |
| Inventory | 16 | 4,103 | 1,084 | 4.91 | 25.03 |
| Grouping | 16 | 5,847 | 2,693 | 4.36 | 9.06 |

## What ran

Two fresh trials at each size, one per engine order. The [harness](../drivers/dotnet/Analytics/Program.cs) generated synthetic data locally. Each engine ran alone on the same Windows machine over loopback. PulseDB.Data used pinned TLS and Npgsql 10.0.4 used VerifyFull with a temporary CA on .NET 10.0.16. PostgreSQL 16.16 reported TLS 1.3, fsync, synchronous_commit and full_page_writes enabled. For the scale trials PostgreSQL used fsync_writethrough. PulseDB used adaptive group commit. PulseDB checkpointed the stores before timing and PostgreSQL ran VACUUM ANALYZE. Both had only a primary key on each table. Connections and TLS handshakes were outside timing.

- Inventory IDs start at zero. Each row has category `id % 16`, quantity `floor(id / 16) % 32`, price `100 + id % 256` and active flag `id % 4 != 0`. The [three queries](analytics.sql) compute global aggregates, filtered line totals and per-category aggregates. The [text and UUID suite](analytics-groups.sql) stays at 8,192 rows as a fixed-size control.
- Each client rotated through all three inventory queries for 150, 18 or 6 calls at 32,768, 262,144 or 1,000,000 rows respectively. First uses were recorded separately. Larger trials warmed the connection on a tiny table after initial measurement and plan checks. Each grouping client issued 30 calls. Rates are medians of trial rates. Percentiles use nearest rank over pooled call times. The 16-client million-row read-only p95 has 192 samples. The single-client rate at that size has only 12 calls.
- Mixed traffic used 12 closed-loop readers and four writers. Each writer scheduled 200 individually committed quantity increments at 40 ms intervals on its own row (IDs 0, 512, 1024 and 1536). The writers started together and could catch up after delays. This is roughly 100 updates/s over eight seconds. Write latency starts at command execution, excluding pacing and any scheduling backlog. Read throughput counts completions by the last write. Latency includes reads already in flight at that point. All four keys are inactive, in category zero, and priced at 100. Two queries see the changes and the filtered query should stay constant.
- Timed read-only calls had to match normalized reference results. During writes the harness checked monotonic unit and weighted totals per reader, bounds on category maxima and unchanged fields. It checked one affected row per write and final quantity 200 on each writer key. After timing, it compared all region rows and the entire 32,768-row inventory across engines. Larger tables used the three query results and per-category counts, ID sums and price/quantity-weighted ID sums. Those checks do not prove row-by-row equality.
- The timings cover a narrow table with repeated values, a warmed OS cache, no external traffic and no hot-key conflicts between writers. They do not measure write saturation, a million distinct groups, wide production records, Linux or remote networks. The synthetic fixture never uses a marketplace connection string or any application integration.

## Reproduce

Follow the [original setup](analytics-tls.md#reproduction) to build the release server and .NET project, set `$server`, `$pg` and `$driver`, and use a shell without DATABASE_URL. Run sequentially. The default-cache probe only measures first use and verifies results and plan selection.

```powershell
$env:BENCH_WAL_SYNC = 'fsync_writethrough'
dotnet $driver $server $pg pulse 1000000 probe > probe.log
foreach ($size in 32768, 262144, 1000000) {
    dotnet $driver $server $pg pulse $size > "scale-$size-a.log"
    dotnet $driver $server $pg pg $size > "scale-$size-b.log"
    node drivers/dotnet/Analytics/scale.mjs "scale-$size-a.log" "scale-$size-b.log"
}
```

The [summary script](../drivers/dotnet/Analytics/scale.mjs) reports suite 0 for inventory and suite 1 for the fixed-size control. Mixed samples contain the zero-based query number (3 for writes), command duration and completion timestamp relative to start in microseconds.

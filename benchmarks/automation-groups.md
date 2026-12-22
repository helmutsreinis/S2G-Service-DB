# S2G Automation write scheduling and .NET 10 driver results

**The largest repeatable win was Linux counter throughput.** Four writers completed 17.1% more updates per second, with fewer flushes and less queue time in every pair. The final Windows comparison showed 6.4% more updates per second. Against PostgreSQL's platform defaults, PulseDB reached 69% of Linux and 66% of Windows counter throughput.

**Tracked saves remain a regression.** Throughput including the lookup and EF change tracking fell 4.6% on Linux and 7.4% on Windows. The server preparation time for saves barely moved. The next measurement should separate lookup, EF materialization, command dispatch and save time. The results here cannot attribute the loss to any one component.

**Keep the timing tradeoffs in view.** Linux counter p99 rose from 16.08 to 17.41 ms despite a lower p95. The final Windows counter p99 fell from 13.79 to 9.87 ms. These are medians over four small samples. The initial Windows wait experiment is included below.

## What changed

- [Adaptive group commit](../src/engine.rs) on Linux gives callers time for a reply and a new request. For an empty queue, the bounded wait now starts when the first client returns, up to two wait intervals after publication. An existing backlog keeps the earlier deadline. Windows retains the previous deadline measured from publication. The maximum adaptive wait is still 1 ms. The wait ends as soon as the target is met. Isolated writers have no deliberate wait. Explicit wait settings take precedence.
- [The planner](../src/query.rs) can probe a primary key under a mandatory equality such as `id = @id AND (expires < @now OR owner = @owner)`. It discards a candidate inside an OR branch and rechecks the full condition on the selected row. Set writes also avoid redundant copies of assignments, projections and the last row patch. The commit loop uses a small per-request timing record.
- [EF Core](../drivers/dotnet/PulseDB.EntityFrameworkCore/Queries.cs) can reuse prepared set updates and deletes. The .NET client requests support at login. Confirmation enables preparation on the physical TLS session, with fresh parameter values on every execution. Older servers continue receiving SQL. The [driver](../drivers/dotnet/PulseDB.Client/PulseClient.cs) also skips redundant async work on a cache hit and avoids temporary allocations for parameter binding, SQL validation and affected-row decoding.

The server still persists every successful group before publishing it. Both versions use the default primary WAL sync, including on Linux. The optional reserved WAL path was disabled. This round changed no WAL, checkpoint or recovery code.

## How to read the measurements

The [S2G write-only harness](../drivers/dotnet/Automation/README.md#wal-durability-comparison) links the lease service and entities at `47b7306`. Each trial starts two fresh local TLS servers, seeds 1,000 workflows and 1,000 executions per provider, uses four pooled connections and enables adaptive grouping. PostgreSQL 16.16 ran with fsync, synchronous_commit and full_page_writes enabled. The harness checks the active WAL method and verifies TLS before and after the main cases. Both clients ran on .NET 10.0.16. Timings include client and EF work.

The 24 final comparison trials were split evenly across Windows/NTFS and Ubuntu 24.04 on WSL2/ext4. WSL2 includes the host storage stack. Use native Linux measurements before projecting production behavior. For each platform there were four repetitions of three configurations. The baseline uses the previous driver and default engine. The other configurations use the updated driver and engine with either the PostgreSQL platform default or a sync-method control. Each repetition used this order.

| Repetition | First provider | First run | Second run | Third run |
|---|---|---|---|---|
| 1 | PulseDB | Updated default | Baseline | Updated override |
| 2 | PostgreSQL | Updated override | Baseline | Updated default |
| 3 | PulseDB | Updated override | Updated default | Baseline |
| 4 | PostgreSQL | Baseline | Updated default | Updated override |

Each case had 12 warm-ups per provider, then 100 lease renewals, 100 tracked saves with lookup, 240 increments across four counters, 240 serial renewals across four leases or 240 concurrent renewals across four leases. Tables show the median of four trial summaries. Rates are total operations per second. Percentiles use milliseconds. The p99 of a 240-operation trial is its third-slowest observation. The [per-case summaries](automation-groups.jsonl) include PulseDB writer counters. The 240 main rows have series `final`. The 120 rows from the initial Windows scheduling experiment have series `windows_grace`. All comparison tables use PostgreSQL from the corresponding updated run unless specified. Preparation and queue times are trial averages per frame. Sync times are trial averages per flush. Only successful grouped writes contribute. The baseline and updated numbers come from separate trials with the same PostgreSQL setting, and reflect the combined changes.

## Linux on WSL2/ext4

### PostgreSQL default `fdatasync`

PulseDB completed 434 counter updates/sec, up from 371, reaching 69% of PostgreSQL throughput. The updated binary won against the previous one in all four trials. It grouped the same 240 commits into 68 flushes at the median, down from 85. Median time in the queue per counter update fell from 2.08 ms to 0.41 ms even though average sync time per flush was slightly higher.

Counter p95 improved by 25%, while p99 rose by 8%. The p99 comparison split two trials each way. Concurrent lease throughput improved in all four trials but only by 2.1% at the median. One updated trial had a 55.08 ms concurrent renewal p99. All observations are included.

Renewal preparation dropped by 28%, or 43 µs per request. Most of the observed single-writer latency difference came from faster flushes in the updated runs. Single renewal latency improved in two of four trials. Tracked saves slowed in three of four and their preparation time was nearly unchanged. Each tracked save includes a separate lookup and EF change tracking.

| Case | Previous p50 | Updated p50 | PG p50 | Previous ops/s | Updated ops/s | Change | PG ops/s | Updated / PG rate |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.911 | 7.427 | 4.499 | 124.2 | 133.4 | +7.4% | 214.2 | 62.3% |
| Tracked save with lookup | 7.949 | 8.335 | 5.239 | 124.7 | 119.0 | -4.6% | 187.3 | 63.5% |
| Four counter writers | 7.947 | 7.897 | 6.081 | 371.1 | 434.4 | +17.1% | 632.7 | 68.7% |
| Four leases, serial | 7.325 | 7.308 | 3.933 | 134.1 | 132.1 | -1.5% | 243.4 | 54.3% |
| Four leases, concurrent | 7.564 | 7.579 | 6.009 | 488.9 | 499.2 | +2.1% | 641.3 | 77.8% |

| Case | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 9.032 | 8.198 | 5.446 | 11.561 | 8.719 | 6.668 |
| Tracked save with lookup | 8.745 | 9.372 | 6.348 | 9.572 | 10.283 | 8.642 |
| Four counter writers | 15.226 | 11.352 | 6.587 | 16.083 | 17.410 | 8.692 |
| Four leases, serial | 8.167 | 8.543 | 4.895 | 10.345 | 10.264 | 6.200 |
| Four leases, concurrent | 11.848 | 9.597 | 6.777 | 16.255 | 14.823 | 13.245 |

| Case | Prep µs before | Prep µs after | Flushes before | Flushes after | Queue µs before | Queue µs after | Sync ms before | Sync ms after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 152.2 | 109.2 | 100.0 | 100.0 | 2.3 | 2.1 | 6.292 | 5.916 |
| Tracked save with lookup | 65.9 | 66.1 | 100.0 | 100.0 | 1.9 | 2.0 | 6.011 | 5.997 |
| Four counter writers | 66.8 | 52.7 | 85.0 | 68.0 | 2082.8 | 406.4 | 6.137 | 6.212 |
| Four leases, serial | 140.9 | 115.1 | 240.0 | 240.0 | 1.9 | 2.1 | 6.243 | 6.222 |
| Four leases, concurrent | 73.5 | 46.9 | 63.0 | 61.0 | 501.1 | 321.0 | 6.275 | 6.286 |

### Matched counter trials

| Pair | Previous updates/s | Updated updates/s | PG updates/s | Previous flushes | Updated flushes | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 355.7 | 427.4 | 627.2 | 88 | 69 | 26.666 | 17.964 | 11.071 |
| 2 | 381.3 | 441.4 | 621.7 | 81 | 68 | 16.369 | 16.857 | 9.163 |
| 3 | 404.8 | 470.6 | 638.2 | 83 | 68 | 14.867 | 13.987 | 8.155 |
| 4 | 360.8 | 423.4 | 669.6 | 87 | 68 | 15.797 | 18.902 | 8.221 |

### PostgreSQL `fsync` control

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.052 | 7.190 | 7.802 | 8.300 | 8.516 | 10.000 | 140.1 | 134.2 |
| Tracked save with lookup | 8.264 | 8.073 | 8.980 | 9.380 | 9.698 | 10.654 | 120.8 | 121.8 |
| Four counter writers | 7.584 | 12.057 | 9.139 | 13.136 | 16.091 | 19.252 | 460.0 | 320.1 |
| Four leases, serial | 6.890 | 6.984 | 7.724 | 7.688 | 9.626 | 9.373 | 142.5 | 140.7 |
| Four leases, concurrent | 7.296 | 11.885 | 8.931 | 13.060 | 14.626 | 19.239 | 524.7 | 334.7 |

With PostgreSQL using `fsync`, PulseDB achieved 44% more counter updates per second and 57% more concurrent renewals per second. PostgreSQL's native default remains the performance target. The setting affects only PostgreSQL. PulseDB timings vary between runs on the same host.

## Windows on NTFS

### PostgreSQL default `open_datasync`

The final Windows build uses the earlier publication deadline. It completed more counter updates in three of four pairs and had lower counter p99 in three of four. The median number of flushes stayed at 71.5 for 240 updates. Concurrent lease throughput fell 2.2% and tracked save throughput fell 7.4%. The observations do not support claiming an across-the-board improvement.

| Case | Previous p50 | Updated p50 | PG p50 | Previous ops/s | Updated ops/s | Change | PG ops/s | Updated / PG rate |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.650 | 3.562 | 0.882 | 270.8 | 274.8 | +1.5% | 904.4 | 30.4% |
| Tracked save with lookup | 3.815 | 4.201 | 1.393 | 252.3 | 233.6 | -7.4% | 637.2 | 36.7% |
| Four counter writers | 3.761 | 3.791 | 1.026 | 799.9 | 850.9 | +6.4% | 1291.2 | 65.9% |
| Four leases, serial | 3.695 | 3.579 | 0.947 | 268.9 | 274.4 | +2.0% | 1000.5 | 27.4% |
| Four leases, concurrent | 3.861 | 3.826 | 1.037 | 952.5 | 931.2 | -2.2% | 3553.7 | 26.2% |

| Case | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 4.204 | 4.266 | 1.651 | 4.469 | 4.973 | 1.966 |
| Tracked save with lookup | 4.750 | 4.834 | 2.366 | 5.889 | 5.841 | 3.260 |
| Four counter writers | 6.692 | 5.360 | 2.179 | 13.791 | 9.872 | 3.251 |
| Four leases, serial | 4.137 | 4.203 | 1.385 | 5.392 | 5.755 | 1.611 |
| Four leases, concurrent | 5.655 | 7.031 | 1.335 | 8.810 | 9.191 | 2.470 |

| Case | Prep µs before | Prep µs after | Flushes before | Flushes after | Queue µs before | Queue µs after | Sync ms before | Sync ms after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 108.9 | 91.2 | 100.0 | 100.0 | 0.8 | 1.2 | 2.599 | 2.646 |
| Tracked save with lookup | 52.0 | 51.4 | 100.0 | 100.0 | 0.8 | 1.1 | 2.642 | 2.694 |
| Four counter writers | 61.9 | 58.3 | 71.5 | 71.5 | 278.5 | 250.2 | 2.656 | 2.699 |
| Four leases, serial | 124.8 | 94.0 | 240.0 | 240.0 | 0.9 | 1.2 | 2.646 | 2.637 |
| Four leases, concurrent | 64.4 | 54.6 | 62.5 | 65.0 | 282.6 | 382.1 | 2.648 | 2.623 |

### Matched counter trials

| Pair | Previous updates/s | Updated updates/s | PG updates/s | Previous flushes | Updated flushes | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 774.3 | 793.1 | 1256.3 | 71 | 71 | 13.165 | 11.166 | 3.507 |
| 2 | 900.1 | 832.7 | 1252.8 | 70 | 72 | 14.417 | 8.577 | 2.638 |
| 3 | 803.7 | 869.1 | 1398.3 | 72 | 71 | 9.734 | 13.304 | 2.994 |
| 4 | 796.0 | 955.9 | 1326.0 | 72 | 72 | 18.275 | 8.176 | 3.856 |

### PostgreSQL `fsync_writethrough` control

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.537 | 3.736 | 4.091 | 4.203 | 5.049 | 7.284 | 278.9 | 261.6 |
| Tracked save with lookup | 4.088 | 4.115 | 4.534 | 4.774 | 5.020 | 5.460 | 242.0 | 237.5 |
| Four counter writers | 3.814 | 5.404 | 6.586 | 6.381 | 15.576 | 10.189 | 825.7 | 545.0 |
| Four leases, serial | 3.580 | 3.686 | 4.218 | 4.672 | 7.047 | 6.010 | 266.1 | 263.8 |
| Four leases, concurrent | 3.713 | 5.386 | 5.077 | 5.756 | 9.266 | 11.362 | 954.6 | 715.5 |

PulseDB had 51.5% more counter throughput and 33.4% more concurrent renewals per second in this comparison. Its counter p99 was 15.58 ms versus PostgreSQL's 10.19 ms. The [previous WAL report](automation-wal.md) explains the sync-method differences and hardware limitations. The control demonstrates the impact of requested flush behavior and cannot establish equivalent protection from a physical power cut.

### Windows scheduling experiment

The first Windows series used the same delayed start as Linux. With PostgreSQL on its default setting, the change increased the flush count from 70.5 to 71 at the median for 240 updates, and raised queue time from 292 to 455 µs per counter write. Counter p99 worsened in all four pairs, going from a median of 11.24 to 16.46 ms. Throughput fell from 849 to 804 updates/s. Those measurements motivated retaining the earlier publication deadline on Windows and repeating the full Windows series. The table below reports the initial experiment separately. Each comparison uses its own baseline, so changes in background I/O between series can affect absolute rates.

| Pair | Previous updates/s | Updated updates/s | PG updates/s | Previous flushes | Updated flushes | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 859.4 | 788.4 | 1255.2 | 70 | 70 | 10.410 | 15.679 | 5.130 |
| 2 | 772.8 | 843.6 | 1358.9 | 73 | 71 | 12.070 | 17.236 | 2.768 |
| 3 | 838.1 | 798.3 | 1366.0 | 70 | 71 | 18.922 | 19.514 | 5.458 |
| 4 | 894.7 | 809.7 | 947.9 | 71 | 71 | 8.548 | 13.967 | 15.767 |

## Isolated driver and predicate checks

These separate Windows TLS tests use guarded updates that affect zero rows. They isolate work that a durable write would otherwise hide behind the sync cost. The [probe results](automation-groups-probes.jsonl) cover four runs per version, ordered previous, updated, updated, previous, updated, previous, previous, updated. Both probes used the Windows server before the scheduling adjustment. No matching row means there is no group flush or adaptive wait to measure.

**Driver allocations.** The same .NET 10 console program loaded each version of PulseDB.Data and PulseDB.Client against the same updated server. It opened one pooled connection and created a command with three fresh parameters per call. The table had one row, with both `id` and `n` equal to 1. Each process ran direct SQL, then `PrepareOnExecute`, with 200 warm-ups and 1,000 timed calls per mode. The `@n` parameter started at 2. Each call had to report zero affected rows. Bytes per call use the change in `GC.GetTotalAllocatedBytes(true)` across the measured loop, divided by 1,000. This includes other managed activity in the process. It excludes the separate server process.

```sql
update d.jobs as j set n=j.n+@inc where j.id=@id and j.n=@n
```

| Mode | Previous bytes/call | Updated bytes/call | Previous µs/call | Updated µs/call |
|---|---:|---:|---:|---:|
| Direct | 3,016 | 2,935 | 273.7 | 273.4 |
| Prepared cache hits | 3,225 | 2,936 | 264.5 | 257.9 |

The updated driver allocated 8.9% fewer bytes on prepared calls. Wall times overlapped across runs. Preparation was explicitly requested on the same capable server for both drivers.

**Guarded lookup.** A second program kept the previous driver in direct SQL mode. It varied only the server, using 1,000 rows with `n = 1` and integer primary keys 1 through 1,000. For 30 warm-ups and 200 measured calls it bound `@id` to `1 + (37 × i mod 1000)`, `@n` to 0 and `@inc` to 1. The guard always failed. Every call checked the affected count.

```sql
update d.jobs as j set n=j.n+@inc where j.id=@id and (j.n<@n or j.n=@n)
```

Median p50 fell from 758 µs to 246 µs, a 3.1× speedup. Median p95 fell from 1,193 µs to 357 µs. This is the impact on a larger guarded lookup without a WAL flush. It should not be applied to the smaller S2G lease table or to successful durable renewals.

## Validation

- The Windows release suite passed 327 tests with 9 ignored. Linux passed 326 with 11 ignored. Both included the frozen PC17 reader, pinned samples and the publication writeback matrix. The [adaptive deadline test](../src/faults.rs) covers existing backlog, returning clients and expiration. The [SQL regression test](../tests/atomic.rs) checks key selection, rebinding, omitted parameters, OR branches, updates and deletes.
- The Windows release suite was repeated after limiting the new wait policy to Linux. The Linux timing binary predates this platform condition and uses the same Linux algorithm. The final source passed the four Linux adaptive tests and Clippy.
- Rust formatting passed. Clippy included decoder checks and the optional allocation code. The .NET projects built in Release. The driver tests used isolated local packages built from these sources.
- The .NET framing, TLS, ADO.NET, webhook and EF integration checks passed. The four-minute EF online foreign key workload recorded zero write conflicts and the crash test recovered 100,000 rows and a pending import. A separate write-only run with the new client and previous Windows server exercised compatibility without the prepared-set capability.
- The timing runs used all five write cases on both servers. SQL checks, owner changes, fencing, two-client races, rollback, readback of all execution counters and graph checks ran outside the timers. The independent leases finished with fence 64 and 127 after the serial and concurrent phases. No physical power-loss tests were performed in this round.

### Timed release binaries

| Artifact | SHA-256 |
|---|---|
| Previous Automation.dll | `c8beeedbab611c9d44c067dd90b440d59fff7048f28728bd8272d1382c9f3258` |
| Updated Automation.dll | `3505944ba2242e526c73d1ec84fecc8ddcc449d876f2dd8f0dc1879b79d37bd5` |
| Linux baseline from af1ed24 | `b030cd023c4e17323ef9d94d88847426d34924dd732a10cdbf707b50937858f4` |
| Linux updated | `098cc42495e2fc4e31f4c4c824c6c24c71c0d2948de3cefbd3addd3a05a6d953` |
| Windows baseline from the previous WAL comparison | `1e48b4cde42d05af9331375c3e8b3913363de40cc938df2b47175b77dda4dc02` |
| Windows initial scheduling trial | `865d499a9cabcca21780c0e654b4fc3a4d8105939a04a567da139f488de84bf2` |
| Windows final | `ed786ec942676a25a32ab916c59d05335a590b1964de19fa5e755452a5b52ccf` |

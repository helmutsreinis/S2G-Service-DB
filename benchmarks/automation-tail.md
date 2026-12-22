# S2G Automation tracked saves and write tail latency

**The driver cache bug is fixed. End-to-end results vary by workload.** After subtracting measured WAL sync time from SaveChanges, the remaining time fell about 27% on both Windows and Linux in the standard comparison. This includes EF, the driver, server work and transport. Full tracked-save throughput rose 5.2% on Windows and fell 1.1% on Linux. PostgreSQL retained its lead at platform defaults.

**Concurrent lease renewals had the clearest p99 improvement.** In the standard trials, Windows p99 fell from 17.29 to 7.35 ms and Linux p99 fell from 13.89 to 13.41 ms. Short counter p99 rose on both platforms. Extended counter p99 fell in both Linux pairs and rose in both Windows pairs. Tracked-save p99 remains inconsistent.

The clearest case for the new scheduler is sustained concurrent Linux writes. For short bursts or Windows counter workloads, keep measuring p99 before enabling adaptive grouping in production. It is still opt-in. The next measurement should correlate each slow operation with its queue time, group size, actual wait and WAL sync, especially during the Linux save spikes.

## What changed

- [Prepared statements](../drivers/dotnet/PulseDB.Client/PulseClient.cs) now evict in insertion order. Removing the first enumerated entry in a full dictionary let its replacement reuse the same slot. A lookup and update could then repeatedly displace one another. The cache remains bounded at 16 templates per TLS session. Each execution binds new values.
- [The TLS regression test](../drivers/dotnet/Tests/Framing.cs) filled all 16 slots and alternated a lookup with two update shapes for 20 executions. The old client sent 20 prepares and 20 deallocations **after** filling the cache. The fix sent three of each. Both sent 20 executions. That removes 34 request/reply exchanges in this reproducer. The Automation runs measure elapsed time and server writes. They do not record cache misses, so they cannot assign a specific share of the improvement to eviction.
- [EF tracked writes](../drivers/dotnet/PulseDB.EntityFrameworkCore/Writes.cs) reuse up to two modified-column sets per eligible entity type. Each save reads the original key, current values and converters again. This path is limited to flat single-key updates with no concurrency tokens, up to 64 non-key fields, default transaction behavior and no active transaction. [Single-row readers](../drivers/dotnet/PulseDB.Data/PulseReader.cs) defer decoding column names until needed.
- [Adaptive group commit](../src/engine.rs) now prepares ready work as other requests arrive. The leader parks only when it has a frame to flush, an empty queue, time remaining and an unmet target. Preparation consumes the same deadline. On Linux, with at least three observed requests, a slow sync allows up to 2 ms instead of 1 ms, still capped at one third of the previous sync. The first request can start that budget at most 2 ms after publication. This can add latency if writers leave. Windows keeps its 1 ms cap. Fixed waits and isolated writers retain their previous policy.
- **PC17 and durability** stay unchanged. These changes do not touch WAL encoding, checkpoints or recovery. Both builds use the default WAL sync path with the optional Linux reservation feature off. A successful group still requires sync and publication before acknowledgment. A new fault test exercises a late conflicting writer when that sync fails.

## How to read the results

The [harness](../drivers/dotnet/Automation/README.md#wal-durability-comparison) links the S2G Automation lease service and entities at `47b7306`. Each trial starts isolated local TLS servers, seeds 1,000 workflows and 1,000 executions per provider, uses four pooled connections and enables PulseDB adaptive grouping. Both providers use .NET 10.0.16. PostgreSQL 16.16 has fsync, synchronous_commit and full_page_writes enabled. The harness verifies the WAL method and TLS before and after the cases. WSL2 uses ext4 on virtual storage backed by the Windows host. It cannot establish native Linux or physical power-loss behavior.

The previous build is the local [group scheduling and driver build](automation-groups.md) saved before this change. Both builds ran the same instrumented Automation.dll. Each platform had four repetitions of three trials using the [previous run order](automation-groups.md#how-to-read-the-measurements). PulseDB ran first in odd repetitions and PostgreSQL first in even ones. Each repetition included the previous and updated builds against the default PostgreSQL method, plus the updated build against the alternate method. That setting only changes PostgreSQL. All PostgreSQL figures in the tables come from the corresponding updated trials.

Standard trials use 12 warm-ups per case, then 100 renewals, 100 tracked saves with lookup, 240 four-writer increments, 240 serial renewals and 240 parallel renewals. The tables report medians of four trial summaries, in milliseconds unless marked. Percentiles use the nearest rank within each trial. Standard p99 is the second slowest of 100 or third slowest of 240. A win means the updated build beat the previous one in that repetition, out of four. The [case data](automation-tail.jsonl) include all provider summaries and PulseDB write counters for the final builds.

The save breakdown uses medians of trial means. Lookup includes EF materialization and tracking. SaveChanges includes automatic change detection, command execution and the durable commit. Context disposal is included in end-to-end time. Sync is per flush. “Less sync” subtracts each trial's mean WAL sync per save before taking the median. It still includes all other server, EF, driver, network and scheduling time. The medians need not add up. Queue and preparation times are per frame. Adaptive waiting can now happen after dequeue, so queue time alone cannot measure the latency change.

The extended check uses two separate paired repetitions per platform, reversing both provider and build order. It raises tracked saves to 1,000 and both four-writer cases to 2,400. The p99 observations are then the 11th and 25th slowest. The two serial cases keep their original counts. Extended results appear individually and stay separate from the standard medians.

## Ubuntu 24.04 on WSL2 and ext4

### PostgreSQL default `fdatasync`

Tracked-save p99 fell in three of four pairs, but median throughput fell 1.1%. Mean SaveChanges time outside sync fell from 1.064 to 0.775 ms, while average sync time per save increased by 0.185 ms. The two builds split the throughput wins evenly. The driver improvements did not reliably erase the end-to-end regression.

The standard counter case was worse. Throughput fell 8.4% and p99 rose 21.9%. Flush counts barely changed and sync time per flush increased 12.2%. The updated build had one 27.465 ms p99. Parallel renewal p99 improved in three pairs, with a 3.4% loss of median throughput. Serial renewals also slowed, despite neither build deliberately waiting in this case.

| Case | Previous p50 | Updated p50 | PG p50 | Previous ops/s | Updated ops/s | Change | PG ops/s | Updated / PG rate |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.428 | 7.510 | 4.294 | 130.0 | 130.4 | +0.3% | 225.6 | 57.8% |
| Tracked save with lookup | 7.996 | 8.102 | 4.983 | 122.7 | 121.3 | -1.1% | 196.8 | 61.6% |
| Four counter writers | 7.305 | 8.032 | 5.970 | 475.7 | 435.8 | -8.4% | 633.3 | 68.8% |
| Four leases, serial | 6.527 | 7.127 | 3.811 | 151.1 | 138.8 | -8.1% | 251.4 | 55.2% |
| Four leases, concurrent | 6.780 | 7.066 | 5.676 | 562.2 | 543.1 | -3.4% | 692.8 | 78.4% |

| Case | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 9.119 | 8.392 | 4.946 | 10.174 | 9.343 | 7.423 |
| Tracked save with lookup | 9.767 | 9.338 | 5.744 | 12.425 | 12.133 | 6.538 |
| Four counter writers | 9.248 | 11.537 | 8.641 | 14.341 | 17.476 | 12.694 |
| Four leases, serial | 7.159 | 8.078 | 4.931 | 8.863 | 11.220 | 6.909 |
| Four leases, concurrent | 7.692 | 9.748 | 6.172 | 13.892 | 13.411 | 7.190 |

| Case | Rate wins | p99 wins | Previous p99 range | Updated p99 range |
|---|---:|---:|---:|---:|
| Lease renewal | 2 | 2 | 8.446–10.512 | 8.612–10.763 |
| Tracked save with lookup | 2 | 3 | 9.700–16.685 | 8.609–15.842 |
| Four counter writers | 1 | 1 | 13.190–17.180 | 14.786–27.465 |
| Four leases, serial | 0 | 1 | 7.743–11.571 | 9.809–13.110 |
| Four leases, concurrent | 1 | 3 | 12.703–16.808 | 12.609–14.140 |

### Tracked save stages in milliseconds

| Build | Context | Lookup | Edit | SaveChanges | WAL sync | SaveChanges less sync | Total less sync |
|---|---:|---:|---:|---:|---:|---:|---:|
| Previous | 0.0291 | 1.1208 | 0.0005 | 7.0289 | 6.1303 | 1.0639 | 2.1569 |
| Updated | 0.0314 | 1.1025 | 0.0004 | 7.0906 | 6.3156 | 0.7750 | 1.9322 |
| PostgreSQL | 0.0272 | 1.1835 | 0.0005 | 3.8584 | – | – | – |

### PulseDB write counters

| Case | Prep µs before | Prep µs after | Flushes before | Flushes after | Queue µs before | Queue µs after | Sync ms before | Sync ms after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 94.0 | 95.3 | 100.0 | 100.0 | 1.8 | 1.7 | 6.133 | 6.185 |
| Tracked save with lookup | 65.9 | 64.8 | 100.0 | 100.0 | 1.8 | 2.0 | 6.130 | 6.316 |
| Four counter writers | 48.3 | 59.7 | 67.5 | 67.0 | 308.0 | 195.3 | 5.839 | 6.550 |
| Four leases, serial | 81.4 | 101.9 | 240.0 | 240.0 | 1.6 | 1.8 | 5.662 | 6.114 |
| Four leases, concurrent | 41.8 | 53.5 | 61.5 | 61.0 | 315.2 | 125.3 | 5.687 | 5.964 |

### Extended trials with the default PostgreSQL method

Both longer pairs had lower p99 for counters and concurrent renewals. The updated engine needed 608 flushes for 2,400 increments in each trial, compared with 612 and 610. Deliberate waits per counter flush fell from 229 and 211 µs to 74 and 87 µs. Counter throughput wins split one each. PulseDB sustained 81% of PostgreSQL counter throughput in both trials.

The tracked-save results diverged. Updated SaveChanges time outside sync fell from 1.263 to 0.710 ms and from 1.570 to 0.598 ms. Mean sync per save moved from 5.519 to 7.969 ms in the first pair and from 6.753 to 5.463 ms in the second. In the slow updated trial, lookup p99 was 1.611 ms and SaveChanges p99 was 40.410 ms. There is no per-operation sync trace to establish how much of the tail came from storage.

| Case | Pair | Previous ops/s | Updated ops/s | PG ops/s | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Tracked save with lookup | 1 | 132.6 | 104.8 | 252.2 | 9.812 | 42.544 | 5.217 |
| Tracked save with lookup | 2 | 108.2 | 148.0 | 242.9 | 19.703 | 9.196 | 6.518 |
| Four counter writers | 1 | 588.8 | 559.9 | 691.7 | 12.310 | 12.042 | 11.520 |
| Four counter writers | 2 | 538.2 | 588.5 | 727.0 | 16.607 | 11.580 | 6.536 |
| Four leases, concurrent | 1 | 518.7 | 565.7 | 672.8 | 13.219 | 9.567 | 12.162 |
| Four leases, concurrent | 2 | 522.6 | 546.5 | 701.6 | 15.857 | 11.766 | 6.826 |

### PostgreSQL control with `fsync`

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.410 | 7.578 | 8.659 | 8.405 | 10.229 | 11.456 | 132.1 | 130.4 |
| Tracked save with lookup | 7.838 | 8.316 | 9.031 | 9.014 | 10.769 | 13.468 | 124.8 | 118.8 |
| Four counter writers | 7.483 | 12.610 | 10.507 | 14.696 | 19.523 | 17.464 | 457.3 | 310.5 |
| Four leases, serial | 6.818 | 7.146 | 7.675 | 8.258 | 10.937 | 11.820 | 143.8 | 137.4 |
| Four leases, concurrent | 7.536 | 12.669 | 9.472 | 14.562 | 13.651 | 19.490 | 508.4 | 315.1 |

## Windows on NTFS

### PostgreSQL default `open_datasync`

Concurrent lease throughput and p99 improved in all four pairs. Median p99 fell 57.5%. The previous build had two particularly slow trials at 47.863 and 25.317 ms. Average sync time per concurrent renewal flush was also 12.9% lower in the updated runs, so the improvement cannot all be attributed to scheduling.

Tracked saves improved by 5.2% in median throughput, winning two of four pairs. Average SaveChanges time outside sync fell from 0.728 to 0.532 ms while lookup time was roughly flat. Tracked-save and counter p95 improved, but p99 increased 5.3% and 11.8% respectively. The updated build had an 18.519 ms save p99 in one pair and a 19.946 ms counter p99 in another.

PostgreSQL led at its Windows default. With PostgreSQL using `fsync_writethrough`, PulseDB achieved 239.5 versus 224.5 saves/s and 852.0 versus 522.1 increments/s. PostgreSQL had a lower p99 in four of the five control cases.

| Case | Previous p50 | Updated p50 | PG p50 | Previous ops/s | Updated ops/s | Change | PG ops/s | Updated / PG rate |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.759 | 3.542 | 0.914 | 263.3 | 277.6 | +5.4% | 918.3 | 30.2% |
| Tracked save with lookup | 4.303 | 4.100 | 1.458 | 229.3 | 241.3 | +5.2% | 649.4 | 37.2% |
| Four counter writers | 3.937 | 3.615 | 0.960 | 786.0 | 855.1 | +8.8% | 1412.9 | 60.5% |
| Four leases, serial | 3.577 | 3.397 | 0.853 | 274.0 | 289.9 | +5.8% | 1100.5 | 26.3% |
| Four leases, concurrent | 3.922 | 3.583 | 0.990 | 807.8 | 973.6 | +20.5% | 3693.1 | 26.4% |

| Case | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|
| Lease renewal | 4.203 | 4.107 | 1.494 | 4.775 | 4.758 | 1.866 |
| Tracked save with lookup | 4.978 | 4.652 | 2.035 | 5.745 | 6.050 | 2.619 |
| Four counter writers | 7.481 | 6.027 | 1.551 | 11.548 | 12.905 | 3.574 |
| Four leases, serial | 4.163 | 3.809 | 1.226 | 6.152 | 4.726 | 1.408 |
| Four leases, concurrent | 7.575 | 6.788 | 1.288 | 17.291 | 7.351 | 2.747 |

| Case | Rate wins | p99 wins | Previous p99 range | Updated p99 range |
|---|---:|---:|---:|---:|
| Lease renewal | 2 | 2 | 4.406–6.009 | 3.896–6.207 |
| Tracked save with lookup | 2 | 2 | 5.430–7.756 | 5.047–18.519 |
| Four counter writers | 3 | 2 | 9.186–14.049 | 7.000–19.946 |
| Four leases, serial | 3 | 3 | 4.302–6.874 | 3.974–6.387 |
| Four leases, concurrent | 4 | 4 | 8.961–47.863 | 7.126–9.231 |

### Tracked save stages in milliseconds

| Build | Context | Lookup | Edit | SaveChanges | WAL sync | SaveChanges less sync | Total less sync |
|---|---:|---:|---:|---:|---:|---:|---:|
| Previous | 0.0204 | 0.8179 | 0.0004 | 3.5090 | 2.7595 | 0.7277 | 1.5820 |
| Updated | 0.0190 | 0.8276 | 0.0005 | 3.3055 | 2.8234 | 0.5320 | 1.3952 |
| PostgreSQL | 0.0145 | 0.8538 | 0.0003 | 0.6748 | – | – | – |

### PulseDB write counters

| Case | Prep µs before | Prep µs after | Flushes before | Flushes after | Queue µs before | Queue µs after | Sync ms before | Sync ms after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 87.0 | 85.8 | 100.0 | 100.0 | 1.3 | 1.0 | 2.803 | 2.656 |
| Tracked save with lookup | 57.7 | 61.6 | 100.0 | 100.0 | 1.3 | 1.3 | 2.759 | 2.823 |
| Four counter writers | 58.1 | 60.9 | 70.5 | 70.5 | 297.7 | 125.8 | 2.752 | 2.724 |
| Four leases, serial | 100.9 | 78.2 | 240.0 | 240.0 | 1.3 | 1.0 | 2.570 | 2.567 |
| Four leases, concurrent | 56.9 | 52.1 | 66.0 | 67.0 | 377.5 | 248.6 | 2.937 | 2.559 |

### Extended trials with the default PostgreSQL method

Windows counter p99 rose in both extended pairs and throughput fell 3.0% and 1.4%. For 2,400 updates, the previous build issued 611 flushes in both trials and the updated build issued 612 and 611. Less deliberate waiting did not translate into better end-to-end tails. Concurrent lease p99 and throughput wins split one each.

Tracked-save p99 was also higher in both extended pairs. The updated build reduced SaveChanges time outside sync from 0.859 to 0.515 ms in the first pair and increased it slightly from 0.487 to 0.506 ms in the second.

| Case | Pair | Previous ops/s | Updated ops/s | PG ops/s | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Tracked save with lookup | 1 | 232.9 | 251.7 | 831.4 | 5.649 | 6.409 | 2.111 |
| Tracked save with lookup | 2 | 262.7 | 247.3 | 568.8 | 5.254 | 8.498 | 3.515 |
| Four counter writers | 1 | 1129.1 | 1095.5 | 3946.7 | 5.068 | 7.202 | 2.000 |
| Four counter writers | 2 | 1135.4 | 1119.4 | 2985.2 | 5.214 | 10.976 | 3.436 |
| Four leases, concurrent | 1 | 1056.7 | 1085.5 | 5635.8 | 8.754 | 7.857 | 1.692 |
| Four leases, concurrent | 2 | 1233.7 | 1195.9 | 5343.1 | 4.411 | 5.082 | 2.166 |

### PostgreSQL control with `fsync_writethrough`

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.626 | 3.904 | 4.452 | 5.108 | 5.993 | 8.189 | 264.3 | 242.3 |
| Tracked save with lookup | 3.950 | 4.390 | 4.673 | 5.267 | 5.784 | 5.466 | 239.5 | 224.5 |
| Four counter writers | 3.797 | 5.502 | 6.403 | 6.353 | 12.543 | 11.844 | 852.0 | 522.1 |
| Four leases, serial | 3.550 | 3.604 | 4.277 | 4.231 | 5.245 | 5.117 | 274.8 | 270.8 |
| Four leases, concurrent | 3.658 | 5.322 | 6.822 | 5.717 | 7.894 | 7.609 | 970.3 | 741.3 |

### Windows scheduler control

The [four additional extended trials](automation-tail-scheduler.jsonl) kept the **updated driver** on both servers. Previous and updated now refer to server builds only. The first pair ran updated first, the second previous first. This control is separate from the main comparison.

Counter p99 improved in both pairs, from 5.004 to 4.851 ms and from 6.983 to 5.161 ms. Deliberate waits per counter flush fell from 131 and 135 µs to 38 µs in each trial. The lease results were mixed, with lower throughput in both pairs. These runs do not reproduce the counter regression seen when changing both the engine and driver. They also show that decreases in the leader’s wait time alone do not ensure lower end-to-end p99.

| Case | Pair | Previous ops/s | Updated ops/s | PG ops/s | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Tracked save with lookup | 1 | 271.6 | 260.2 | 836.3 | 5.082 | 5.541 | 3.543 |
| Tracked save with lookup | 2 | 285.8 | 275.2 | 687.0 | 4.918 | 4.782 | 2.602 |
| Four counter writers | 1 | 1163.6 | 1181.4 | 3993.1 | 5.004 | 4.851 | 2.040 |
| Four counter writers | 2 | 1102.0 | 1168.2 | 3657.0 | 6.983 | 5.161 | 2.181 |
| Four leases, concurrent | 1 | 1159.3 | 1144.7 | 5389.9 | 7.165 | 6.391 | 2.160 |
| Four leases, concurrent | 2 | 1147.1 | 1073.2 | 5407.9 | 5.931 | 10.203 | 1.763 |

## Verification and limits

- Windows release suite passed 328 tests with 9 ignored. Linux passed 327 with 11 ignored. Both used the historical PC16 and PC17 readers. The frozen compatibility images and PC17 power-loss matrix passed. Linux Clippy passed with decoder checks and the optional WAL reservation code enabled. Benchmarks used the default release feature set.
- .NET client, ADO.NET, webhook and EF integration tests passed. Coverage includes single-row metadata, alternate update shapes, guarded writes, recovery with 100,000 rows and a pending import. The foreign-key load phase ran for 15 seconds. The driver and EF suites were repeated against the final Windows binary.
- Each of the 32 main trials and four additional scheduler controls passed 13 checks and nine SQL probes per provider. The harness checked counter readback and ownership fences after warm-ups and timed writes. PulseDB recorded one frame per measured write and zero direct commits across 95,760 timed writes per provider. The abandoned cache and scheduling experiment and its exploratory runs are excluded. Some of those overlapped compilation. The timed series reported here ran serially after builds and tests finished.
- These are local results with a synthetic seed and real S2G types and lease logic. They do not measure a deployed automation service. Four standard and two extended repetitions are insufficient to establish a production latency bound. The alternate PostgreSQL methods are sensitivity checks. Different sync methods, filesystems and device caches can have different failure behavior.

### SHA-256 build identifiers

| Artifact | Previous | Updated |
|---|---|---|
| Linux server | `098cc42495e2fc4e31f4c4c824c6c24c71c0d2948de3cefbd3addd3a05a6d953` | `37037b2705b2e0cc0c32f48168258768b0978997e247e598340cf1f532f8cd12` |
| Windows server | `ed786ec942676a25a32ab916c59d05335a590b1964de19fa5e755452a5b52ccf` | `2e728e2ec9b4d7f93a6a92e24a78329c384e360f8c9f43b351411f8fbe7641b7` |
| PulseDB.Client | `9263db637d0570ba0b0013cd2bcdc691c3ae09c8ea038cb0841ed6dbb2c1328e` | `4e75c1451ab9de368166f8b2638632efb8468455023a0460002e04f4596a3e7c` |
| PulseDB.Data | `0f1b4e775a340a04a954c91012237eec706f82aa1402a4dad4dbafd7a476e5a9` | `73afc373fca807804a36a5412e95d17e9aec06ca3fc4e02fb6baa9a66d6ba9c8` |
| PulseDB.EntityFrameworkCore | `bcc4bb8e52d1c57e5532d5221638dc4e923428c0a37946a6ff25d4847692e787` | `17305c99d28f8a26c91e86828187ea6285b5aa78af34e77233688675b32a1884` |

Shared Automation.dll SHA-256 was `bb43411703079ed2f35fa5dadf2ad11dc0870dfedd30fe1962ee1dc440ae7e23`.

# Linux Automation write throughput and p99

**The best median was 82.1% of PostgreSQL on sustained counter updates.** That leaves 54.8 operations/s to reach 90%. One extended concurrent lease run reached 91.2%, with a median of 77.6% across the four runs. None of the five workloads consistently reached the target.

**Extended concurrent renewals improved most.** Throughput rose 8.8% and p99 fell 21.9%. The short run for the same workload regressed on both measures. Retain the CPU improvement as a local candidate and measure on native ext4 before drawing a deployment conclusion. Single-writer timing is dominated by the durable WAL flush.

The 90% target is measured per workload against local PostgreSQL 16.16 using its **default fdatasync** on Linux. We compared the saved build from [652a952](https://github.com/helmutsreinis/S2G-Service-DB/commit/652a952afbc7f910164e50b609ed4cf563c3f20c) and the updated engine with the same .NET 10.0.16 client, TLS, EF provider and S2G application code at 47b7306. The test host is Ubuntu 24.04 on WSL2, backed by ext4. Native Linux storage and CPU scheduling can behave differently.

## Changes and safeguards

- [Prepared SQL binding](../src/prepared.rs) now copies the template and binds fresh values in one pass. Each occurrence still counts against the expansion budget. A supplied object is a value and cannot create new bind slots.
- [Set mutations](../src/atomic.rs) can use a [direct index lookup](../src/query.rs) for small scalar predicates. The executor checks column permissions even on a miss, checks tenant visibility, and evaluates the complete predicate with the same logic as SELECT. A disjunction can only use a primary key required by the entire predicate. Multiple candidates fall back to the existing planner before any row changes. Composite keys, shared memory budgets, adaptive row sampling and unsupported expressions use the general path.
- The previous and updated builds use the same adaptive group policy, primary WAL full sync, commit acknowledgment point, TX01 frames and PC17 checkpoint format. Linux WAL reservation was off throughout. The storage and recovery code is unchanged.
- The [harness](../drivers/dotnet/Automation/README.md#wal-durability-comparison) now records each lane’s first timed operation and the p99 of subsequent calls. It also checks the WAL sync histogram against the flush count after each case. All reported headline rates and percentiles include the first operations.

## Standard workload

These are medians of four trial summaries. Rates are operations per second across all writers. Change is relative to the previous PulseDB build. The target is 90% of the PostgreSQL rate in the updated trials. Calculations use unrounded medians.

| Workload | Previous/s | Updated/s | PG/s | Change | Updated / PG | 90% target/s | Above or below/s |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 141.9 | 140.2 | 242.9 | -1.3% | 57.7% | 218.6 | -78.5 |
| Tracked save with lookup | 128.7 | 128.3 | 223.7 | -0.3% | 57.3% | 201.3 | -73.1 |
| Four counter writers | 479.2 | 504.4 | 710.6 | +5.2% | 71.0% | 639.5 | -135.2 |
| Four leases, serial | 149.3 | 145.1 | 260.7 | -2.8% | 55.7% | 234.6 | -89.5 |
| Four leases, concurrent | 593.0 | 566.4 | 704.5 | -4.5% | 80.4% | 634.1 | -67.7 |

Latencies are in milliseconds. Four counter writers gained 5.2% throughput and reduced p95 by 9.4%, but p99 increased 10.2%. The concurrent lease case posted the highest relative rate at 80.4% of PostgreSQL. Serial renewals were the only case with lower median p99.

| Workload | Previous p50 | Updated p50 | PG p50 | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 6.886 | 6.962 | 4.017 | 7.748 | 8.036 | 4.595 | 8.832 | 9.338 | 6.721 |
| Tracked save with lookup | 7.633 | 7.628 | 4.447 | 8.881 | 8.614 | 5.118 | 9.768 | 9.821 | 6.194 |
| Four counter writers | 7.303 | 6.979 | 5.428 | 12.101 | 10.959 | 5.859 | 17.098 | 18.849 | 8.010 |
| Four leases, serial | 6.582 | 6.696 | 3.688 | 7.389 | 7.803 | 4.684 | 10.552 | 10.191 | 7.425 |
| Four leases, concurrent | 6.526 | 6.733 | 5.516 | 7.798 | 8.364 | 6.137 | 12.120 | 14.397 | 7.542 |

### What the WAL budget allows

The table shows preparation per frame, flush counts and average sync time per flush. Sync ms/op is time in the single WAL sync path divided by completed operations. Target ms/op is 1,000 divided by the target rate. For concurrent cases these are amortized costs, not individual request latencies.

| Workload | Prev prep µs | New prep µs | Prev flushes | New flushes | Prev sync ms | New sync ms | New sync ms/op | Target ms/op |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 90.8 | 65.7 | 100.0 | 100.0 | 5.708 | 5.742 | 5.742 | 4.574 |
| Tracked save with lookup | 64.6 | 60.9 | 100.0 | 100.0 | 5.857 | 5.930 | 5.930 | 4.967 |
| Four counter writers | 58.8 | 40.6 | 67.0 | 66.5 | 5.830 | 5.759 | 1.583 | 1.564 |
| Four leases, serial | 85.0 | 69.2 | 240.0 | 240.0 | 5.711 | 5.818 | 5.818 | 4.262 |
| Four leases, concurrent | 46.5 | 34.8 | 61.0 | 61.0 | 5.501 | 5.756 | 1.463 | 1.577 |

Even with all other work removed, single-writer sync time on this storage exceeds the time available at 90% of PostgreSQL. For four concurrent lease writers the median sync cost leaves about 0.11 ms per operation for everything else. Counter sync time alone used slightly more than the entire budget. Medians of separately computed values need not add up.

Counter preparation fell 31% and concurrent lease preparation fell 25%. Each improved in every pair. These are tens of microseconds against milliseconds of storage latency. The standard concurrent lease runs had two syncs over 8 ms per build. A slow application request can still span two flushes or incur startup costs. The histogram cannot link a particular slow request to a particular flush.

Counts below are wins out of four pairs for throughput, lower p99, and lower preparation time. The last two columns pool slow sync counts across those trials.

| Workload | Rate wins | p99 wins | Prep wins | Previous syncs >8 ms | Updated syncs >8 ms |
|---|---:|---:|---:|---:|---:|
| Lease renewal | 2 | 2 | 3 | 4 / 400 | 4 / 400 |
| Tracked save with lookup | 2 | 1 | 2 | 5 / 400 | 7 / 400 |
| Four counter writers | 3 | 1 | 4 | 9 / 267 | 6 / 266 |
| Four leases, serial | 1 | 2 | 4 | 17 / 960 | 19 / 960 |
| Four leases, concurrent | 1 | 1 | 4 | 2 / 244 | 2 / 245 |

## Extended workload

The two four-writer cases increase from 240 to 2,400 calls and tracked saves from 100 to 1,000. Serial renewal counts stay unchanged. These are separate trials, with results shown individually because of variation in sync cost.

Counter pair 2 is worth examining. The previous engine spent 3.73 of 4.53 seconds in WAL sync. The updated engine spent 6.02 of 6.87 seconds there despite issuing two fewer flushes. Average sync latency rose from 6.16 to 9.97 ms and the number of flushes over 8 ms rose from 33/606 to 262/604. Counter p99 reached 40.05 ms. The same trial reached 91.2% of PostgreSQL throughput on concurrent renewals, with PostgreSQL running at 618.4/s versus 716.7/s in pair 1. Neither result alone describes steady-state performance.

| Workload | Previous/s | Updated/s | PG/s | Change | Updated / PG | 90% target/s | Above or below/s |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 134.8 | 126.3 | 240.8 | -6.3% | 52.5% | 216.7 | -90.4 |
| Tracked save with lookup | 137.7 | 132.8 | 211.1 | -3.5% | 62.9% | 189.9 | -57.1 |
| Four counter writers | 566.1 | 567.1 | 691.0 | +0.2% | 82.1% | 621.9 | -54.8 |
| Four leases, serial | 137.4 | 152.3 | 265.4 | +10.8% | 57.4% | 238.8 | -86.5 |
| Four leases, concurrent | 516.4 | 561.8 | 724.3 | +8.8% | 77.6% | 651.8 | -90.1 |

| Workload | Previous p50 | Updated p50 | PG p50 | Previous p95 | Updated p95 | PG p95 | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.163 | 7.298 | 4.074 | 8.514 | 10.522 | 4.756 | 10.739 | 14.407 | 6.953 |
| Tracked save with lookup | 7.093 | 7.354 | 4.501 | 8.525 | 8.665 | 6.572 | 11.591 | 11.252 | 9.140 |
| Four counter writers | 6.707 | 6.811 | 5.590 | 8.928 | 8.186 | 6.545 | 11.757 | 11.259 | 10.390 |
| Four leases, serial | 6.989 | 6.455 | 3.615 | 9.184 | 7.377 | 4.864 | 12.895 | 9.636 | 7.214 |
| Four leases, concurrent | 7.182 | 6.818 | 5.400 | 10.072 | 8.937 | 6.132 | 14.936 | 11.668 | 8.633 |

Concurrent lease throughput and p99 improved in three out of four pairs, and average sync time per flush fell from 6.37 to 5.89 ms. This measurement cannot assign the entire gain to the engine change. Counter median p99 fell slightly, yet only one individual pair improved. Lease renewal p99 rose in every pair. The two serial cases have the same sample sizes as the standard workload and should be treated as repeat measurements.

| Workload | Prev prep µs | New prep µs | Prev flushes | New flushes | Prev sync ms | New sync ms | New sync ms/op | Target ms/op |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 114.7 | 82.4 | 100.0 | 100.0 | 5.950 | 6.376 | 6.376 | 4.615 |
| Tracked save with lookup | 60.2 | 63.0 | 1000.0 | 1000.0 | 5.786 | 5.849 | 5.849 | 5.265 |
| Four counter writers | 52.4 | 42.0 | 606.5 | 607.0 | 5.845 | 5.777 | 1.461 | 1.608 |
| Four leases, serial | 111.5 | 67.8 | 240.0 | 240.0 | 6.103 | 5.591 | 5.591 | 4.187 |
| Four leases, concurrent | 58.5 | 37.4 | 601.0 | 602.0 | 6.367 | 5.894 | 1.477 | 1.534 |

| Workload | Rate wins | p99 wins | Prep wins | Previous syncs >8 ms | Updated syncs >8 ms |
|---|---:|---:|---:|---:|---:|
| Lease renewal | 1 | 0 | 4 | 11 / 400 | 50 / 400 |
| Tracked save with lookup | 1 | 2 | 0 | 133 / 4000 | 568 / 4000 |
| Four counter writers | 2 | 1 | 4 | 79 / 2426 | 293 / 2426 |
| Four leases, serial | 2 | 3 | 4 | 54 / 960 | 99 / 960 |
| Four leases, concurrent | 3 | 3 | 4 | 234 / 2405 | 77 / 2408 |

| Workload | Pair | Previous/s | Updated/s | PG/s | Updated / PG | Previous p99 | Updated p99 | PG p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Tracked save with lookup | 1 | 137.3 | 131.8 | 208.6 | 63.2% | 11.771 | 10.863 | 7.601 |
| Tracked save with lookup | 2 | 127.2 | 90.5 | 149.0 | 60.7% | 14.957 | 25.560 | 35.296 |
| Tracked save with lookup | 3 | 139.5 | 133.9 | 213.5 | 62.7% | 10.437 | 11.642 | 10.183 |
| Tracked save with lookup | 4 | 138.0 | 141.3 | 218.9 | 64.6% | 11.411 | 10.848 | 8.098 |
| Four counter writers | 1 | 559.7 | 568.1 | 679.9 | 83.6% | 12.647 | 9.390 | 10.075 |
| Four counter writers | 2 | 529.4 | 349.4 | 577.0 | 60.6% | 14.998 | 40.049 | 16.831 |
| Four counter writers | 3 | 572.6 | 576.5 | 720.4 | 80.0% | 10.866 | 11.395 | 7.156 |
| Four counter writers | 4 | 584.4 | 566.1 | 702.0 | 80.6% | 9.428 | 11.124 | 10.706 |
| Four leases, concurrent | 1 | 584.8 | 540.2 | 716.7 | 75.4% | 11.197 | 14.196 | 8.146 |
| Four leases, concurrent | 2 | 476.0 | 564.2 | 618.4 | 91.2% | 18.660 | 11.430 | 14.720 |
| Four leases, concurrent | 3 | 556.8 | 583.4 | 740.6 | 78.8% | 11.212 | 10.658 | 8.461 |
| Four leases, concurrent | 4 | 455.3 | 559.3 | 731.8 | 76.4% | 22.372 | 11.906 | 8.806 |

## Pool startup control

The standard harness first opens the pool under lighter workloads, then increases concurrency. Two counter requests on the updated build often spent about 50 ms completing their first operation. We repeated the short workload twice per build with four EF connections open simultaneously and then returned to each pool before the counter warm-ups. No database update moved out of the measured sample. This separates establishing connections from using them. The startup column reports that one-time cost. First lane max is the slowest of the four initial calls in each trial. Subsequent p99 excludes those four calls only for diagnosis.

| Pool | Provider | First lane max ms | p99 ms | Subsequent p99 ms | Counters/s | Startup ms |
|---|---|---:|---:|---:|---:|---:|
| short | Previous | 56.816 | 17.098 | 16.391 | 479.2 | – |
| short | Updated | 52.016 | 18.849 | 15.027 | 504.4 | – |
| short | PostgreSQL | 13.803 | 8.010 | 7.718 | 710.6 | – |
| warm | Previous | 12.810 | 12.453 | 11.352 | 557.8 | 46.61 |
| warm | Updated | 14.509 | 14.301 | 13.838 | 534.3 | 44.12 |
| warm | PostgreSQL | 6.324 | 8.690 | 8.617 | 692.3 | 9.55 |

Pre-opening the pool cut median counter p99 on the updated build from 18.85 to 14.30 ms and brought the flush count down from 66.5 to 61 per 240 updates. The previous engine also benefited, and had better median throughput and p99 with warm pools. The control isolates startup cost. It does not establish a performance advantage from the SQL changes. It adds about 44 ms to startup on the updated build. The main workload and pool defaults are unchanged.

For an S2G deployment with a known four-worker burst, the [pool initialization block in the harness](../drivers/dotnet/Automation/Workload.cs) can be used once at service startup before accepting work. Keep the requested connection count at or below the pool capacity. Do not warm the pool per job. This is a deployment recommendation only. The S2G application is unchanged.

## PostgreSQL fsync sensitivity check

Only PostgreSQL’s WAL sync method changes here. This setting substantially reduces its throughput on this host. We excluded it from the 90% target. The two sync modes and their results alone do not prove physical power-loss equivalence.

| Workload | PulseDB/s | PG/s | PulseDB / PG | PulseDB p99 | PG p99 |
|---|---:|---:|---:|---:|---:|
| Lease renewal | 135.3 | 131.8 | 102.7% | 9.979 | 11.414 |
| Tracked save with lookup | 129.8 | 123.9 | 104.8% | 10.704 | 11.296 |
| Four counter writers | 488.8 | 320.1 | 152.7% | 19.519 | 15.544 |
| Four leases, serial | 145.0 | 142.3 | 101.9% | 11.892 | 11.005 |
| Four leases, concurrent | 526.0 | 346.1 | 151.9% | 15.586 | 17.855 |

## Reproduction and verification

Follow the [write-only harness setup](../drivers/dotnet/Automation/README.md#wal-durability-comparison). Run the same instrumented Automation.dll and managed dependencies with both servers. Keep each server binary separate. Each invocation starts two private TLS servers, seeds 1,000 workflows and 1,000 execution rows per provider and uses up to four pooled sessions. No deployed S2G database participates. Both stores use the same local ext4 temporary directory. PostgreSQL has fsync, synchronous_commit and full_page_writes enabled. The harness verifies TLS and the active WAL method before and after the main cases.

Each pair uses a fresh invocation per build. Odd repetitions use PulseDB first, even ones PostgreSQL first. For the standard series, run configurations in the following order. Previous and updated refer to PostgreSQL using its default with those PulseDB builds. Control uses updated PulseDB with PostgreSQL forced to fsync.

| Repetition | First | Second | Third |
|---|---|---|---|
| 1 | Updated | Previous | Control |
| 2 | Control | Previous | Updated |
| 3 | Control | Updated | Previous |
| 4 | Previous | Updated | Control |

Each case has 12 serial warm-ups. The standard sample sizes are 100, 100, 240, 240 and 240 in table order. Percentiles use nearest rank. Short p99 is only the second or third slowest observation. Run the first two longer pairs, then two pool controls, then the third and fourth longer pairs, omitting the fsync control throughout these additional runs. We added the last two longer pairs after observing a large sync spike in pair 2. All trials are included. Only the longer runs set BENCH_LONG_WRITES=1. Only the pool controls set BENCH_WARM_POOL=1.

The [trial summaries](automation-linux-writes.jsonl) cover the final 24 timed trials. The raw sync_ms_bins use seven inclusive upper bounds of 1, 2, 4, 8, 16, 32 and 64 ms and an overflow bucket. For each trial we required 13 passing checks and nine matched SQL probes per provider, counter readback, both lease fences, one PulseDB WAL frame per measured write and no direct commits. The table comparisons use PostgreSQL from the corresponding updated trials. The earlier exploratory tests of a different dispatch path are excluded. That path did not improve results consistently and was removed.

The Linux release suite passed 328 tests, with 11 ignored, including successful PC16/PC17 historical reader checks and the PC17 writeback matrix. Clippy passed with decoder checks and the optional WAL reservation feature enabled. The timed binaries are default release builds with no reservation. No Windows measurements were used.

| Artifact | SHA-256 |
|---|---|
| Previous server | `37037b2705b2e0cc0c32f48168258768b0978997e247e598340cf1f532f8cd12` |
| Updated server | `fa65bffc5b5b56e23fce935acfe2af4762044db4bfcd7e092ce372a47050c8f8` |
| Shared Automation.dll | `941ac48a8b80aa83749d9768f9460f620c6459e57ddd54d897e9ba1783e6686f` |

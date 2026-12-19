# Adaptive cleanup, scheduled writes and maintenance order

These experiments compare the [previous release](https://github.com/helmutsreinis/S2G-Service-DB/commit/2250e2a5a20964fbe44a80c6e9e8b83e40a427af) with the updated engine. The on-disk formats are unchanged. Each link in the tables opens raw JSON lines. The short embedded trials report a per-metric median across four fresh stores or sets of stores. For four observations this is the mean of the middle two. No trial is excluded.

## Cleanup

The [blob driver](../examples/blob_churn.rs) commits 128 distinct 33,008-byte strings in groups of 32, publishes two checkpoints and rolls back 128 more inserts. Each pass deletes only verified eligible files. All policies must recover all live rows after reopening and remove exactly 128 orphans. This comparison uses the updated engine for both fixed and adaptive sizes.

The adaptive runs start at eight names with a cap of 128 and a 25 ms target. The separate paced runs also limit logical verification to 32 MiB/s. The concurrent runs include 4,096 empty files with hash names plus 32 real external writes, alternating 16 immediately before a pass with 16 submitted on a concurrent thread. Actual overlap depends on thread scheduling. Empty files must survive. Every trial runs within a 128 MiB process address-space limit with 2 MiB each for page and dirty caches. The OS cache is outside this limit.

| Mode | Calls | Directory syncs | Cleanup ms | Longest call ms | Calls over 25 ms | Wall ms | Slowest write ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Fixed 8](fair-fixed8.jsonl) | 32 | 32 | 200.59 | 7.75 | 0 | 200.93 | — |
| [Fixed 128](fair-fixed128.jsonl) | 2 | 2 | 26.06 | 13.11 | 0 | 26.08 | — |
| [Adaptive](fair-adaptive.jsonl) | 6 | 6 | 47.37 | 13.15 | 0 | 47.43 | — |
| [Paced · fixed 8](fair-paced8.jsonl) | 32 | 32 | 302.44 | 12.20 | 0 | 302.75 | — |
| [Paced · fixed 128](fair-paced128.jsonl) | 2 | 2 | 146.54 | 77.24 | 2 | 146.56 | — |
| [Paced · adaptive](fair-paced-auto.jsonl) | 11 | 11 | 195.59 | 28.09 | 1 | 195.72 | — |
| [Concurrent · fixed 128](fair-busy.jsonl) | 35 | 32 | 534.55 | 30.54 | 15 | 860.10 | 24.61 |
| [Concurrent · adaptive](fair-busy-auto.jsonl) | 45 | 41 | 602.21 | 33.09 | 14 | 984.86 | 27.31 |

Cleanup time sums the duration of the individual calls including verification and directory barriers. Wall time includes the concurrent writer. Setup, integrity verification and reopen are excluded from both. The longest call and slowest write columns are medians of the trial maxima. The 25 ms threshold is also applied to the fixed-size runs for comparison.

With paced verification the adaptive policy reduced the median longest call by 64% relative to fixed 128, at the cost of 33% more total cleanup time. Fixed eight kept individual pauses shorter but paid for 32 directory syncs. Without pacing, fixed 128 finished fastest. Under concurrent writes the adaptive run took 985 ms versus 860 ms for fixed 128 and its longest call was also slower. One adaptive trial took 2.82 s with a 273 ms call. A target cannot bound a single filesystem operation. Keep fixed sizing when total cleanup time matters most.

## Scheduled writes

The [shared disk driver](../examples/shared_disk.rs) sends 1,080 distinct structured updates across three stores on one filesystem. Each store has a dedicated producer, 4,096 rows, a primary key, 8 KiB bodies, 64 retained events, a 1 MiB page cache and a 2 MiB dirty budget. All stores share one admission directory with a 20 s wait limit and a 5 ms local pacing target. A second session per store begins a full checkpoint and retirement of seven older generations 50 ms into the trace. Every run reopens each store, verifies the row count and checks each changed key.

Both schedules offer 500 updates/s for about 2.16 s. Even arrivals use 360 updates per store at 6 ms intervals. Uneven arrivals use 540 at 4 ms, 360 at 6 ms and 180 at 12 ms. These are short overload tests. The serial path sends one request at a time. The pipeline uses at most 16 **already due** writes in the next request when a backlog exists. It never waits to fill a batch, sends a future request early or changes a deadline. An on-time single update uses the same command in both modes. The engine retains the default 32-member group, 4 MiB target, zero deliberate delay and sync before acknowledgement.

| Arrivals and build | Updates/s | WAL syncs | Scheduled p99 ms | Service p99 ms | Store p99 spread ms | Maintenance ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Even · 2250e2a, serial](fair-before-even.jsonl) | 248.74 | 1080 | 2168.59 | 61.03 | 7.90 | 2833.18 |
| [Even · Updated, serial](fair-after-even.jsonl) | 205.86 | 1080 | 3364.85 | 94.67 | 5.75 | 4068.42 |
| [Even · Updated, pipeline](fair-pipe-even.jsonl) | 496.83 | 498.5 | 134.96 | 89.50 | 4.76 | 2046.74 |
| [Uneven · 2250e2a, serial](fair-before-skew.jsonl) | 188.73 | 1080 | 3546.44 | 62.39 | 3233.94 | 2953.75 |
| [Uneven · Updated, serial](fair-after-skew.jsonl) | 189.05 | 1080 | 3536.14 | 61.18 | 3093.60 | 2540.84 |
| [Uneven · Updated, pipeline](fair-pipe-skew.jsonl) | 495.37 | 424.5 | 143.18 | 101.35 | 9.30 | 2053.88 |

Each write has its own commit sequence and result. Pipeline members use the completion time of the entire response, including any rejection checks. Scheduled latency begins at the original deadline. Service latency begins at dispatch. The spread is the highest store p99 minus the lowest in the same trial. Syncs count foreground WAL groups across all stores. Throughput divides all updates by the time from the first deadline to the last reply. Maintenance time includes admission and ends when the last store finishes cleanup.

The serial path regressed 17% under even arrivals (range 127–257 updates/s on the updated build) and changed little under uneven arrivals. The opt-in pipeline amortized WAL syncs and reduced scheduled p99 by 94% and 96% against the previous build. Its service p99 increased on both schedules. Waiting for the final member can make a single reply slower even as less work piles up. One pipelined trial delivered only 453 updates/s. The queue alone did not improve write throughput, and 500 updates/s is an offered rate.

### Longer write trace

The [extended trials](fair-long.jsonl) use the updated engine with ten times as many updates, 3,600 per store at 6 ms intervals. Each trial schedules 10,800 updates over 21.6 s. The same checkpoint and cleanup jobs start once near the beginning. All keys are checked after reopening. The table gives each run in execution order.

| Run | Maximum width | Updates/s | WAL syncs | Scheduled p99 ms | Service p99 ms | Maintenance ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 247.54 | 10800 | 21870.68 | 72.18 | 3043.69 |
| 2 | 16 | 499.88 | 5773 | 98.14 | 65.34 | 2491.48 |
| 3 | 16 | 499.69 | 5725 | 101.07 | 63.55 | 2738.72 |
| 4 | 1 | 257.74 | 10800 | 20141.99 | 33.62 | 4671.43 |

The pipeline delivered 499.7–499.9 updates/s with a scheduled p99 of 98–101 ms. Serial delivery fell behind the arrival schedule and took 42–44 s to finish the same work at 248–258 updates/s. Pipelining cut syncs by about 47%. The second serial run had the lowest service p99, yet still incurred more than 20 seconds of scheduled delay at p99. This trace only includes one maintenance cycle per store. A longer soak with repeated rotations and concurrent reads remains necessary.

## Maintenance order

The [turn-order driver](../examples/maintenance_order.rs) prepares three stores with two checkpoints, sixteen 8 KiB strings and a live external value. It holds the shared disk lock until each worker reports a pending request, in order 0, 1, 2. Each worker makes twelve successive previews at a verification target of 32 MiB/s and immediately requests the next turn. Each pass protects the live value. The driver records completion order, verifies all three stores and checks that no job timed out.

| Build | Largest lead, passes | Longest streak | All 36 passes, ms | Worst store’s total wait, ms |
| --- | ---: | ---: | ---: | ---: |
| [2250e2a](fair-before-order.jsonl) | 12 | 12 | 227.20 | 154.64 |
| [Updated](fair-after-order.jsonl) | 1 | 1 | 266.83 | 193.85 |

Lead is the largest difference in completed passes between any two stores at any point in a trial. A streak counts consecutive completions by one store. Elapsed time starts at release of the initial lock. Wait counters include the initial wait. The driver uses three threads within one process. Separate subprocess tests check OS lock release on termination.

The previous build let one store complete all twelve passes in a row. The updated queue limited the lead and streak to one in every trial, while increasing elapsed time by 17% and raising the worst cumulative wait. This measures turn order among registered contenders, with one job per store. It provides no deadline or equal share of disk time across jobs of different costs.

## Native protocol

| Trial platform | Workload | Ops/s | Scheduled p99 ms | Service p99 ms | Checkpoint ms | Replay ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Windows](fair-native-windows.jsonl) | 10,000 rows, 8 clients, 1,200 requests, 50% writes, 500/s | 497.54 | 23.40 | 7.14 | 78.04 | 23.00 |
| [Ubuntu WSL](fair-native-wsl.jsonl) | 1,000 rows, 2 clients, 40 writes, 100/s | 100.80 | 16.75 | 15.93 | 50.75 | 1.00 |

The [standalone release driver](../src/bench.rs) uses loopback TLS, 256-byte payloads, a group limit of 32, a pinned older reader, an online checkpoint and a restart. Each metric is a median across three trials. The platforms use different offered loads. These checks use the ordinary request path with default maintenance settings. They do not measure pipeline performance over TLS.

All 3,720 requests completed without conflicts or errors, including 1,920 committed writes. Windows checkpoint times ranged from 66 to 136 ms. The short Ubuntu run starts at time zero with only 39 intervals for 40 arrivals, so the measured rate can be slightly above the target.

### Single TLS connection

The [pipeline driver](../examples/pipeline_tls.rs) uses one client, the updated release server and no concurrent maintenance. It seeds 512 rows with 256-byte bodies using one atomic insert, checkpoints and warms up with sixteen reads. The measured interval covers 512 durable tag changes with the next request sent as soon as the preceding reply has been checked. Width one uses ordinary updates. Width sixteen sends sixteen independent updates in each request. The driver checks the number of frames and groups, kills the child server, reopens the store and checks every tag. Setup and verification after the last reply are outside the timed interval.

| Platform | Writes per request | Requests and syncs | Updates/s | Request p99 ms |
| --- | ---: | ---: | ---: | ---: |
| [Windows](fair-tls-windows.jsonl) | 1 | 512 | 331.67 | 5.27 |
| [Windows](fair-tls-windows.jsonl) | 16 | 32 | 4786.61 | 4.26 |
| [Ubuntu WSL](fair-tls-wsl.jsonl) | 1 | 512 | 160.20 | 10.37 |
| [Ubuntu WSL](fair-tls-wsl.jsonl) | 16 | 32 | 2481.63 | 8.48 |

These are medians across four runs per width and platform. Each run used a new store with an empty PATH. Request p99 measures completion of the full response. With only 32 requests at width sixteen it is the maximum. With 512 changes ready up front, reducing both round trips and WAL syncs from 512 to 32 raised throughput about 14.4× on Windows and 15.5× on Ubuntu. The slowest Ubuntu serial run delivered 101 updates/s with a request p99 of 60.7 ms. The driver does not charge for waiting to assemble a batch. Applications with sporadic arrivals could see very different latencies.

## Reproduction

The embedded comparison used Ubuntu 24.04 x86-64 on WSL with ext4 on the [development host](README.md), Rust and Cargo 1.100.1, the system allocator, optimized builds, no transport and durable local writes. Directory and OS caches stayed warm. Pilot runs preceded repeated trials. Each invocation used fresh synthetic data. Benchmark builds and full release checks ran separately from timed comparisons. The machine was available for other activity. Physical device I/O, CPU time and RSS were not sampled. Percentiles use nearest ranks. Do not extrapolate these short runs to physical power loss or sustained production capacity.

Copy the three updated example drivers into a disposable checkout of 2250e2a. Build both checkouts with distinct target directories and set `before` and `after` to their respective release example directories. Run the following sequence in order for rounds 1 and 3. Reverse the command order for rounds 2 and 4.

```bash
cargo build --locked --release --no-default-features --example blob_churn --example shared_disk --example maintenance_order
"$before/maintenance_order"
"$after/maintenance_order"
(ulimit -v 131072 && "$after/blob_churn" batch8 0 0)
(ulimit -v 131072 && "$after/blob_churn" batch128 0 0)
(ulimit -v 131072 && "$after/blob_churn" batch128 25 0)
(ulimit -v 131072 && "$after/blob_churn" batch8 0 32)
(ulimit -v 131072 && "$after/blob_churn" batch128 0 32)
(ulimit -v 131072 && "$after/blob_churn" batch128 25 32)
(ulimit -v 131072 && "$after/blob_churn" busy 0 0)
(ulimit -v 131072 && "$after/blob_churn" busy 25 0)
"$before/shared_disk" hybrid 6 360 1 even
"$after/shared_disk" hybrid 6 360 1 even
"$after/shared_disk" hybrid 6 360 16 even
"$before/shared_disk" hybrid 6 360 1 skew
"$after/shared_disk" hybrid 6 360 1 skew
"$after/shared_disk" hybrid 6 360 16 skew
```

For the native workloads run the [package commands](delta.md#reproduce) three times per platform.

For the longer trace run the following in the updated build after the short comparison.

```bash
for width in 1 16 16 1; do
    "$after/shared_disk" hybrid 6 3600 "$width" even
done
```

For the single-connection test build the UI using the [release instructions](../README.md) and run `cargo build --locked --release --features ui --bins --example pipeline_tls`. Clear the cache and dirty budget overrides from the earlier test first. Run the server and example from sibling release directories. On Windows use a new Command Prompt for the following commands.

```bat
set "PATH="
for %w in (1 16 16 1 1 16 16 1) do target\release\examples\pipeline_tls.exe %w
```

On Linux run

```bash
for width in 1 16 16 1 1 16 16 1; do
    PATH="" ./target/release/examples/pipeline_tls "$width"
done
```

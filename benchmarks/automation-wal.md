# S2G Automation writes under different WAL sync methods

**On Windows, the PostgreSQL sync method accounted for the observed single-writer gap.** With the Windows default, PulseDB took 3.15 times as long to renew a lease. With PostgreSQL using `fsync_writethrough`, each engine led twice in four runs. PulseDB also completed 62% more counter updates per second by the median and led in all four runs. The PulseDB engine was unchanged.

**On WSL2/ext4, PostgreSQL still won with its default `fdatasync`.** PulseDB renewals took 73% longer and four writers achieved 64% of PostgreSQL's counter throughput. With PostgreSQL using `fsync`, renewal latency was within 4%. Keep `fdatasync` as the Linux performance target. The `fsync` comparison helps isolate sync costs.

## Results

Each cell is the median of four trial results. Latencies are in milliseconds. Throughput is total completed operations per second across all clients. The [160 per-trial case summaries](automation-wal.jsonl) include PulseDB write counters. Percentiles summarize individual runs before taking the median across runs. With only 100 or 240 operations per run, p99 is sensitive to individual stalls.

### Windows on NTFS with PostgreSQL default `open_datasync`

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.481 | 1.105 | 4.046 | 1.782 | 4.679 | 3.558 | 277.6 | 785.6 |
| Tracked save with lookup | 3.592 | 1.699 | 4.335 | 2.327 | 6.239 | 3.048 | 267.5 | 574.3 |
| Four counter writers | 3.548 | 0.984 | 6.283 | 1.857 | 14.424 | 4.614 | 864.9 | 1374.0 |
| Four leases, serial | 3.594 | 0.820 | 4.106 | 1.276 | 5.105 | 1.618 | 273.6 | 1109.2 |
| Four leases, concurrent | 4.068 | 0.956 | 5.579 | 1.315 | 9.953 | 2.487 | 941.5 | 3875.3 |

### Windows on NTFS with PostgreSQL `fsync_writethrough`

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.475 | 3.712 | 4.145 | 4.445 | 4.319 | 7.030 | 280.8 | 258.4 |
| Tracked save with lookup | 3.684 | 4.034 | 4.503 | 4.812 | 7.032 | 5.838 | 261.6 | 242.1 |
| Four counter writers | 3.631 | 5.330 | 6.984 | 6.647 | 12.382 | 14.149 | 869.6 | 537.7 |
| Four leases, serial | 3.580 | 3.532 | 4.337 | 4.351 | 6.280 | 5.932 | 270.5 | 274.0 |
| Four leases, concurrent | 3.656 | 5.413 | 5.550 | 5.691 | 8.960 | 9.057 | 998.2 | 725.4 |

Changing the PostgreSQL method added 2.607 ms to its median renewal. PulseDB performed one WAL flush per renewal. Its median trial mean sync time was 2.682 ms per flush in the default comparison and 2.586 ms in the write-through comparison. In the latter, PulseDB grouped 240 counter updates into 71–73 flushes per run. Its counter p99 was lower than PostgreSQL's, while p95 was slightly higher. The earlier 14.9 vs 4.5 ms comparison was between engines. This series kept adaptive commit enabled throughout, so it cannot isolate the effect of adaptive commit on tail latency.

### WSL2 on ext4 with PostgreSQL default `fdatasync`

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.511 | 4.342 | 8.171 | 5.165 | 8.634 | 6.659 | 133.3 | 222.1 |
| Tracked save with lookup | 7.917 | 5.146 | 8.846 | 6.377 | 10.786 | 9.046 | 124.3 | 188.4 |
| Four counter writers | 7.508 | 6.283 | 14.750 | 6.788 | 18.045 | 8.809 | 394.5 | 617.9 |
| Four leases, serial | 7.071 | 3.849 | 7.889 | 4.403 | 9.415 | 5.134 | 136.7 | 255.3 |
| Four leases, concurrent | 7.317 | 6.000 | 10.058 | 6.463 | 14.636 | 8.902 | 503.6 | 661.0 |

### WSL2 on ext4 with PostgreSQL `fsync` as an additional control

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.645 | 7.390 | 8.221 | 8.113 | 8.515 | 12.313 | 130.8 | 132.2 |
| Tracked save with lookup | 7.697 | 8.240 | 8.640 | 9.120 | 10.712 | 10.965 | 127.7 | 120.8 |
| Four counter writers | 7.461 | 12.059 | 15.185 | 13.921 | 17.486 | 20.564 | 386.9 | 324.0 |
| Four leases, serial | 6.889 | 6.925 | 7.505 | 7.514 | 8.486 | 8.768 | 144.0 | 143.4 |
| Four leases, concurrent | 7.175 | 12.060 | 10.499 | 12.625 | 14.210 | 17.244 | 524.5 | 327.8 |

PulseDB's median trial mean sync time per renewal was 6.059 ms and 6.075 ms respectively. PostgreSQL's renewal p50 rose by 3.048 ms when switching to `fsync`. Both Linux configurations used the same virtual disk.

## How file growth affects sync cost

The [filesystem probe](../scripts/ext4-sync-probe.py) timed one 8 KiB write and one sync per operation on the same ext4 filesystem. Each case used a fresh temporary file. The overwrite case zero-filled and synced the entire file before timing sequential writes within it. Each trial rotated the order of the four cases. Each number below is a p50 in milliseconds over 100 operations after 12 warm-ups. To reproduce, set `TMPDIR` to a private directory on ext4 and run `python3 scripts/ext4-sync-probe.py`.

| Write | Method | Trial 1 | Trial 2 | Trial 3 | Trial 4 | Median |
|---|---|---:|---:|---:|---:|---:|
| append | `fsync` | 5.4641 | 5.6580 | 5.5057 | 5.6946 | 5.582 |
| append | `fdatasync` | 5.7721 | 6.2665 | 5.8713 | 5.8163 | 5.844 |
| overwrite | `fsync` | 5.9214 | 5.7166 | 5.4724 | 5.1080 | 5.595 |
| overwrite | `fdatasync` | 2.8474 | 2.6319 | 2.6051 | 2.7554 | 2.694 |

Switching to `fdatasync` alone showed no benefit on a growing file. For a pre-filled file, `fdatasync` saved about 2.9 ms versus `fsync`. [Linux fdatasync](https://man7.org/linux/man-pages/man2/fsync.2.html) must persist size changes needed to retrieve data but can skip metadata such as modification times. [PostgreSQL normally fills new WAL files with zeros](https://www.postgresql.org/docs/16/runtime-config-wal.html#GUC-WAL-INIT-ZERO). The probe supports a possible explanation for the gap. It does not measure PostgreSQL's individual writes or predict an engine speedup.

The next experiment is to test writes within pre-filled WAL segments on native Linux with the default PostgreSQL baseline. Before changing PulseDB, verify how recovery distinguishes the committed end from unused space and interrupted writes. Check frozen-format compatibility, older-reader behavior, directory syncs and crash recovery before considering a rollout. Pre-filling a file changes its visible length.

## What was measured

The [harness](../drivers/dotnet/Automation/README.md#wal-durability-comparison) used the same .NET 10.0.16 assembly on both systems, the linked S2G lease service from `47b7306`, PostgreSQL 16.16 and the PulseDB engine from `af1ed24`. No engine, disk policy or application configuration changed. Each trial used fresh disposable servers, a new fixture with 1,000 workflows and 1,000 executions, TLS on both loopback connections, four pooled connections per database and PulseDB adaptive group commit enabled.

The run matrix consists of four pairs per platform, 16 independent runs in total. Each pair tested the default and one explicit override in separate processes. Pairs 1 and 4 started with the default. Pairs 2 and 3 started with the override. PulseDB ran first in odd pairs, PostgreSQL first in even pairs. Windows and Linux workloads ran separately. The Windows stores were on NTFS. Both Linux stores were in the same private directory on the WSL2 Ubuntu 24.04 ext4 filesystem, verified with findmnt and the .NET runtime. The Linux kernel was 6.6.87.2-microsoft-standard-WSL2.

The harness executed `SHOW wal_sync_method;` before and after the main write cases. An explicit override had to match both times. PostgreSQL also had fsync, synchronous_commit and full_page_writes enabled. The harness checked pg_stat_ssl at both points and verified all four pooled sessions after the main cases. The later lease experiment used the same running servers. Each provider passed nine SQL samples, ownership and fencing checks, 20 two-client lease races, rollback, cleanup, execution counter readback and graph checks in every trial.

Each case had 12 warm-ups per provider and trial. Single-key lease renewal and lookup plus tracked save had 100 timed operations each. Four writers updated 240 counters in total across four separate keys. The two additional lease tests performed 240 operations each across the same four keys, first serially and then with one writer per key. All four leases had the expected owner and fencing value after each phase. Timings include client and EF work. This series omitted the timed reads and query-builder cases from the [prior full benchmark](automation-perf.md). Use the new default runs for direct comparison.

## Interpreting durability

The [PostgreSQL 16 reliability guide](https://www.postgresql.org/docs/16/wal-reliability.html) identifies the Windows `open_datasync` cache caveat and lists `fsync_writethrough` among its alternatives. The [WAL configuration reference](https://www.postgresql.org/docs/16/runtime-config-wal.html#GUC-WAL-SYNC-METHOD) describes the platform defaults. PostgreSQL 16.16's [Windows write-through code](https://github.com/postgres/postgres/blob/REL_16_16/src/backend/storage/file/fd.c#L409-L426) calls [_commit](https://learn.microsoft.com/en-us/cpp/c-runtime-library/reference/commit). [PulseDB](../src/storage.rs) retains `sync_all` on the primary WAL. Rust's [Windows implementation](https://github.com/rust-lang/rust/blob/1.100.1/library/std/src/sys/fs/windows.rs#L362-L370) calls `FlushFileBuffers`. Its [Linux implementation](https://github.com/rust-lang/rust/blob/1.100.1/library/std/src/sys/fs/unix.rs#L1182-L1208) uses `fsync`.

These are comparisons of configured sync requests. No power was cut and drive cache policy was neither changed nor independently verified. An OS flush cannot establish how every storage layer handles loss of power. [WSL2 uses a virtual disk](https://learn.microsoft.com/en-us/windows/wsl/disk-space), so its timings also include the Windows host storage stack. They should not be extrapolated to a native Linux deployment.

# S2G Automation with reserved Linux WAL space and fdatasync

**Keep the feature off by default.** The new Linux path preserved compatibility in the tests below, but single-writer renewal latency was effectively unchanged. Four counter writers completed 16.8% fewer operations per second than the original binary. Concurrent lease renewals improved by 1.6%. These results do not justify enabling the change in production.

To reproduce the experimental build on Linux, run `cargo build --locked --release --bin pulsedb --features linux-wal-reserve`. Use the resulting executable with the [write-only harness](../drivers/dotnet/Automation/README.md#wal-durability-comparison). To return to the default path, omit the feature. Both use the same WAL format.

## Matched Linux comparison

The original binary and the experimental path ran back to back with PostgreSQL set to its default in each trial. The sync columns are the median of each trial's average PulseDB sync time per flush in milliseconds. A negative change in latency is better. A positive change in throughput is better.

| Case | Original p50 | New p50 | Change | Original ops/s | New ops/s | Change | Original sync | New sync |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.051 | 7.067 | +0.2% | 139.8 | 138.7 | -0.8% | 5.655 | 5.699 |
| Tracked save with lookup | 7.367 | 7.544 | +2.4% | 130.4 | 128.4 | -1.5% | 5.767 | 5.762 |
| Four counter writers | 7.167 | 8.494 | +18.5% | 419.1 | 348.6 | -16.8% | 5.643 | 6.156 |
| Four leases, serial | 6.488 | 6.626 | +2.1% | 151.9 | 147.7 | -2.8% | 5.483 | 5.685 |
| Four leases, concurrent | 6.876 | 6.673 | -3.0% | 547.8 | 556.6 | +1.6% | 5.678 | 5.551 |

Single lease renewals still required one sync each. The experimental build spent a median of 5.70 ms per flush across trials, already more than PostgreSQL's entire 4.46 ms median operation. With PostgreSQL using its default, PulseDB achieved 50% of PostgreSQL's update throughput and 79% of its concurrent renewal throughput.

The counter difference was consistent in direction across the four matched runs. The first experimental run included unusually slow syncs. It spent 2.107 s across 77 flushes, with a 100.346 ms p99. All trials are included.

| Pair | Original updates/s | New updates/s | Original p99 | New p99 | Original sync | New sync |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 343.3 | 108.0 | 20.790 | 100.346 | 5.828 | 27.359 |
| 2 | 417.0 | 396.5 | 17.094 | 18.406 | 5.618 | 5.806 |
| 3 | 421.3 | 337.1 | 18.585 | 17.858 | 5.668 | 6.165 |
| 4 | 433.5 | 360.0 | 14.480 | 31.293 | 5.591 | 6.148 |

There was also substantial run-to-run variation. The same experimental binary reached 480.5 updates/s in the separate PostgreSQL `fsync` series. The engines perform their timed operations separately. Changing PostgreSQL's sync setting does not alter PulseDB's code. These four pairs cannot assign a causal slowdown to either allocation or the sync call alone.

## Method

The [harness and workload](../drivers/dotnet/Automation/README.md#wal-durability-comparison) match the [previous WAL results](automation-wal.md). All runs used the same .NET 10.0.16 assembly linked to S2G at `47b7306`, a fresh pair of local servers, PostgreSQL 16.16, verified TLS, four connections per provider and adaptive commit enabled. Each fixture had 1,000 workflows and 1,000 executions. Each case had 12 warm-ups, then 100 renewals or tracked saves, or 240 operations for each of the other three cases. Client and EF time are included. Each cell below is the median of four per-run results. Latencies are milliseconds. Rates combine all writers. Each p99 is based on a small sample.

Each platform had four pairs with provider order alternating. The default method ran first in pairs 1 and 4. We checked `SHOW wal_sync_method`, `fsync`, `synchronous_commit`, `full_page_writes` and TLS. Windows used NTFS. Linux used Ubuntu 24.04 in WSL2 with both stores on ext4 under the same temporary directory. Windows and Linux timing runs were separate.

To measure the effect of the engine change, four extra runs used the original Linux binary at `af1ed24` with PostgreSQL's default `fdatasync`. Each ran adjacent to its corresponding new-binary default run, with the original first in pairs 2 and 4. These controls are reported separately. The [case summaries](automation-wal-space.jsonl) distinguish the binaries by `engine`. Each of the 20 trials contributes five cases per provider.

### WSL2 ext4, PostgreSQL default fdatasync

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.067 | 4.458 | 7.750 | 5.287 | 9.676 | 7.118 | 138.7 | 219.5 |
| Tracked save with lookup | 7.544 | 4.839 | 8.751 | 5.672 | 10.984 | 8.293 | 128.4 | 201.1 |
| Four counter writers | 8.494 | 5.569 | 16.486 | 5.953 | 24.849 | 6.756 | 348.6 | 693.5 |
| Four leases, serial | 6.626 | 3.752 | 7.351 | 4.495 | 10.550 | 5.839 | 147.7 | 259.1 |
| Four leases, concurrent | 6.673 | 5.462 | 8.634 | 6.069 | 13.512 | 8.352 | 556.6 | 702.4 |

### WSL2 ext4, PostgreSQL fsync control

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 6.860 | 7.210 | 7.710 | 8.537 | 11.528 | 13.312 | 139.4 | 133.1 |
| Tracked save with lookup | 7.202 | 7.776 | 7.986 | 8.841 | 11.421 | 13.887 | 135.2 | 125.4 |
| Four counter writers | 6.762 | 11.170 | 13.451 | 15.290 | 15.886 | 17.404 | 480.5 | 344.9 |
| Four leases, serial | 6.480 | 6.642 | 7.328 | 7.455 | 9.495 | 10.594 | 150.6 | 148.1 |
| Four leases, concurrent | 6.831 | 10.808 | 8.297 | 11.915 | 12.994 | 18.350 | 563.5 | 373.3 |

### Original Linux binary, PostgreSQL default fdatasync

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 7.051 | 4.027 | 7.780 | 4.500 | 8.415 | 6.833 | 139.8 | 243.1 |
| Tracked save with lookup | 7.367 | 4.437 | 9.321 | 5.010 | 12.494 | 6.236 | 130.4 | 223.0 |
| Four counter writers | 7.167 | 5.575 | 13.950 | 6.053 | 17.840 | 7.985 | 419.1 | 690.6 |
| Four leases, serial | 6.488 | 3.634 | 7.149 | 4.145 | 9.302 | 4.956 | 151.9 | 272.6 |
| Four leases, concurrent | 6.876 | 5.621 | 9.534 | 6.465 | 13.052 | 9.647 | 547.8 | 690.0 |

### Windows NTFS, PostgreSQL default open_datasync

The Linux change has no effect on Windows. The ordinary Windows server ran these controls. PostgreSQL led with its default. Under `fsync_writethrough`, PulseDB achieved 54% higher update throughput but its counter p99 was 17.72 ms versus 10.88 ms for PostgreSQL.

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.498 | 0.975 | 4.071 | 1.675 | 4.245 | 2.818 | 281.6 | 817.9 |
| Tracked save with lookup | 3.785 | 1.635 | 4.601 | 2.253 | 5.527 | 2.473 | 256.9 | 578.0 |
| Four counter writers | 3.703 | 0.968 | 4.993 | 1.764 | 11.373 | 2.595 | 894.6 | 1342.3 |
| Four leases, serial | 3.496 | 0.851 | 4.061 | 1.423 | 5.392 | 2.174 | 280.9 | 1049.3 |
| Four leases, concurrent | 3.864 | 0.992 | 6.140 | 2.084 | 8.196 | 3.206 | 953.5 | 3470.3 |

### Windows NTFS, PostgreSQL fsync_writethrough

| Write case | Pulse p50 | PG p50 | Pulse p95 | PG p95 | Pulse p99 | PG p99 | Pulse ops/s | PG ops/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lease renewal | 3.756 | 4.075 | 4.611 | 4.915 | 5.172 | 7.128 | 263.2 | 235.1 |
| Tracked save with lookup | 3.977 | 4.220 | 4.550 | 5.053 | 5.010 | 6.231 | 249.9 | 230.1 |
| Four counter writers | 3.775 | 5.345 | 7.096 | 7.346 | 17.721 | 10.877 | 800.1 | 520.1 |
| Four leases, serial | 3.737 | 3.936 | 6.075 | 6.851 | 11.145 | 9.529 | 247.7 | 229.7 |
| Four leases, concurrent | 3.816 | 5.410 | 5.678 | 11.656 | 8.751 | 16.886 | 898.0 | 613.6 |

## Compatibility and failure testing

The experimental Linux build uses `fallocate(KEEP_SIZE)` in 256 KiB units and `fdatasync` for direct and grouped WAL appends. The [allocation and recovery contract](../docs/pc17.md#linux-wal-allocation-and-sync) explains fallback behavior and which full barriers remain. The existing TX01 frame encoding, reader, manifest and PC17 ceiling are unchanged. The operating system reserves zero-initialized blocks out of view. We cannot use the [fixed-length overwrite probe](automation-wal.md#how-file-growth-affects-sync-cost) directly because a visible zero suffix would be an invalid frame header to existing readers. The new path still extends the logical file on every append.

- A fresh ext4 store allocated 262,144 bytes and exposed 368 bytes ending in `DONE`. The reader built from `92a936d` accepted it. The [format test](../tests/format_contract.rs) also checks the historical reader after a fresh append to each pinned fixture, before checkpointing.
- The release suites passed on Linux (326 passed, 11 ignored) and Windows (325 passed, 9 ignored). The Windows run was repeated outside the sandbox after a permission error in the hard-link test. Both runs included the 98-case PC17 writeback matrix. Linux Clippy passed with decoder checks enabled. New tests cover allocation boundaries, error handling, exact frame bytes, partial writes, repair, re-append and rotation.
- [LazyFS](../scripts/lazyfs.py) passed the four fixed cache-loss cases. The additional 48 concurrent crashes with seed 1701 included 13 write faults, 21 sync faults and 14 torn writes. Of those, 34 ended at a frame boundary, five had incomplete tails and nine had corrupt frames. The corrupt images were rejected without modification. The test only checks their complete prefixes on separate copies. These are not automatic recoveries.
- [QEMU ext4 replay](../scripts/ext4-replay.py) passed before the manifest rename, just after the rename and after the publication barrier. The replay of the preceding flush also passed. The first two images had two active markers and one pending marker. The third had three active markers and no pending marker. The preceding flush restored the first state.

The tests cover simulated crashes and guest filesystem behavior. They cannot establish controller behavior under physical power loss. WSL2 uses a [virtual disk](https://learn.microsoft.com/en-us/windows/wsl/disk-space), so use a separate native Linux run before projecting deployment performance.

### Final feature verification

After making the Linux path opt-in, the default binary passed `cargo check`. The feature build passed 108 library tests and both format tests, with four ignored tests in total. Clippy passed for the combined decoder and WAL features. The allocation check again found 368 visible bytes in 262,144 allocated bytes, and the historical reader passed. Both crash runners were repeated with `--linux-wal-reserve`. All four fixed cases and all four guest replay checks passed again. The same 48 random fault choices yielded 34 frame boundaries, seven incomplete tails and seven rejected corrupt images. Thread scheduling can change outcomes even with the same seed.

## Build identification

The matched baseline was the archived release executable from `af1ed24`. Timings used the new Linux path before it was placed behind the Cargo feature. The change to make it opt-in left the measured allocation, append and sync logic intact. The Linux benchmark binary and Windows control both came from the release test builds. All timings used the same managed assembly.

| Timed artifact | SHA-256 |
|---|---|
| Automation.dll | `c8beeedbab611c9d44c067dd90b440d59fff7048f28728bd8272d1382c9f3258` |
| Linux prior | `b030cd023c4e17323ef9d94d88847426d34924dd732a10cdbf707b50937858f4` |
| Linux experiment | `c5c5dfc12c7b4a6d0fb28263cc43413f12c9751fc0c1dcc2b0a2cea20493d46b` |
| Windows control | `1e48b4cde42d05af9331375c3e8b3913363de40cc938df2b47175b77dda4dc02` |

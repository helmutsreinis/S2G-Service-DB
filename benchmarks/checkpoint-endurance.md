# Checkpoint endurance under concurrent writes

Compared with 7d05fd5, Windows update p95 fell 11% on standard storage and 13% on adaptive storage. Windows standard lock p95 fell 8.5%, but adaptive rose 5.2%. Ubuntu adaptive lock p95 fell 9.2% while its checkpoint p95 rose 2.9%. Ubuntu standard checkpoint p95 was within 2% of the baseline. The runs show substantial variability. Rare stalls remain on both platforms.

Trial A overlapped private segment and manifest syncs, then overlapped initial continuation and directory syncs. On Windows it also cleared the temporary attribute before the private sync and overlapped both post-move flushes. We kept the Windows changes. Ubuntu trial A had higher continuation sync times and worse checkpoint p95. Trial B serialized both pairs on Ubuntu. The final Ubuntu code retains baseline ordering with separate timings, overlapping the private syncs and syncing the initial continuation before its directory. These tests do not establish that the final Linux sync path is faster than the original.

Each row reports the median of three trials using nearest-rank percentiles within each trial. The maximum spans all three. Times are milliseconds except wall seconds and read microseconds.

| Platform | Layout | Version | Wall s | Checkpoint p95 | Checkpoint p99 | Lock p95 | Update p95 | Update p99 | Read p95 µs | Worst checkpoint |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Windows | standard | 7d05fd5 | 17.40 | 65.384 | 86.251 | 16.649 | 14.513 | 18.326 | 15 | 327.806 |
| Windows | standard | trial A | 17.16 | 62.727 | 72.716 | 14.651 | 12.650 | 15.826 | 15 | 247.165 |
| Windows | standard | final | 17.56 | 64.286 | 89.180 | 15.227 | 12.853 | 18.025 | 14 | 265.362 |
| Windows | adaptive | 7d05fd5 | 18.18 | 64.746 | 92.426 | 16.844 | 15.006 | 21.027 | 15 | 298.522 |
| Windows | adaptive | trial A | 17.70 | 60.927 | 85.447 | 17.150 | 13.167 | 18.673 | 15 | 240.489 |
| Windows | adaptive | final | 18.10 | 62.602 | 74.494 | 17.724 | 13.027 | 21.127 | 14 | 384.373 |
| Ubuntu | standard | 7d05fd5 | 25.96 | 63.736 | 73.825 | 12.456 | 16.789 | 19.953 | 11 | 98.716 |
| Ubuntu | standard | trial A | 28.79 | 83.213 | 93.693 | 18.995 | 17.261 | 26.096 | 12 | 445.531 |
| Ubuntu | standard | trial B | 25.94 | 65.495 | 73.829 | 12.043 | 16.446 | 18.293 | 11 | 92.514 |
| Ubuntu | standard | final | 25.58 | 63.045 | 75.145 | 12.365 | 16.512 | 19.585 | 11 | 298.289 |
| Ubuntu | adaptive | 7d05fd5 | 25.88 | 57.886 | 68.068 | 13.314 | 17.552 | 19.232 | 12 | 74.053 |
| Ubuntu | adaptive | trial A | 26.04 | 68.002 | 78.715 | 12.770 | 16.623 | 18.886 | 11 | 284.726 |
| Ubuntu | adaptive | trial B | 26.35 | 65.446 | 75.012 | 13.104 | 16.762 | 19.738 | 11 | 105.838 |
| Ubuntu | adaptive | final | 24.21 | 59.557 | 74.022 | 12.093 | 16.425 | 18.042 | 11 | 82.639 |

## Sync breakdown

Pooled p95 in milliseconds across the 768 checkpoints per configuration. Timings can overlap and should not be added.

| Platform | Layout | Version | Continuation | Publish | Move | Post-move flush | Final directory | Initial WAL | Initial directory | Locked tail |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Windows | standard | 7d05fd5 | 16.723 | 12.377 | — | — | — | — | — | — |
| Windows | standard | trial A | 13.802 | 11.825 | 2.719 | 9.554 | 3.251 | 9.539 | 9.532 | 4.827 |
| Windows | standard | final | 14.767 | 11.455 | 2.652 | 8.689 | 3.449 | 10.351 | 9.704 | 4.847 |
| Windows | adaptive | 7d05fd5 | 19.330 | 13.094 | — | — | — | — | — | — |
| Windows | adaptive | trial A | 14.935 | 12.578 | 2.906 | 9.475 | 3.503 | 9.632 | 8.624 | 4.917 |
| Windows | adaptive | final | 14.394 | 12.772 | 2.794 | 9.646 | 3.348 | 9.649 | 9.080 | 4.897 |
| Ubuntu | standard | 7d05fd5 | 21.417 | 6.441 | — | — | — | — | — | — |
| Ubuntu | standard | trial A | 31.716 | 10.639 | 0.099 | 0.000 | 10.554 | 21.242 | 10.578 | 10.466 |
| Ubuntu | standard | trial B | 15.605 | 6.099 | 0.083 | 0.000 | 5.981 | 7.529 | 0.047 | 6.070 |
| Ubuntu | standard | final | 21.291 | 6.269 | 0.085 | 0.000 | 6.117 | 10.702 | 5.120 | 6.049 |
| Ubuntu | adaptive | 7d05fd5 | 15.749 | 6.537 | — | — | — | — | — | — |
| Ubuntu | adaptive | trial A | 22.060 | 6.535 | 0.094 | 0.000 | 6.380 | 14.033 | 7.507 | 7.058 |
| Ubuntu | adaptive | trial B | 14.228 | 6.559 | 0.095 | 0.000 | 6.433 | 7.171 | 0.047 | 6.570 |
| Ubuntu | adaptive | final | 13.357 | 6.012 | 0.087 | 0.000 | 5.889 | 6.422 | 0.042 | 5.981 |

The slowest final Windows publication took 107.5 ms, including 47.0 ms moving the manifest and 60.0 ms flushing the file. The overlapping directory flush took 41.9 ms. That checkpoint held the writer lock for 145.6 ms. The longest final Windows checkpoint instead took 384.4 ms on adaptive storage, with 166.6 ms through staging, 90.7 ms in continuation sync and 70.0 ms in publication. The 298.3 ms Ubuntu standard outlier included 120.4 ms of continuation sync. These measurements locate delays in the engine but do not identify their underlying device or scheduler cause.

## Compaction and recovery

The 305 passing release tests per platform include a 65,758-row fixture with a single pack shared across partitions. Automatic maintenance moved members from the first partition while a distant row still needed the source. It checked the surviving reference, a pinned snapshot, cleanup after consolidation and release, and reopened data. This tests correctness independently from the timed workload. A partition's unused bytes are not guaranteed disk savings.

## Reproduce

Use the same [harness](../tests/concurrent_storage.rs) on both revisions. Copy this revision's test into the baseline checkout before building it. The environment variable accepts even round counts from 2 through 832. The default remains 32. On Windows PowerShell use `$env:PULSE_BENCH_ROUNDS="256"` before the Cargo command.

```sh
export PULSE_BENCH_ROUNDS=256
cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

This extends the [concurrent workload](concurrent-checkpoints.md) eightfold per trial. Each trial starts a fresh local store with 48 rows and 8 KiB bodies. Each round commits a primer, releases a checkpoint, two writers and two readers at a barrier and joins them before the next primer. Each writer updates 12 keys and replaces one body. Each reader makes 256 projected reads with a 1 ms pause every 16 reads. Full trial wall time includes primers and worker setup. Timed updates exclude primers. Reopen, integrity checks and validation of every final body and counter are outside the timer.

Across 42 trials this covers 10,752 checkpoints, 258,048 timed updates and 5,505,024 projected reads. Trials rotate layout order over three repeats. This exercises repeated contention with frequent checkpoints on a small working set. Multi-hour soak and large-table throughput tests remain open. Automatic compaction is exercised separately in the regression suite.

Windows x64 and Ubuntu 24.04 x64 under WSL share a workstation. Release builds used local temporary stores and warm OS caches. Timed runs were sequential. The baseline ran Windows then Ubuntu. Trial A ran Ubuntu then Windows. Trial B changed Linux only and ran on Ubuntu. The final build ran Ubuntu then Windows. Release tests ran between builds. Neither OS had an exclusive physical disk. The tests cover simulated failures and process exits. Physical power loss remains untested.

[Raw trial records](checkpoint-endurance.jsonl) include phases_us arrays in checkpoint order. The columns in microseconds are total, through staging, private file sync, continuation sync, publication, manifest move, post-move file flush, manifest directory sync, initial WAL sync, initial directory sync, locked tail sync and cumulative writer lock hold. Missing baseline counters are null. The Windows-only post-move file flush is zero on Ubuntu. The two initial barriers overlap on Windows and in Ubuntu trial A. Windows post-move flushes overlap in trial A and the final build. Lock hold excludes time waiting for the lock.

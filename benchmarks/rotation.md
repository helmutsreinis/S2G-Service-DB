# Automatic checkpoint rotation, reclamation and audit export

After eleven checkpoints, **automatic reclamation reduced median database file size by 55% on Windows and 56% on Linux under WSL**, compared with automatic rotation alone. Each run recovered all 4,224 rows. Each of the six archive trials also verified 356 consecutive decisions, totaling about 120 KiB per trial outside the store.

The space savings came with a longer interval between bursts. The driver deliberately waits for each checkpoint. With reclamation enabled, the server can spend a turn on cleanup before rotating again. Median elapsed time increased from 3.25 to 6.40 seconds on Windows and from 3.11 to 6.06 seconds on Linux. Avoid using those elapsed times to estimate continuous write throughput.

## Windows x64

| Setting | Active rows/s | p50 ms | p95 ms | p99 ms | Elapsed s | Store MiB | Reclaimed MiB | Check ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2226398 manual | 3,082 | 3.75 | 4.77 | 5.97 | 1.87 | 16.24 | 0.00 | 75.0 |
| Current manual | 3,160 | 3.63 | 5.04 | 6.06 | 1.84 | 16.24 | 0.00 | 78.8 |
| Rotate | 3,290 | 3.51 | 4.52 | 5.83 | 3.25 | 16.24 | 0.00 | 71.9 |
| Reclaim | 2,926 | 3.95 | 5.43 | 7.58 | 6.40 | 7.28 | 8.97 | 85.3 |
| Archive | 3,125 | 3.54 | 5.11 | 6.36 | 6.39 | 7.28 | 8.98 | 74.8 |

## Ubuntu 24.04 under WSL

| Setting | Active rows/s | p50 ms | p95 ms | p99 ms | Elapsed s | Store MiB | Reclaimed MiB | Check ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2226398 manual | 1,539 | 7.61 | 9.58 | 11.55 | 3.16 | 16.24 | 0.00 | 69.3 |
| Current manual | 1,572 | 7.35 | 9.28 | 11.10 | 3.10 | 16.24 | 0.00 | 67.9 |
| Rotate | 1,578 | 7.43 | 8.84 | 11.03 | 3.11 | 16.42 | 0.00 | 66.7 |
| Reclaim | 1,545 | 7.53 | 8.84 | 13.21 | 6.06 | 7.23 | 9.10 | 65.3 |
| Archive | 1,470 | 7.62 | 12.30 | 15.14 | 6.15 | 7.21 | 9.12 | 64.4 |

On Windows the second archive run reached 44.32 ms p95, compared with about 5.1 ms in the other two. Linux's first reclamation run reached 47.44 ms p95, compared with 8.69 and 8.84 ms. All runs are included. The measurements do not identify the cause of the stalls. Three trials are insufficient to establish a consistent throughput change from export. Longer tests with separate timing for verification, archive publication and foreground I/O would help isolate the delays.

## Method

The [driver](rotation.mjs) uses a loopback HTTP administrator session with tenant protection on the target table. Each fresh store receives 11 bursts of 32 sequential `insert_many` requests. Each request carries 12 records with a 1 KiB text field, for **4,224 committed rows per trial**. Each burst waits for its checkpoint boundary. Eleven checkpoints include the consolidation after the maximum incremental depth and give retirement a chance to release earlier dependencies.

- **Manual** requests a checkpoint after each burst and leaves the old files in place. The previous binary comes from commit `2226398`.
- **Rotate** uses a 320 KiB WAL trigger. The driver polls for the cut every 10 ms after a burst. The server polls independently at 250 ms intervals.
- **Reclaim** adds automatic generation cleanup. Each run must retire nine roots and finish with two active manifests.
- **Archive** also enables continuous JSONL export. The driver waits for the queue to drain and verifies the stream identifier, positions and total protected insert count.

Each table reports the median of three fresh stores per setting. Active rows/s divides rows by time spent awaiting insert requests. Percentiles use nearest ranks on those requests. Elapsed time includes burst barriers, status polling and final cleanup or export catch-up. A trigger can fire during a burst, so the exact checkpoint cuts may vary. Each process drains before measuring file lengths. Store MiB includes all remaining database files and excludes the separate archive. Reclaimed MiB counts bytes the engine reports removed during the run. Check ms includes starting a new process, administrator authentication and verifying the recovered row count.

The Windows x64 and Ubuntu 24.04 WSL builds used Rust 1.100.1 in release mode on the [same development host](README.md). Each mode ran separately with no deliberate cache flush. WSL uses its Linux temporary directory. Filesystem behavior, host caching, short samples, the sequential client and the artificial inter-burst waits limit generalization. These runs do not measure saturation, large blob sweeps, power loss or a remote archive service.

## Reproduce

Use Node.js 22 and build each revision with the console enabled. Supply paths to the previous and current binaries. The driver creates and removes its own synthetic stores. The [raw observations](rotation.jsonl) add a build label to each JSON line.

```sh
node benchmarks/rotation.mjs "$previous" manual
node benchmarks/rotation.mjs "$current" manual
node benchmarks/rotation.mjs "$current" rotate
node benchmarks/rotation.mjs "$current" reclaim
node benchmarks/rotation.mjs "$current" archive
```

See [automatic maintenance](../docs/operations.md#automatic-maintenance), [archive configuration and limitations](../docs/security.md#external-audit-export) and [failure and recovery tests](../docs/verification.md#rotation-and-external-export-checks).

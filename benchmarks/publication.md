# File publication and recovery

Measured on 19 December 2026. The [driver](publication.mjs) compares [469e83b](https://github.com/helmutsreinis/S2G-Service-DB/commit/469e83b0fee646d9c4365a9cf28bd45833dc6b30) with the storage changes in this revision. Each of the twelve trials reopened the store and verified all 100 rows, including the complete external values.

## Local HTTP measurements

Each trial uses a new private store, an authenticated loopback client and one outstanding request at a time. Every row has an integer primary key, a unique text label and a distinct 40 KiB ASCII string. Four inserts and a checkpoint warm up the store. Timing covers 96 further autocommit inserts and one checkpoint after each eight inserts. The driver then alternates 32 table counts with 32 unique-label lookups and checks the results.

The table reports the median of three runs for each metric. Latencies are milliseconds per request, including client and transport time. Each run uses nearest-rank percentiles. Insert throughput divides 96 by the median total time spent in insert requests, excluding the separate checkpoint requests. Raw totals, timings and verification counts are available for [Windows](publication-windows.jsonl) and [Linux](publication-wsl.jsonl).

| Platform | Build | Inserts/s | Insert p50 | Insert p95 | Checkpoint p50 | Checkpoint p95 | Count p50 | Lookup p50 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 469e83b | 85.5 | 10.772 | 16.271 | 28.994 | 33.055 | 0.937 | 0.727 |
| Windows | Updated | 59.0 | 16.123 | 23.130 | 35.836 | 53.643 | 0.815 | 0.563 |
| Linux | 469e83b | 45.3 | 21.654 | 27.527 | 27.673 | 33.781 | 0.872 | 0.714 |
| Linux | Updated | 46.0 | 21.418 | 28.172 | 28.031 | 33.735 | 1.013 | 0.912 |

The median Windows insert rate fell 31% for these single-row external writes. The old Windows implementation counted directory barriers without issuing a flush. The updated server requested a write-through move and flushed the renamed file and containing directory. The median of the per-run average directory waits was 3.02 ms across 96 calls per trial. This counter excludes file flushes and WAL time. The second Windows run took 5.78 seconds for inserts alone, compared with 1.63 and 1.52 seconds in the other two. Its insert p95 reached 154.683 ms. The cause of the variation is unresolved.

Linux already synced the directory. Its median average directory wait changed from 6.25 to 6.09 ms, with similar insert and checkpoint timings. Count and lookup timings varied in opposite directions between platforms. Such small samples cannot establish a read performance trend.

## Concurrent writes and recovery

The [native TLS run](publication-tls.jsonl) used four writers, 100 updates per writer, 10,000 rows, 256-byte payloads, two indexes, one pinned reader and a checkpoint during writes. The group limit was 32 with no deliberate wait. Both platforms committed and recovered all 400 updates with zero conflicts or errors. At 250 offered updates/s, Windows completed 241.71/s and Linux completed 173.16/s. Other verification jobs ran during this exercise, so use it to check concurrent recovery. The [compatibility test](../tests/publication-compat.mjs) separately checks both releases against the same checkpoint, WAL, reclaimed store, backup and restore.

## Environment and reproduction

Windows x64 build 26300 on NTFS used Node 22.15.1. Ubuntu 24.04 x86-64 on WSL2 used ext4 and Node 22.22.2. The two environments share a Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Both releases used Rust 1.100.1, the system allocator, networking and the bundled UI. The HTTP runs used one platform at a time. The driver leaves OS caches in place between trials. These short measurements cannot establish sustained capacity or physical power-loss safety. See the [durability assumptions](../docs/architecture.md#publication-and-directory-durability).

Build the [release](../README.md) with its UI assets. From the repository root, run the driver once for each executable. Run the TLS driver from the matching release directory. Append `.exe` to native binary paths on Windows.

```sh
node benchmarks/publication.mjs previous/pulsedb
node benchmarks/publication.mjs target/release/pulsedb
node tests/publication-compat.mjs previous/pulsedb target/release/pulsedb
cd target/release
./pulsedb-bench 10000 100 4 100 256 32 0 1 0 250 1 1
```

# Cleanup under load and sparse directory memory

Median cleanup time fell **59%** with scheduled reads and updates. Median scheduled p99 over the entire run fell from 8.77 to 7.61 ms. The slowest request during a cleanup was longer in one new trial. Sparse directories used **79% fewer accounted bytes** for repetitive wide keys and **17% fewer** for varied keys. Repetitive-key index creation took 7% longer.

## Scheduled reads and updates

Each row links to three raw trials. Values are medians, except for the final column, which shows the slowest individual scheduled request whose target time landed inside a cleanup. Timing is in milliseconds.

| Mode | Cleanup | Scheduled p50 | p95 | p99 | Service p99 | Slowest during cleanup |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Previous release](sweep-load-before.jsonl) | 146.17 | 0.83 | 6.68 | 8.77 | 8.66 | 11.15 |
| [Batched cleanup](sweep-load-after.jsonl) | 59.40 | 0.41 | 6.45 | 7.61 | 7.50 | 14.61 |
| [With external values](sweep-blobs.jsonl) | 65.14 | 0.57 | 6.53 | 8.06 | 7.99 | 10.16 |
| [With external values, 128 MiB/s target](sweep-paced.jsonl) | 324.20 | 0.65 | 6.18 | 8.55 | 8.22 | 9.48 |

The [driver](../examples/cleanup_load.rs) creates 2,048 rows with 8 KiB bodies in batches of 128, caps change history at 64 events, checkpoints and rotates 12 times. Each store has a 1 MiB page cache and 2 MiB recent-body budget. There is no secondary index. One worker schedules 150 primary-key reads and 50 updates at 5 ms intervals. It keeps the original schedule when a request runs late. Cleanup starts about 50 ms into the schedule on a separate thread. Each trial reopens the store, verifies integrity and checks all 50 updated keys.

All trials completed 200 requests at approximately 201 ops/s. The last request is scheduled at 995 ms. The percentile ranks use all 200 samples. Scheduled latency includes dispatch delay. Service latency starts when the worker actually begins the operation. Only 10–12 requests per trial were scheduled during the faster generation-only cleanup, versus 28–29 previously. With short runs and different overlap counts, the tail results are descriptive. No sustained latency guarantee follows from these samples.

The generation-only runs removed exactly 17,832,700 bytes in both versions. Cleanup formerly repeated shared segment hashing and requested a directory sync per removed pair. The new pass verified 34,934,279 bytes, skipped one shared segment check and requested three directory barriers for ten removed generations. It retired 11 active manifests and retained one older dependency. Verified byte counts include segment hashes and WAL checks. They exclude catalog rereads and filesystem metadata.

### External payloads

The last two modes add 48 distinct 100 KiB strings before the first checkpoint and replace 24 with inline values before the second. Both modes verified 38,717,982 bytes. Each reclaimed **2,457,648 bytes** from 24 unreferenced files, including JSON string delimiters. All 24 live values passed verification after restart. The two payload modes use the current build only.

Pacing added a median 254.69 ms of deliberate delay. It spreads checksum reads over time and keeps the checkpoint guard longer. The unpaced blob trials included a 15.93 ms scheduled p99 outlier. The data do not establish that pacing improves foreground latency.

### Pinned reader

The unchanged [snapshot fixture](../examples/storage_limits.rs) holds an old transaction during the first pass and runs a second reader in a closed loop. It has a 2 MiB metadata budget and 8 MiB temporary budget. The first pass preserves the old row and the second releases its files. The process verifies the latest row and all 2,048 records after reopening.

| Metric | [Before](sweep-gc-before.jsonl) | [After](sweep-gc-after.jsonl) |
| --- | ---: | ---: |
| Median first pass, ms | 73.84 | 22.06 |
| Median second pass, ms | 26.91 | 24.24 |
| Largest observed read across all three runs, ms | 0.59 | 0.90 |
| Bytes removed while pinned | 818,614 | 818,614 |
| Additional bytes after release | 3,315,187 | 3,315,187 |

## Sparse directories

The [index driver](../examples/index_build.rs) runs CREATE INDEX in a fresh child process and measures reopen with the WAL and optional index cache. It checkpoints and opens again with empty overlays. The latter open isolates the directory charge in `queries[0].pages.metadata.used_bytes`. Both versions charge the descriptor and boundary key. The earlier version reserved 48 bytes per entry for generation names. This version shares those names per layout, stores the lease in the descriptor and conditionally compresses long keys. The new charge excludes the small shared name map. These figures measure the logical budget, not the allocator or total RSS.

| Data and raw trials | Row + index pages | Accounted bytes, before → after | RSS after build, MiB | Peak child RSS through integrity, MiB |
| --- | ---: | ---: | ---: | ---: |
| 65,536 × 528 repetitive [before](sweep-wide-before.jsonl) / [after](sweep-wide-after.jsonl) | 1,096 + 2,115 | 1,556,550 → 332,232 | 8.50 → 7.59 | 29.50 → 28.09 |
| 32,768 × 256 varied [before](sweep-varied-before.jsonl) / [after](sweep-varied-after.jsonl) | 416 + 538 | 268,132 → 222,340 | 6.80 → 6.66 | 27.92 → 27.41 |
| 131,072 × 256 varied, 128 MiB limit [before](sweep-scale-before.jsonl) / [after](sweep-scale-after.jsonl) | 1,660 + 2,149 | 1,070,806 → 887,974 | 8.06 → 7.90 | 29.43 → 28.65 |

| Data | Build ms, before → after | Reopen ms | Checkpoint ms | 4,096 covering probes ms | Probe p99 µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Repetitive | 151.83 → 162.99 | 49.12 → 45.67 | 228.85 → 237.67 | 67.43 → 62.97 | 39.53 → 41.07 |
| Varied | 104.36 → 92.71 | 23.16 → 22.38 | 96.69 → 80.64 | 34.79 → 33.53 | 26.34 → 26.66 |
| Constrained | 407.23 → 391.57 | 88.33 → 83.98 | 897.28 → 866.26 | 67.60 → 65.64 | 37.69 → 37.42 |

The constrained workload has one trial per version. Other rows use medians of three. Compression adds work at build, serialization and key comparison time. One updated wide checkpoint took 1,359 ms and one earlier varied checkpoint took 482 ms. The warm-cache setup and small sample cannot isolate these outliers. All trials checked the three query patterns, 12,288 probes per trial, full row counts and reuse of the optional index run. The durable index format stayed unchanged.

## Native server checks

The standalone releases also ran three trials each over loopback TLS with an empty PATH. A reader held a snapshot while the driver scheduled requests and triggered a checkpoint midway through each trial. The driver terminated the server, reopened the store and checked the updates. All six trials completed without errors or conflicts. This separate check exercises checkpointing and recovery. No cleanup request ran during these trials.

| Platform and raw trials | Workload per trial | Median ops/s | Median scheduled p99, ms | Median checkpoint, ms | Median reopen, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| [Windows](sweep-native-windows.jsonl) | 8 clients, 600 reads and 600 updates, two secondary indexes, 500 requests/s | 498.65 | 18.69 | 66.88 | 23 |
| [Ubuntu on WSL](sweep-native-wsl.jsonl) | 2 clients, 40 updates, no secondary index, 100 requests/s | 100.60 | 18.30 | 51.99 | 1 |

With 40 requests, the Linux p99 is the slowest request. The [native benchmark commands](lookups.md#native-server-checks) include the budgets and client settings for these different workloads.

## Reproduction

The baseline is [f768b15](https://github.com/helmutsreinis/S2G-Service-DB/commit/f768b15a02f1a522336ecdab0b00eb947657f35e). Copy the new `examples/cleanup_load.rs` to a disposable checkout of that version. The embedded series used fresh synthetic stores, the same [development host](README.md), Rust and Cargo 1.100.1, x86_64-unknown-linux-gnu release builds with default features disabled, the system allocator, Ubuntu 24.04 on WSL, ext4 and durable commits. See the [original driver methodology](limits.md#method-and-reproduction) for key generation, cache settings and import cadence. The baseline ran first. OS caches stayed warm. Some developer checks overlapped the index trials. CPU time, physical disk traffic, allocator overhead and instrumentation costs were unmeasured. The embedded tests use no network.

```sh
cargo build --locked --release --no-default-features --example storage_limits --example cleanup_load --example index_build
bin=target/release/examples
"$bin/storage_limits" >/dev/null
for i in 1 2 3
do
    "$bin/storage_limits"
done
"$bin/index_build" 4096 256 0 varied >/dev/null
for i in 1 2 3
do
    "$bin/index_build" 65536 528
done
for i in 1 2 3
do
    "$bin/index_build" 32768 256 0 varied
done
(ulimit -v 131072 && "$bin/index_build" 131072 256 0 varied)
"$bin/cleanup_load" >/dev/null
for i in 1 2 3
do
    "$bin/cleanup_load"
done
```

For the current release also run

```sh
for i in 1 2 3
do
    "$bin/cleanup_load" blobs
done
for i in 1 2 3
do
    "$bin/cleanup_load" blobs paced
done
```

The next experiment should measure repeated blob batches on multi-gigabyte stores. Compare full verification per pass with a validated per-generation reference summary. Measure foreground p99 and total bytes read when several stores share a disk.

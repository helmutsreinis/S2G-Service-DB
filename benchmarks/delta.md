# Incremental WAL verification, directory enumeration and adaptive maintenance

## Cleanup across committed updates

The [cleanup driver](../examples/wal_sweep.rs) issues another durable update between every pair of cleanup calls. Each call applies its batch immediately. After the final batch the driver reopens the store, verifies the rows and live payloads and checks the final tag. It asserts the expected counts of removed and protected files. The reported duration sums only the cleanup calls. It excludes setup, intervening updates, reopen and integrity.

The WAL workload has 256 live external strings and 2,048 inline strings. The directory workload has 2,048 live external strings and no inline strings. The generated strings contain an eight-digit ID followed by 33,000 or 8,192 repeated bytes. Half the external values precede the first checkpoint. A quarter appear in the previous WAL and a quarter in the active WAL. Each log also receives half the inline rows. One rolled-back transaction leaves 16 or 32 additional external files spread across the digest order. Each trial removes just those files. Both workloads use 64-row transactions during setup, 64 retained events, a primary key, no secondary index and 4 MiB each for page and dirty caches.

| Workload and build | Pages | Total ms | First page ms | Remaining pages ms | Verified bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| [WAL · 24c7135](delta-before-wal.jsonl) | 17 | 234.15 | 17.71 | 217.56 | 299,877,941 |
| [WAL · updated](delta-after-wal.jsonl) | 17 | 138.96 | 16.23 | 122.73 | 26,144,688 |
| [Directory · 24c7135](delta-before-directory.jsonl) | 65 | 474.33 | 17.11 | 455.65 | 16,900,566 |
| [Directory · updated](delta-after-directory.jsonl) | 65 | 309.13 | 15.24 | 295.16 | 1,586,633 |

Five trials per build and workload ran under the same 128 MiB process limit.

The WAL workload took **40.7% less time** and verified **91.3% fewer bytes** at the median. One walk visited 279 entries. The next 16 pages reused the sorted names. The verifier checked 50 frames across both logs, reused 32 prefixes and avoided 273,733,253 bytes of repeated log reads.

The directory workload took **34.8% less time** and verified **90.6% fewer bytes** at the median. One walk visited 2,087 entries. The next 64 pages reused the sorted names. The verifier checked 80 frames across both logs, reused 128 prefixes and avoided 15,313,933 bytes of repeated log reads.

The updated executable took longer in two of the five pairs for each workload. The slowest updated runs took 483.63 ms and 1,708.70 ms, respectively. Their slowest single pages took 92.92 and 176.36 ms. Both outliers are included. Shared host load and file flushes can affect elapsed time. The logical byte counts were identical across all five trials of each build and workload.

Both versions reuse the same immutable segments. The baseline verifies the full captured lengths of both WALs and calls the directory iterator once per page in these two-root fixtures. It has no separate WAL or directory counters. The new driver reports counts from the engine when available. `verified_bytes` is logical checksum traffic, including candidate hashes. The OS may satisfy the reads from cache. Timings combine WAL reuse and directory lookahead. Neither workload isolates a single change. Per-page durations include directory barriers on pages that remove files. The trial does not measure isolated sync time or any extra commit overhead from watching an active log.

## Adaptive maintenance

[Three stores](../examples/shared_disk.rs) share a filesystem. Each has 4,096 rows of 8 KiB plus a primary key and 64 retained events. Each uses a 1 MiB page cache and a 2 MiB dirty cache. One writer per store issues 150 durable updates. After 50 ms a second session starts a full checkpoint followed by reclamation of seven older generations. The benchmark reopens all three stores, checks row counts and verifies all 450 updates. These are embedded calls.

Independent stores start maintenance together. Shared admission uses a single OS lock and a 20 s wait limit per job. Adaptive pacing uses a local 5 ms write target. Hybrid enables both settings. A store's scheduler cannot see neighboring queues. Its measurements stop when that store's maintenance ends. The pause column sums time across all three stores and can include overlapping pauses. Wall time runs from the scheduled maintenance start to the last store finishing, including waits.

| Offered/s | Policy | Achieved/s | Scheduled p50 / p95 / p99 ms | Service p99 ms | Wall ms | Pause ms |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 150 | [independent](delta-independent-20.jsonl) | 150.72 | 5.81 / 185.21 / 230.02 | 61.47 | 726.46 | 0.00 |
| 150 | [adaptive](delta-adaptive-20.jsonl) | 150.68 | 5.92 / 182.27 / 227.16 | 55.02 | 798.71 | 594.43 |
| 150 | [shared](delta-shared-20.jsonl) | 150.70 | 6.31 / 65.64 / 87.16 | 53.01 | 1079.81 | 0.00 |
| 150 | [hybrid](delta-hybrid-20.jsonl) | 150.57 | 6.11 / 69.40 / 86.56 | 54.85 | 1143.52 | 119.56 |
| 300 | [independent](delta-independent-10.jsonl) | 238.66 | 340.02 / 385.77 / 392.27 | 55.89 | 925.96 | 0.00 |
| 300 | [adaptive](delta-adaptive-10.jsonl) | 226.86 | 380.49 / 486.92 / 492.44 | 87.94 | 1245.40 | 1035.32 |
| 300 | [shared](delta-shared-10.jsonl) | 226.89 | 298.30 / 485.98 / 492.28 | 82.30 | 1893.32 | 0.00 |
| 300 | [hybrid](delta-hybrid-10.jsonl) | 246.23 | 158.62 / 331.11 / 335.42 | 70.56 | 2002.91 | 705.49 |

At 150 offered updates/s, adaptive pacing alone reduced median service p99 from 61.47 to 55.02 ms. Scheduled p99 changed by only 1.2% and the median maintenance window grew by 10%. Shared admission made the larger difference, cutting scheduled p99 by 62% at a cost of 49% more maintenance time. Adding pacing to the lock changed scheduled p99 by less than 1 ms. The first independent and hybrid runs had scheduled p99s of 2.63 s and 3.76 s. Both are included. The first round overlapped the tail of other verification work.

At 300 offered updates/s every mode accumulated a backlog. Adaptive pacing alone raised scheduled p99 by 26% over independent stores. One adaptive trial reached 2.33 s. The combination of shared admission and pacing had the lowest median scheduled p99, 14.5% below independent stores. Its median wall time more than doubled and its service p99 increased. All 32 trials verified 450 updates each with zero admission timeouts.

Leave pacing disabled by default. Try the shared lock first if synchronized maintenance hurts writes at moderate load. Under overload, reduce offered work or reschedule maintenance before relying on pacing. Four runs per policy on one virtualized disk cannot establish a universal best setting. The next comparison should isolate directory sync latency from checksum reads and test scheduling based on both foreground latency and maintenance completion time.

Scheduled latency includes delay from the original due time. Service latency starts when the writer dispatches the request. Late writers keep the original schedule. Each p99 uses the nearest rank among 450 updates per trial. Achieved rate divides 450 by time from the first scheduled request to the last completion. A short final service interval can put it just above the offered rate.

## Native protocol smoke tests

The standalone Rust load driver used the release server over loopback TLS, pinned an older reader, ran a checkpoint and checked replay after restart. Each metric is the median of three fresh trials on that platform. All 3,720 requests completed without conflicts or errors. Both platforms used 256-byte payloads and a group limit of 32. The configurations differ between platforms. For Linux with only 40 requests, p99 is the slowest sample.

| Trial platform | Workload | Ops/s | Scheduled p99 ms | Service p99 ms | Checkpoint ms | Replay ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Windows](delta-native-windows.jsonl) | 10,000 rows, 8 clients, 1,200 requests, 50% writes, 500/s | 498.85 | 23.85 | 8.11 | 77.23 | 23.00 |
| [Ubuntu WSL](delta-native-wsl.jsonl) | 1,000 rows, 2 clients, 40 writes, 100/s | 100.83 | 16.54 | 15.95 | 50.07 | 1.00 |

### Separate log smoke check

The opt-in `cargo test --locked --lib smoke_log -- --ignored --nocapture` check timed 200 durable operations per shape after ten warmups. Each platform ran once during other test traffic. It verifies the byte difference between a small record and a record with a 100 KiB body. Flush timings vary widely under contention, including lower throughput for the small record on Linux. Use these as smoke checks only.

| Host | Record | Total WAL growth in bytes | Ops/s | p50 / p95 / p99 µs |
| --- | --- | ---: | ---: | ---: |
| Windows | Small | 10,200 | 258.1 | 3,157 / 6,675 / 7,533 |
| Windows | 100 KiB | 20,492,200 | 54.9 | 10,282 / 52,091 / 62,624 |
| Ubuntu WSL | Small | 10,200 | 58.9 | 10,955 / 50,495 / 68,010 |
| Ubuntu WSL | 100 KiB | 20,492,200 | 73.3 | 12,211 / 21,228 / 29,313 |

## Reproduce

The baseline is [24c7135](https://github.com/helmutsreinis/S2G-Service-DB/commit/24c71354db07c6561682d7a81b895872eb1bfab6). Use disposable checkouts and separate Cargo target directories. Copy only the updated `examples/wal_sweep.rs` to the baseline before building. The two benchmark executables had distinct hashes. The timed embedded builds preceded a follow-up change to reuse the final preview on a matching apply. The measured drivers never request previews.

All embedded trials used Ubuntu 24.04 x86-64 on WSL with ext4, a Ryzen 5 3600, 32 GiB host RAM, Rust and Cargo 1.100.1, the system allocator, release mode, fresh synthetic data and durable sync before acknowledgment. Linux cleanup processes ran with a 128 MiB address-space ceiling. The OS cache was left warm and falls outside that limit. The benchmark suite shared a development machine with other verification work during some trials. CPU time, physical device throughput, allocator overhead and OS cache residency were unmeasured.

Build the cleanup example in both checkouts. Build the scheduler example only on the current revision.

```sh
cargo build --locked --release --no-default-features --example wal_sweep
cargo build --locked --release --no-default-features --example shared_disk
```

Set `before` and `after` to the respective release examples directories. The cleanup comparison alternates execution order. Each policy occupies each position once per arrival rate. The tables use per-metric medians over all trials including outliers. With four observations the median is the mean of the middle two.

```bash
for trial in 1 2 3 4 5
do
    first=$before second=$after
    if (( trial % 2 == 0 )); then first=$after second=$before; fi
    for workload in wal directory
    do
        for bin in "$first" "$second"
        do
            (ulimit -v 131072 && "$bin/wal_sweep" "$workload")
        done
    done
done
modes=(independent adaptive shared hybrid)
for interval in 20 10
do
    for round in 0 1 2 3
    do
        for i in 0 1 2 3
        do
            "$after/shared_disk" "${modes[$(((round+i)%4))]}" "$interval"
        done
    done
done
```

Run the following three times from the respective package directories with the default pacing and admission settings.

```bat
set "PULSE_CACHE_BYTES=4194304"
set "PULSE_DIRTY_BYTES=4194304"
pulsedb-bench.exe 10000 150 8 50 256 32 0 1 0 500 1 1
```

```sh
./pulsedb-bench 1000 20 2 100 256 32 0 0 0 100 1 1
```

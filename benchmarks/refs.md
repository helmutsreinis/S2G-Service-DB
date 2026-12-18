# Blob reference summaries, prefix searches and shared disk contention

Median time for 12 blob batches fell **62%**. The engine verified **84% fewer bytes**. Foreground p99 during the scheduled workload increased. Covering probes on keys with a long common prefix took **11% less time** and the directory charge fell **14%**. Three stores sharing a maintenance lock saw **11% lower scheduled write p99** under overload. Their maintenance took **96% longer**. Coordination is optional.

## Repeated blob batches

The [cleanup driver](../examples/cleanup_load.rs) inserts 8,192 rows in groups of 128. Each row has an 8 KiB body. The first 48 rows have distinct external strings of 100 KiB. After the first checkpoint it replaces 24 external strings with inline values and rotates another 12 times. It retains 64 change events and uses a 1 MiB page cache and a 2 MiB recent-body budget.

After a 50 ms lead-in the administrator applies 12 consecutive passes of four names each. The driver uses each returned cursor in the next pass. It schedules 150 primary-key reads and 50 updates 5 ms apart on a separate thread. It preserves the original schedule on delay. Each trial verified 8,192 rows, all 50 final updates and 24 live values after reopen. Each reclaimed 2,457,648 external bytes.

| Median per trial | [b289307](refs-before-batches.jsonl) | [With summaries](refs-after-batches.jsonl) |
| --- | ---: | ---: |
| Verified bytes | 888,967,052 | 141,170,737 |
| Elapsed time across 12 calls, ms | 826.87 | 313.33 |
| First pass inside verifier, ms | 144.81 | 147.59 |
| Sum of subsequent 11 passes inside verifier, ms | 670.63 | 153.28 |
| Scheduled requests during cleanup | 165 | 62 |
| Achieved ops/s at 200 offered | 200.98 | 200.97 |
| Scheduled p50 / p95 / p99, ms | 0.57 / 6.09 / 8.11 | 0.65 / 6.50 / 10.15 |
| Service p99, ms | 8.05 | 10.09 |

The first pass retires 11 manifests. It builds three exact summaries including a shared parent, charging 2,304 bytes in total. Each later pass checks file identity, reuses all three sets and avoids 67,979,707 bytes of segment hashing. WAL lengths vary with concurrent updates. Every pass still checks both logs and hashes deletion candidates. The verified byte counter excludes catalog rereads and filesystem metadata. It measures logical checksum input. Physical reads can be lower due to OS caching.

The last scheduled request starts at 995 ms, so the achieved rate can slightly exceed 200/s. Scheduled latency includes dispatch delay. Service latency starts at dispatch. Each percentile uses the full 200 requests. The two versions overlap different numbers of requests during cleanup. The longest individual scheduled delay during cleanup was 225.26 ms before and 572.40 ms after. The slowest cleanup took 1,097.74 ms before and 1,142.31 ms after. Both outliers are included. These short trials do not establish lower foreground latency from summary reuse.

### Larger-than-memory check

A separate Linux check increased the body data to 2 GiB, with 262,144 rows under a 256 MiB process address-space limit. The embedded driver still used 12 batches of four blob names and checked every updated key and all 24 live values after restart. This scales the segment size, leaving the number of external values fixed. All three trials used a disk-backed temporary directory on ext4. A shared build directory initially supplied the old executable twice. The hashes matched and neither run reported summary hits. Both observations are included in order in the baseline column. A fresh target directory produced the new executable, which built three summaries and reused all three on each continuation. Both builds overlapped some other verification work. With only one new run, compare logical byte counts first and treat timings as illustrative. The limit excludes OS page cache.

| Metric | [Before](refs-before-scale.jsonl) | [After](refs-after-scale.jsonl) |
| --- | ---: | ---: |
| Total verified GiB | 26.33 | 4.08 |
| Total cleanup seconds | 25.85 / 20.06 | 3.89 |
| First pass seconds | 4.30 / 3.74 | 3.76 |
| Peak process RSS through reopen and integrity, MiB | 97.41 | 95.04 |

To repeat this separate Linux check, start in each disposable checkout with the same updated driver described in [reproduction](#reproduction). Allow space for both generations, WAL, spills and build files. The extra output field reads the process high-water mark in KiB.

```sh
sed -e 's/if batches { 8192 }/if batches { 262144 }/' \
    -e 's#"verified":check#"peak_kib":std::fs::read_to_string("/proc/self/status")?.lines().find(|line|line.starts_with("VmHWM:")).unwrap().split_whitespace().nth(1).unwrap().parse::<u64>().unwrap(),"verified":check#' \
    examples/cleanup_load.rs > examples/cleanup_scale.rs
cargo build --locked --release --no-default-features --example cleanup_scale
(ulimit -v 262144 && target/release/examples/cleanup_scale batches)
```

## Common-prefix comparisons

The [index driver](../examples/index_build.rs) loads 32,768 rows, builds the index in a new process, checks WAL reopen and run reuse, then checkpoints. For each of three query patterns, it opens a fresh 4 MiB cache, checks the plan and verifies every result. Each pattern runs 4,096 SQL equality probes. A final integrity pass checks all rows. See [the index methodology](limits.md#method-and-reproduction) for import and measurement details.

The common-prefix case places the same 521 characters before seven permuted digits. The repetitive control puts those digits first. Both use 528-character labels. The varied control uses seven digits and 249 pseudo-random uppercase letters. The first two cases have 1,058 index pages and the third has 538. The directory charge includes row and index page descriptors and boundary keys after checkpoint. It excludes allocator overhead.

| Workload and raw trials | Covering probes, ms | Probe p50 / p95 / p99, µs | Directory bytes | Build, ms | WAL reopen, ms | Checkpoint, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Common [before](refs-before-common.jsonl) | 70.34 | 15.29 / 25.30 / 38.76 | 174,633 | 76.83 | 23.45 | 128.34 |
| Common [after](refs-after-common.jsonl) | 62.93 | 13.56 / 23.49 / 37.97 | 149,822 | 78.26 | 23.43 | 114.58 |
| Repetitive [before](refs-before-repeat.jsonl) | 59.23 | 12.80 / 22.36 / 35.01 | 166,172 | 70.28 | 22.94 | 123.99 |
| Repetitive [after](refs-after-repeat.jsonl) | 59.87 | 13.11 / 22.84 / 34.83 | 166,172 | 71.96 | 23.31 | 122.60 |
| Varied [before](refs-before-varied.jsonl) | 32.80 | 6.09 / 17.62 / 25.57 | 222,340 | 91.73 | 20.56 | 85.73 |
| Varied [after](refs-after-varied.jsonl) | 32.40 | 6.00 / 17.41 / 25.24 | 222,340 | 91.08 | 21.32 | 87.43 |

Common-prefix queries that also read a row field took 143.31 → 137.78 ms with uniform probes and 62.99 → 56.52 ms with 90% hot probes. Peak child RSS through integrity fell from 27.55 to 26.18 MiB, while RSS immediately after build stayed at 6.93 MiB. The common-prefix build took 2% longer. The repetitive control's uniform row fetches rose from 123.78 to 131.91 ms. Small changes and occasional slow builds are difficult to separate from host variation.

## Shared disk contention

The [three-store driver](../examples/shared_disk.rs) compares independent maintenance with a shared directory lock **on the same current binary**. It prepares three separate stores on the same filesystem. Each has 4,096 rows with 8 KiB bodies, eight existing checkpoints, a 1 MiB page cache, a 2 MiB recent-body budget and 64 retained changes. At 50 ms each store requests a full checkpoint followed by a cleanup that retires seven generations. Each request acquires its own permit. Admission uses a 20 s limit. Independent mode leaves coordination off.

Three foreground threads each schedule 150 durable updates at 10 ms intervals from one common start. All 450 updates in every trial completed, and each modified key and each store's integrity were checked after reopen. There were no admission timeouts. Neither mode sustained the offered 300 writes/s. A client keeps issuing behind schedule, so scheduled percentiles include backlog. Throughput divides 450 by the interval through the final update. Wall time below is measured from the scheduled maintenance start to the last cleanup response.

| Median per trial | [Independent](refs-independent.jsonl) | [Shared lock](refs-shared.jsonl) |
| --- | ---: | ---: |
| Achieved writes/s | 227.77 | 233.99 |
| Scheduled p50 / p95 / p99, ms | 431.11 / 478.75 / 484.21 | 261.16 / 425.69 / 431.02 |
| Service p99, ms | 93.39 | 73.23 |
| Maintenance wall time, ms | 943.60 | 1,851.73 |
| Sum of admission waits across stores, ms | 0 | 1,839.49 |

The wait sum includes overlapping waits. The benchmark uses three handles in one process. A separate [native protocol test](../tests/protocol.rs) checks contention across processes. The lock coordinates participating maintenance calls only. Filesystem queues, host writeback, foreground syncs and other applications can still cause stalls.

## Native server checks

The server and load generator ran with an empty PATH over loopback TLS. The driver held a reader open, scheduled a checkpoint midway through traffic, terminated the server, reopened and verified the events and modified keys. All six trials completed without conflicts or errors. These checks cover recovery and checkpointing independently of the embedded cleanup workloads. They use the [native commands and budgets](lookups.md#native-server-checks).

| Three trials per platform | Requests per trial | Median ops/s | Median scheduled p99, ms | Median checkpoint, ms | Median reopen, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| [Windows](refs-native-windows.jsonl) | 8 clients, 600 reads and 600 updates, two indexes, 500/s offered | 498.68 | 19.34 | 63.09 | 24 |
| [Ubuntu on WSL](refs-native-wsl.jsonl) | 2 clients, 40 updates, no secondary index, 100/s offered | 100.31 | 44.27 | 50.04 | 1 |

The slowest trial on each platform had a scheduled p99 above 165 ms. One Linux run achieved only 71.98 ops/s. With 40 requests its p99 is the slowest request. The workloads and durability environments differ across platforms.

## Reproduction

The baseline is [b289307](https://github.com/helmutsreinis/S2G-Service-DB/commit/b28930735c271b3689e2f34fd797e8fbf6cd64d9). Copy the current `examples/index_build.rs` and `examples/cleanup_load.rs` into a disposable baseline checkout before building. Use separate output directories for each version. All embedded samples used Rust 1.100.1, the system allocator, release mode, durable local commits, Ubuntu 24.04 on WSL, ext4 and the [same development host](README.md). Stores were synthetic and fresh per trial. OS caches stayed warm. There was no network transport. CPU, allocator instrumentation overhead, physical disk traffic and per-device queue depth were unmeasured.

Build the first two examples in both checkouts. Build the final example only in the updated checkout.

```sh
cargo build --locked --release --no-default-features --example index_build --example cleanup_load
cargo build --locked --release --no-default-features --example shared_disk
```

Set `before` and `after` to absolute paths to the respective release examples directories. The primary embedded tables use medians of five paired trials including all outliers. The larger-than-memory check and native-server checks have separate sample counts. The order alternates each round. Each driver reports JSON lines. Timings use nearest-rank percentiles. The index total sums per-call elapsed times.

```sh
for bin in "$before" "$after"
do
    "$bin/index_build" 4096 528 0 common >/dev/null
done
for trial in 1 2 3 4 5
do
    first=$before second=$after modes="independent shared"
    if [ $((trial % 2)) -eq 0 ]; then
        first=$after second=$before modes="shared independent"
    fi
    for shape in common repeat varied batches
    do
        for bin in "$first" "$second"
        do
            case $shape in
                batches) "$bin/cleanup_load" batches ;;
                varied) "$bin/index_build" 32768 256 0 varied ;;
                *) "$bin/index_build" 32768 528 0 "$shape" ;;
            esac
        done
    done
    for mode in $modes
    do
        "$after/shared_disk" "$mode"
    done
done
```

The next experiment should compare bounded read bursts with whole-job locking at several offered rates, including one below saturation. Track sync delays separately from verification time and measure fairness across stores.

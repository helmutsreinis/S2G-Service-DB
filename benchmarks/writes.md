# Durable write experiments

## Results

The largest measured change was on the 100,000-row store. Four concurrent TLS clients updating separate status fields completed a median of **700 updates/s**, up from **64**. The p99 fell from 73.29 ms to 9.31 ms. Each trial committed 200 updates and grew the WAL by 35,326 bytes. The sample is small and the host's flush time varied, so these figures are evidence about this workload only.

[Before](write-before.jsonl) used the previous release from [9dab6e9](https://github.com/helmutsreinis/S2G-Service-DB/tree/9dab6e9). [After](write-after.jsonl) used shared snapshots, the revised coordinator, direct WAL encoding and timing instrumentation. Each column reports the median of three trials. Ratios use unrounded rates. WAL bytes are the same before and after.

| Rows | Clients | Writes | Payload | Before ops/s | After ops/s | Ratio | Before p99 ms | After p99 ms | WAL bytes |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 0% | 256 B | 5,964 | 5,895 | 0.99× | 0.28 | 0.25 | 0 |
| 10,000 | 1 | 100% | 256 B | 228 | 330 | 1.45× | 5.99 | 4.88 | 35,040 |
| 10,000 | 4 | 5% | 256 B | 7,173 | 9,825 | 1.37× | 8.61 | 4.96 | 6,946 |
| 10,000 | 8 | 100% | 256 B | 680 | 1,492 | 2.19× | 16.14 | 9.03 | 211,464 |
| 100,000 | 4 | 100% | 256 B | 64 | 700 | 10.97× | 73.29 | 9.31 | 35,326 |
| 1,000 | 1 | 50% | 100 KiB | 580 | 669 | 1.15× | 3.99 | 3.08 | 8,576 |

Each matrix completed 8,400 requests with 5,070 committed updates, zero conflicts and zero errors. The read-only median was about 1% lower. Individual read-only trials overlapped. The 100 KiB test uses one shared payload and changes only the status field. Large record transfer and payload replacement have different costs.

## Where the time went

1. The previous transaction cloned every primary key, index bucket and event reference on a write. [Sharing immutable roots](write-shared.jsonl) brought the 100,000-row case to 395 updates/s in the intermediate build. The single-client rate on 10,000 rows fell to 195 updates/s in that run. Differences in storage latency are a confounding factor.
2. The [first instrumented run](write-profile.jsonl) measured a mean 2.60 ms per sync against 35 µs of preparation per write in the single-client case. The [handoff run](write-handoff.jsonl) elected the oldest waiting caller to lead the next group. Other callers could receive their results while the next group flushed. These two exploratory files have one trial per combination. Use the repeated results below for tuning.
3. The final driver checks actual committed frame count and WAL growth, terminates the child, then verifies recovered row counts, event counts, indexes and the possible last writer for every changed key. The stronger verification is outside the measurement interval. The old driver checked row count on recovery. Client commands, warmup and durability were held constant.

The profile in each JSON record covers successfully published autocommit frames since server open. Divide queue_ns and prepare_ns by frames for mean queue and preparation times. Preparation includes apply_ns for row and index mutation, events_ns for change and outbox derivation, and encode_ns for WAL serialization. Divide append_ns, sync_ns and publish_ns by groups for mean per-group times. Do not add queue time across writers to elapsed time. Each writer can wait while another prepares or syncs. Client latency covers the complete request and response. Transport and runtime scheduling are included in round-trip times but have no independent counters. No group in these tests relaxed the file synchronization boundary.

## Grouping and workload sensitivity

[Group and index samples](write-groups.jsonl) include three trials per combination. The settings below used 8 clients and 1,200 writes to 10,000 rows. The default 32/0 row comes from the main matrix.

| Maximum group | Requested wait µs | Median ops/s | Median p99 ms |
| ---: | ---: | ---: | ---: |
| 1 | 0 | 376 | 28.02 |
| 8 | 0 | 1,499 | 8.29 |
| 32 | 0 | 1,492 | 9.03 |
| 128 | 0 | 1,349 | 9.55 |
| 8 | 500 | 2,435 | 5.68 |
| 32 | 200 | 517 | 18.51 |

With eight busy clients and a group target of eight, the 500 µs option reached exactly 150 syncs for 1,200 commits in each run. A larger target with a 200 µs wait performed poorly. Eight synchronous clients cannot fill a group of 32. OS scheduling can extend a timed wait beyond its requested interval. One 128/0 trial also saw mean sync time above 10 ms. The default stays at 32 with no intentional wait. Tune with the actual number of concurrent requests and tail-latency budget.

The extra indexed case maintained one status index and one composite status/id index. Four clients on 100,000 rows reached 993 updates/s at a median p99 of 11.48 ms. A separate 16-client 50% write test with 4 KiB payloads and the same two indexes targeted the hottest 1% of keys and reached 4,812 operations/s. Different group occupancy and flush latency prevent attributing changes in throughput to indexing alone. All 23,400 requests in the additional matrix completed, including 21,000 writes.

## Additional checks

The [Windows concurrency sweep](write-scale.jsonl) used 10,000 rows, 100 requests per client, 90% updates, two secondary indexes and a 1% hot key range. All 22,400 requests completed without conflicts or errors. There is only one trial at each setting. The mean sync in the first run was almost six times longer than in the other two. Repeat these runs before drawing scaling conclusions.

| Clients | Ops/s | p99 ms | Mean sync ms |
| ---: | ---: | ---: | ---: |
| 32 | 1,133 | 94.47 | 21.49 |
| 64 | 6,364 | 16.88 | 3.77 |
| 128 | 6,715 | 31.01 | 3.56 |

Reproduce with `./pulsedb-bench 10000 100 32 90 256 32 0 1 1`, substituting 64 and 128 for the client count.

The [Ubuntu 24.04 WSL samples](write-wsl.jsonl) used the same eight-client 8/500 command shown below. The first run overlapped a Windows build and achieved 259 updates/s at a p99 of 196.78 ms. The next three runs were separate and had a median of 294 updates/s and p99 of 39.98 ms. Mean sync took about 13 ms and group occupancy varied. These timings depend on virtual storage and the host's other work. All 4,800 updates recovered successfully. The [separate append and sync test](write-log.txt) measures 200 durable frames with either small deltas or full 100 KiB payloads on each platform.

## Reproduction

Windows x64 build 26300, AMD Ryzen 5 3600, six cores, twelve hardware threads, about 32 GiB RAM. Rust and Cargo 1.100.1, x86_64-pc-windows-msvc, system allocator, optimized release profile, network and ui enabled. Each process used a new temporary directory on a fixed NTFS volume. Hardware write cache behavior was not measured. No forced file-cache eviction. Rust server and client shared the same host over loopback TLS. Follow the [build instructions](../README.md) and run the following in the package directory three times. Replace ./ with .\\ on Windows. The original release accepts only the first five arguments.

```sh
./pulsedb-bench 10000 300 1 0 256
./pulsedb-bench 10000 200 1 100 256
./pulsedb-bench 10000 200 4 5 256
./pulsedb-bench 10000 150 8 100 256
./pulsedb-bench 100000 50 4 100 256
./pulsedb-bench 1000 100 1 50 102400
./pulsedb-bench 10000 150 8 100 256 1
./pulsedb-bench 10000 150 8 100 256 8
./pulsedb-bench 10000 150 8 100 256 128
./pulsedb-bench 10000 150 8 100 256 8 500
./pulsedb-bench 10000 150 8 100 256 32 200
./pulsedb-bench 100000 50 4 100 256 32 0 1
./pulsedb-bench 10000 100 16 50 4096 32 0 1 1
```

Arguments are rows, operations per client, clients, percentage writes, payload bytes and optionally group cap, wait in microseconds, secondary indexes (0/1) and hot-key mode (0/1). Each client authenticates and issues 20 untimed reads before a shared start barrier. The driver uses deterministic modular sequences, one in-flight request per connection and nearest-rank percentiles. Throughput divides successes by elapsed wall time. It exits unsuccessfully for conflicts or errors. There is no independent offered-load generator. Requests stalled behind a previous request do not contribute additional latency samples. These trials cannot establish saturation or a production service-level objective.

The offline compaction test uses a replaced 90,000-byte string and two rows sharing the new value. The [Windows test record](compaction.json) counts 183,649 source bytes, 91,263 destination bytes and one historical blob left behind. The scan omits unrelated files. The source remains untouched, so this is a size comparison for a new copy. Peak space includes both directories. Reproduce with `cargo test --locked --test recovery offline_compaction -- --nocapture`.

The next experiment should use an open-loop arrival schedule and measure timer overshoot, queue depth, retained snapshot memory, and p99.9 latency during checkpoints. Include slow readers and a stalled delivery receiver, then compare fixed delays with a policy that learns actual concurrency.

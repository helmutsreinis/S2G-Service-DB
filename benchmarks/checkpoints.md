# Checkpoint latency and server memory

## Results

The checkpoint can now run concurrently with foreground commits. The server captures an immutable state, streams it to disk, then copies the committed log tail in 128 KiB chunks. It holds the writer lock for the snapshot cut, short reads and the final handoff. The last sync can still stall writers.

The table reports time from the scheduled start of a request to its response. Windows offered 500 writes/s from eight connections for 1,200 writes per trial. Ubuntu under WSL offered 100 writes/s from four connections for 300 writes per trial. The 10,000-row, 256-byte case had no pinned reader. The other cases held a reader open.

| Host | Rows | Payload | Checkpoint | Scheduled p99 before → after (ms) | Peak memory before → after (MiB) | Achieved before → after (writes/s) |
| --- | ---: | ---: | --- | ---: | ---: | ---: |
| Windows | 10,000 | 256 B | Yes | 35.49 → 17.11 | 36.8 → 21.4 | 498.8 → 499.1 |
| Windows | 100,000 | 256 B | Yes | 250.28 → 21.86 | 262.4 → 117.1 | 498.8 → 498.7 |
| Windows | 100,000 | 256 B | No | 11.00 → 11.58 | 225.0 → 116.9 | 499.3 → 498.8 |
| Windows | 10,000 | 4 KiB | Yes | 194.71 → 30.55 | 113.6 → 61.9 | 498.7 → 499.1 |
| WSL | 100,000 | 256 B | Yes | 361.93 → 84.63 | 310.4 → 155.0 | 100.0 → 100.1 |

The largest Windows case had a **91% decrease in scheduled p99** with a pinned reader, from 250.28 to 21.86 ms. Sampled peak working set fell **55%**, from 262.4 to 117.1 MiB. Both versions averaged close to the 500/s offered rate in their median trial. The no-checkpoint control shows that much of the memory saving was already present before rotation. The new server keeps compact typed changes and sorted arrays of shared fields in place of individually allocated maps for each event and row. It also avoids buffering a second serialized snapshot.

## Costs and limitations

| Host | Rows | Payload | Checkpoint | Warm memory before → after (MiB) | Checkpoint time before → after (ms) | New lock held (ms) | Copied bytes | Reopen before → after (ms) |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| Windows | 10,000 | 256 B | Yes | 31.0 → 20.0 | 51.82 → 73.12 | 4.04 | 5620 | 46 → 66 |
| Windows | 100,000 | 256 B | Yes | 223.6 → 115.9 | 261.42 → 379.94 | 4.20 | 32894 | 351 → 490 |
| Windows | 100,000 | 256 B | No | 223.7 → 115.9 | — | — | 0 | 752 → 455 |
| Windows | 10,000 | 4 KiB | Yes | 70.4 → 60.7 | 206.09 → 367.30 | 4.49 | 31464 | 130 → 286 |
| WSL | 100,000 | 256 B | Yes | 272.7 → 154.5 | 391.36 → 307.65 | 11.45 | 4432 | 236 → 290 |

On Windows with 100,000 rows, the median checkpoint request took 380 ms and held the writer lock for 4.20 ms in total. Previously the writer lock covered serialization and file flushes. The old server did not separately time that lock. The new algorithm copies log bytes and competes for storage bandwidth. It still blocks writers during final synchronization. The median round-trip p99 **increased** from 11.42 to 17.47 ms, while the p99 delay before sending fell from 234.28 to 7.36 ms. A brief stall can hold up many queued requests behind a few in-flight requests. These percentiles are measured separately and do not add.

The tradeoff is longer total checkpoint and recovery times for the Windows checkpoint workloads. Streaming JSON no longer requires a full segment-sized byte buffer, but it does more per-byte decoding work. In the 100,000-row checkpoint case, median reopen time rose from 351 to 490 ms. Without a checkpoint, replay of the original WAL was faster in this sample. The next experiment should profile buffered decoding separately from rebuilding rows and indexes, then compare bounded chunk sizes using the same restart and peak-memory measurements.

## Evidence

- [Windows before](checkpoint-before.jsonl) and [Windows after](checkpoint-after.jsonl) contain three trials per workload. The 100,000-row checkpoint case had a storage outlier on each side, with scheduled p99 of 1.96 s and 1.44 s respectively. Mean sync times in those trials were 8.53 and 6.42 ms. The initial three-trial medians were 248.61 and 34.21 ms.
- The [additional baseline runs](checkpoint-repeat-before.jsonl) and [additional revised runs](checkpoint-repeat-after.jsonl) repeated the 100,000-row checkpoint workload four times per version in the order old, new, new, old, old, new, new, old. The four-run medians were 295.06 and 21.25 ms. Both tables pool all seven observations per version for this case. No outliers were discarded.
- [Linux before](checkpoint-linux-before.jsonl) and [Linux after](checkpoint-linux-after.jsonl) contain three trials each. These runs used WSL virtual storage and a different offered rate. Compare within each platform.
- A [development smoke pass](checkpoint-smoke.jsonl) measured the first successful build after the Windows lock fix. It is separate from the comparison. The repeated comparisons completed 40,200 writes. The smoke pass completed 4,800 more. All recorded runs had zero errors and zero conflicts, and all passed the recovery checks.

## Method

The previous [ca5631b server](https://github.com/helmutsreinis/S2G-Service-DB/tree/ca5631b) and the revised server used the same driver source, checkpoint command, storage format, synthetic input and durability settings. The driver seeds a fresh store, opens the sibling server, authenticates the clients and reads 20 keys per connection. It takes the first memory sample after warmup. Each client issues one TLS request at a time. Every write changes only a status field. There are no secondary indexes in this experiment. Commits still wait for durable file synchronization. The group cap is 32 and there is no intentional wait.

Unless marked otherwise, an extra reader opens a transaction before the start barrier, reads key zero and stays open until the scheduled work finishes. It sees the original value across the checkpoint and the new value after rollback. A separate administrator connection requests one checkpoint at the schedule midpoint. The control case runs the identical workload without a checkpoint.

The driver preserves each planned arrival time even when a client falls behind. Scheduled latency includes delays before dispatch and the network round trip. Percentiles use nearest ranks. Each reported value is the median of that metric across three runs, or seven for the repeated Windows case. Per-run p99.9 is especially sensitive to single stalls. These are short local trials on a shared development machine with variable disk latency. They cannot establish production capacity.

`PULSE_BENCH_RSS=1` enables an optional sampler in the driver. It polls only the child server using the Rust sysinfo library. Windows reports working set and Linux reports resident memory. These include the runtime, allocator, mapped code and shared pages. A separate thread requests a sample every 10 ms plus collection and scheduling time. The actual interval can be substantially longer, especially on Windows. The peak is the highest **sampled** value from warmup completion until the final write statistics read, before the held reader is released. Shorter spikes can be missed. Sampling overhead was present on both sides and was not isolated. Load generator, seed and post-kill recovery memory are excluded. There is no separate per-allocation or CPU attribution.

After timing, the driver kills the process, checks frame and byte counts, reopens the store, verifies indexes, total rows and events, and checks every changed key against the set of possible final writers. New generations contain a copy of the log range appended during serialization. Physical WAL growth includes the duplicate bytes. The driver verifies this separately from unique frame bytes. Segment bytes and WAL file headers are excluded from that count.

## Reproduction

The host was Windows x64 build 26300 on an AMD Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Linux runs used Ubuntu 24.04 x86-64 under WSL on the same host. The server and client used loopback TLS, temporary local files, warmed caches without forced eviction and the system allocator. No physical device cache instrumentation was available. Rust 1.100.1 release binaries were built with the UI enabled. Follow the [build instructions](../README.md) to create the package. For baseline reproduction use the current driver beside a separately built ca5631b server in an isolated folder.

In Windows Command Prompt run the following from the package directory three times.

```bat
set "PULSE_BENCH_RSS=1"
pulsedb-bench.exe 10000 150 8 100 256 32 0 0 0 500 1 0
pulsedb-bench.exe 100000 150 8 100 256 32 0 0 0 500 1 1
pulsedb-bench.exe 100000 150 8 100 256 32 0 0 0 500 0 1
pulsedb-bench.exe 10000 150 8 100 4096 32 0 0 0 500 1 1
set "PULSE_BENCH_RSS="
```

On Linux the lower offered rate accommodates slower syncs on virtual storage. Run the following three times.

```sh
PULSE_BENCH_RSS=1 ./pulsedb-bench 100000 75 4 100 256 32 0 0 0 100 1 1
```

The last three arguments are the offered rate, checkpoint switch and pinned reader switch. Both switches accept zero or one and require a spare connection each. See the [driver options](writes.md#scheduled-arrivals) for the other arguments. With memory sampling disabled, `rss_bytes` is null.

# Measurements

## Current comparisons

[PulseDB vs PostgreSQL on joins](postgresql-joins.md) covers 41 read queries and eight update workloads. It compares full flushes with write-through on each drive and reports the D: HDD results separately. The [timings and SQL](postgresql-joins.csv) include repeat runs and controls.

| Question | Report | What to look for |
|---|---|---|
| How does PulseDB compare with PostgreSQL on S2G workflows? | [EF Core 10 over TLS](automation-compiled.md) | All 15 workloads, prepared queries, cold and warm runs, and the cost of the first request. |
| How do writes behave on Linux? | [WSL2 ext4 write results](automation-linux-writes.md) | Five standard and sustained write cases, p99 and the remaining throughput gap. |
| Can reads stay fast during checkpoints? | [Order processing and payment lookup](checkpoint-reads.md) | Node.js and .NET clients, worker counts, indexed lookups and checkpoint timing. |
| How does concurrency affect tail latency? | [Contended orders](orders-tls.md) | Concurrent reservations and order processing with TLS enabled. |

The S2G series uses synthetic data and linked application source. The [standard trial summaries](automation-compiled.jsonl), [cold samples](automation-compiled-cold.jsonl) and [confirmation samples](automation-compiled-confirm.jsonl) are separate measurements. For the prepared server profile, seven of eight runs cleared 7 ms p95 on personal lists. Pooling all 320 loads produced 7.08 ms. Use the [harness instructions](../drivers/dotnet/Automation/README.md#compiled-query-and-runtime-options) to compare the same runtime and query settings.

## Earlier measurements

See [online publication and million-row tests](online-publication.md), [checkpoint endurance](checkpoint-endurance.md), [checkpoint phase measurements](checkpoint-phases.md), [concurrent checkpoint latency](concurrent-checkpoints.md), [packed fields and longer mixed workloads](packed-storage.md), [mixed workloads and partition-level placement](partition-storage.md), [field placement and cache redistribution](field-storage.md), [adaptive row pages and shared memory budgets](adaptive-storage.md), [automatic rotation, cleanup and audit export](rotation.md), [concurrent durable auditing and storage limits](audit.md), [tenant enforcement and durable auditing](security.md), [transaction conflicts and cancellation](transactions.md), [file publication and recovery](publication.md), [ordered webhook traffic, connection reuse and queue budgets](traffic.md), [parallel webhook delivery and restart checks](workers.md), [webhook commit and delivery measurements](webhooks.md) and [automatic pipeline sizing under sustained TLS load](auto.md) for the latest trials. Earlier results cover [adaptive cleanup, pipelined writes and maintenance order](fair.md), [directory barriers, concurrent blob writes and sustained overload](flow.md), [incremental WAL verification, directory enumeration and adaptive maintenance](delta.md), [blob summaries, common prefixes and disk contention](refs.md), [cleanup under load, external payloads and sparse directory memory](sweep.md), [varied keys, storage limits and online cleanup](limits.md), [temporary space, index recovery and concurrent builds](runs.md), [lookup latency, cache use, index builds and joins](lookups.md), [disk indexes, history limits and incremental checkpoints](indexes.md), [paged recovery and memory limits](paging.md), [concurrent checkpoints](checkpoints.md) and [durable writes](writes.md). The measurements below describe the first release.

These are short synthetic smoke runs, not capacity estimates. The development host ran Windows x64 build 26300 on an AMD Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Both client and server used the same host. Rust 1.100.1, optimized release binaries, temporary local files, sync before reply and loopback TLS were used. The Ubuntu 24.04 WSL run shares this hardware. Disk caches were not flushed between tests.

## Windows native protocol

[Release samples](windows-release.jsonl) cover three runs per workload on the packaged Windows server from [26da01e](https://github.com/helmutsreinis/S2G-Service-DB/commit/26da01ed60bfbe5a0ca07dba9c11ea0b4a694f6c). The final run started after compilation completed. Across all twelve trials the driver completed 6,600 requests including 315 committed updates. Each entry below is the median of that metric across three runs. Latencies use nearest-rank successful-request percentiles in microseconds. Throughput divides successful operations by total measured wall time. Every grouped run had zero conflicts and zero other errors.

| Rows | Clients | Requests total | Writes | Payload | ops/s | p50 µs | p95 µs | p99 µs | WAL growth in bytes | Replay ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 1,000 | 0% | 256 B | 5,986 | 156 | 194 | 305 | 0 | 65 |
| 10,000 | 1 | 300 | 5% | 256 B | 2,436 | 160 | 654 | 5,070 | 2,599 | 73 |
| 10,000 | 4 | 800 | 5% | 256 B | 7,145 | 174 | 542 | 8,901 | 6,946 | 73 |
| 1,000 | 1 | 100 | 50% | 100 KiB | 628 | 558 | 3,203 | 3,848 | 8,576 | 12 |

The [earlier optimistic writer](windows-baseline.jsonl) rejected 29 of 40 attempted updates in each four-client trial. It completed 771 of 800 requests. The [first grouped version](windows-grouped.jsonl) and the packaged version each completed all 800, including all 40 updates. The earlier version's higher successful-request rate and lower p99 do not represent the same number of durable writes. This is a correctness improvement with a measurable latency cost. The archives capture development stages. The earlier writer is no longer a selectable mode.

The [Linux WSL sample](linux-wsl-smoke.jsonl) exercised the packaged server during another build. It verified 800 completions including 40 committed updates. A single loaded-host sample cannot establish a platform comparison.

## Reproduce

Build the release package. In its directory run these commands three times. On Windows cmd.exe omit the leading ./ prefix. The inputs are row count, requests per client, client count, write percentage and payload bytes.

```sh
./pulsedb-bench 10000 1000 1 0 256
./pulsedb-bench 10000 300 1 5 256
./pulsedb-bench 10000 200 4 5 256
./pulsedb-bench 1000 100 1 50 102400
```

[The driver](../src/bench.rs) creates a disposable store and seeds it in transactions. Each authenticated client warms up with 20 point reads. A barrier starts the closed-loop run. Each client waits for a response before sending the next request. The key and read/write sequences are deterministic functions of the client and request numbers. Reads project only status. Writes change only status. All rows use the same repeated payload so the 100 KiB test benefits from content deduplication. It does not measure large payload transfer. The driver reports startup separately, kills the server, reopens the store and checks the row count. Recovery timing excludes login and integrity checking.

## Component measurements

Run these from the repository root.

```sh
cargo test --release --no-default-features --lib --locked smoke_log -- --ignored --nocapture
cargo bench --locked --bench read -- --sample-size 10 --warm-up-time 1 --measurement-time 2 --noplot
```

The [log-only run](log-smoke.txt) writes 200 sequential, individually synced JSON frames after ten warmups. The small object used 10,200 bytes in total and the full object used 20,492,200 bytes. This isolates framing and flush behavior without the engine, indexes or outbox. The [WSL log-only run](linux-wsl-log.txt) used the same frame counts and ran during a separate build. [Criterion](criterion.txt) measures a resident embedded product read on the tiny retail fixture. Its estimate was 5.22 µs during concurrent compilation. Neither is comparable to the TLS client measurements.

## Next experiment

Measure the time to copy row and secondary index maps, encode changes, wait in the writer queue and sync the WAL independently. Hold durability, committed operation counts and payload sizes constant while increasing the row count and client count. Compare the current maps with structurally shared indexes. Report queue depth, tail latencies including failed requests, bytes per durable update, memory and recovery time. Longer repeated trials, open-loop traffic, power-failure simulation and equivalent external database comparisons remain outstanding.

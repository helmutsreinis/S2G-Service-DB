# Measurements

These are short synthetic smoke runs, not capacity estimates. The development host ran Windows x64 build 26300 on an AMD Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Both client and server used the same host. Rust 1.100.1, optimized release binaries, temporary local files, sync before reply and loopback TLS were used. The Ubuntu 24.04 WSL run shares this hardware. Disk caches were not flushed between tests.

## Windows native protocol

[Grouped writer samples](windows-grouped.jsonl) cover three runs per workload. Each entry below is the median of that metric across three runs. Latencies use nearest-rank successful-request percentiles in microseconds. Throughput divides successful operations by total measured wall time. Every grouped run had zero conflicts and zero other errors.

| Rows | Clients | Requests total | Writes | Payload | ops/s | p50 µs | p95 µs | p99 µs | WAL growth in bytes | Replay ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 1,000 | 0% | 256 B | 5,444 | 174 | 229 | 364 | 0 | 84 |
| 10,000 | 1 | 300 | 5% | 256 B | 2,297 | 172 | 1,168 | 5,359 | 2,599 | 83 |
| 10,000 | 4 | 800 | 5% | 256 B | 6,625 | 192 | 1,148 | 8,875 | 6,946 | 88 |
| 1,000 | 1 | 100 | 50% | 100 KiB | 633 | 376 | 3,184 | 3,334 | 8,576 | 12 |

The [earlier optimistic writer](windows-baseline.jsonl) rejected 29 of 40 attempted updates in each four-client trial. It completed 771 of 800 requests. The grouped version completed all 800, including all 40 updates. The earlier version's higher successful-request rate and lower p99 do not represent the same number of durable writes. This is a correctness improvement with a measurable latency cost. The archives capture development stages. The earlier writer is no longer a selectable mode.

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

The [log-only run](log-smoke.txt) writes 200 sequential, individually synced JSON frames after ten warmups. The small object used 10,200 bytes in total and the full object used 20,492,200 bytes. This isolates framing and flush behavior without the engine, indexes or outbox. [Criterion](criterion.txt) measures a resident embedded product read on the tiny retail fixture. Its estimate was 5.22 µs during concurrent compilation. Neither is comparable to the TLS client measurements.

## Next experiment

Measure the time to copy row and secondary index maps, encode changes, wait in the writer queue and sync the WAL independently. Hold durability, committed operation counts and payload sizes constant while increasing the row count and client count. Compare the current maps with structurally shared indexes. Report queue depth, tail latencies including failed requests, bytes per durable update, memory and recovery time. Longer repeated trials, open-loop traffic, power-failure simulation and equivalent external database comparisons remain outstanding.

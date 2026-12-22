# PC17 cache loss and coverage-guided verification

Based on 6aa400c. Windows and Ubuntu 24.04 on WSL2 each passed 314 release tests with default features. The Linux-only cache-loss test is ignored in the regular suite and invoked separately. [Reproduction steps and scope](../docs/pc17.md).

## LazyFS

LazyFS 3edad01 ran unprivileged with a fresh private FUSE mount for each scenario. The first attempt exposed a runner cleanup failure on a disconnected mount. The runner now checks the kernel mount table. The disconnected test mount was detached and no test mounts remained after three complete passes.

| Exit point | Successful recoveries with verified loss |
|---|---:|
| Unacknowledged WAL append before sync | 3/3 |
| Before manifest move | 3/3 |
| After move before barrier | 3/3 |
| After publication barrier | 3/3 |

Each run lost the unsynced control suffix while preserving the synced prefix. The acknowledged transaction, receipt, pending delivery and packed fields survived. Recovery also passed retry, reclamation, subsequent write and reopen checks. This measures file-cache loss under Linux. It does not simulate controller power loss or guarantee rename durability.

## Decoder campaigns

Linux nightly 1.103.0-nightly bd0fb336e, cargo-fuzz 0.13.2, libfuzzer-sys 0.4.13, development profile with AddressSanitizer, seed 1701. All four campaigns completed without a crash, assertion failure, timeout or sanitizer report. The cov and ft counters include instrumented dependencies and harness code. They are not percentages of PulseDB code covered. The segment limit reached six bytes in this run, enough for two complete patch triples.

```text
{"target": "wal", "runs": 10000}
#10000	DONE   cov: 1219 ft: 1951 corp: 27/541b lim: 88 exec/s: 1428 rss: 66Mb
Done 10000 runs in 7 second(s)
{"target": "segment", "runs": 10000}
#10000	DONE   cov: 8326 ft: 14970 corp: 343/1189b lim: 6 exec/s: 84 rss: 178Mb
Done 10000 runs in 118 second(s)
{"target": "page", "runs": 10000}
#10000	DONE   cov: 634 ft: 927 corp: 43/615b lim: 43 exec/s: 5000 rss: 67Mb
Done 10000 runs in 2 second(s)
{"target": "protocol", "runs": 10000}
#10000	DONE   cov: 1594 ft: 2600 corp: 74/1275b lim: 29 exec/s: 2500 rss: 66Mb
Done 10000 runs in 4 second(s)
```

## Million-row release benchmark

| Platform | Load ms | Open ms | Reopen and check ms | Compact µs |
|---|---:|---:|---:|---:|
| Windows with tests | 24294 | 77 | 2308 | 63193 |
| Windows | 18054 | 71 | 1865 | 53463 |
| Ubuntu WSL2 | 21978 | 59 | 1212 | 41980 |

## Two readers and two writers

Median trial p95 and worst checkpoint across three 32-round trials per layout. Windows with tests overlapped the release suite. The Windows repeat and Ubuntu run were scheduled separately on the same host. These are normal storage runs outside LazyFS, with fuzz instrumentation disabled.

| Platform | Layout | Checkpoint p95 ms | Worst ms | Update p95 ms | Writer lock p95 ms | Read p95 µs |
|---|---|---:|---:|---:|---:|---:|
| Windows with tests | standard | 136.695 | 201.004 | 16.273 | 0.633 | 18 |
| Windows with tests | adaptive | 106.941 | 213.843 | 17.195 | 0.642 | 16 |
| Windows | standard | 67.976 | 112.034 | 12.181 | 0.32 | 13 |
| Windows | adaptive | 68.473 | 120.08 | 11.732 | 0.316 | 14 |
| Ubuntu WSL2 | standard | 72.321 | 90.428 | 13.841 | 0.189 | 12 |
| Ubuntu WSL2 | adaptive | 96.543 | 118.357 | 14.512 | 0.188 | 11 |

[Raw samples](pc17-lazyfs.jsonl) include the overlap run. Test contention coincided with higher Windows checkpoint latency. The isolated Linux adaptive p95 exceeded the [previous isolated measurement](pc17-recovery.md) of 80.308 ms. These test-only changes do not establish a performance improvement or a cause for that variation.

```sh
cargo test --locked --offline --release --lib --tests
cargo test --locked --offline --release --test long_storage million_rows -- --ignored --nocapture
cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

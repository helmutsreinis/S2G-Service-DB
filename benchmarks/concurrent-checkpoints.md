# Concurrent checkpoint latency

Compared with 96764ed, median trial checkpoint p95 fell 16% for standard and 19% for adaptive storage on Windows. The worst Windows standard checkpoint rose from 110 to 180 ms. Ubuntu standard p95 rose 3.5% and adaptive fell 1.3%. Both Ubuntu writer lock p95s increased. These short trials do not establish an improvement on Linux. Projected read p95 stayed within 10–15 µs.

[Raw trial summaries](concurrent-checkpoints.jsonl) label this revision candidate. Each row below shows the median of three trial results except the final column, which shows the worst individual checkpoint across all three. Each trial uses nearest-rank percentiles. Lock time sums intervals holding the writer gate and excludes time waiting for it.

| System | Layout | Revision | Wall s | Checkpoint p95 ms | Lock p95 ms | Update p95 ms | Read p95 µs | Worst checkpoint ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| windows | standard | 96764ed | 2.277 | 75.669 | 17.900 | 15.004 | 14 | 110.488 |
| windows | standard | candidate | 2.148 | 63.253 | 13.945 | 14.269 | 14 | 179.692 |
| windows | adaptive | 96764ed | 2.326 | 74.169 | 21.812 | 15.781 | 15 | 114.587 |
| windows | adaptive | candidate | 2.121 | 60.055 | 12.330 | 14.524 | 15 | 138.209 |
| ubuntu | standard | 96764ed | 3.399 | 72.743 | 11.915 | 17.314 | 11 | 90.792 |
| ubuntu | standard | candidate | 3.360 | 75.262 | 12.726 | 17.612 | 11 | 88.477 |
| ubuntu | adaptive | 96764ed | 3.388 | 77.859 | 12.741 | 17.689 | 10 | 92.663 |
| ubuntu | adaptive | candidate | 3.219 | 76.883 | 13.073 | 17.671 | 10 | 90.221 |

## Workload

Windows x64 and Ubuntu 24.04 x64 under WSL shared the same workstation. Rust 1.100.1 release builds ran sequentially, baseline first on Windows and candidate first on Ubuntu. OS caches stayed warm. Each run alternated layout order across repetitions.

Each trial seeded 48 rows with distinct 8 KiB text bodies and checkpointed. Each of 32 rounds started with a committed primer update, then released two writers, two readers and one checkpoint at a barrier. Each writer updated 12 disjoint keys, replacing the body on its first update. Each reader projected id and n 256 times, sleeping 1 ms every 16 reads. Rounds waited for all workers. Wall time includes primers, thread setup and stats collection. Request percentiles exclude primers and reader sleeps. Setup, login and final checks are outside the timer.

Across 24 trials, 768 checkpoints competed with 18,432 timed updates and 393,216 projected reads. Every trial reopened the store, checked integrity and verified all final counters and bodies. Each checkpoint sample uses the engine elapsed counter. With just 32 samples the trial p99 is its maximum.

Raw bytes sum segment and staged payload sizes, including any verified existing files. Copied bytes track continuation WAL traffic. Adaptive trials staged two payloads each. The candidate's estimated staging penalty progressed from 8,192 to 23,552 to 36,992 bytes on both systems. Both observations hit the sample ceiling, so these runs cannot distinguish higher staging costs. The baseline has no cost series. Automatic cleanup and the optional decoded budget were disabled for paired timings. Separate regression tests exercise compaction with pinned readers and decoded budget rejection and release.

## Reproduction

Copy tests/concurrent_storage.rs into a separate checkout of 96764ed for the comparison. Run the same release harness in each checkout with locked dependencies. The full compatibility suites used PULSE_PREVIOUS_SERVER and PULSE_PC16_SERVER pointing to the platform's historical server binaries.

```sh
cargo test --locked --offline --release --lib --tests
cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
cargo test --locked --offline --release --lib smoke_log -- --ignored --nocapture
cargo test --locked --offline --release --test field_storage field_benchmark -- --ignored --nocapture
```

The last two checks ran separately on the candidate. WAL p95 for 200 small and 200 full records was 3.086 and 4.799 ms on Windows and 9.109 and 12.113 ms on Ubuntu. The three adaptive field trials per platform recorded median first pass times including updates and checkpoint of 73.503 ms on Windows and 44.010 ms on Ubuntu. Each staged 589,971 new blob bytes.

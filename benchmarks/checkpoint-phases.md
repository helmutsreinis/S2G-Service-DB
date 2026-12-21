# Checkpoint phases under contention

Across two rounds, Windows median trial checkpoint p95 fell 6.9% for standard storage and 12.3% for adaptive storage. Ubuntu p95 increased 4.5% and 2.8% respectively. Writer lock p95 increased in all four comparisons, especially on Ubuntu adaptive. Using data sync for subsequent WAL appends did not demonstrate a Linux speedup. The Windows standard p95 direction changed between rounds. Do not extrapolate these short runs to sustained throughput.

[Raw trial summaries and phase samples](checkpoint-phases.jsonl)

| System | Layout | Revision | Wall s | Checkpoint p95 ms | Lock p95 ms | Update p95 ms | Read p95 µs | Worst checkpoint ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| Windows | standard | 34ff1c8 | 2.303 | 70.847 | 17.158 | 15.156 | 16.5 | 81.482 |
| Windows | standard | candidate | 2.273 | 65.963 | 19.692 | 15.361 | 16 | 412.227 |
| Windows | adaptive | 34ff1c8 | 2.335 | 74.662 | 16.568 | 15.488 | 17 | 118.028 |
| Windows | adaptive | candidate | 2.208 | 65.444 | 17.563 | 15.434 | 16.5 | 81.105 |
| Ubuntu | standard | 34ff1c8 | 3.155 | 55.186 | 12.270 | 16.492 | 12 | 73.097 |
| Ubuntu | standard | candidate | 3.149 | 57.669 | 12.701 | 16.505 | 12 | 76.459 |
| Ubuntu | adaptive | 34ff1c8 | 3.037 | 53.899 | 12.365 | 16.503 | 11 | 80.639 |
| Ubuntu | adaptive | candidate | 3.136 | 55.419 | 16.311 | 16.791 | 12 | 108.093 |

## Slowest checkpoint per candidate configuration

| System | Layout | Total ms | Through staging ms | File sync within staging ms | Continuation sync ms | Publish ms |
|---|---|---:|---:|---:|---:|---:|
| Windows | standard | 412.227 | 34.286 | 19.382 | 15.208 | 355.237 |
| Windows | adaptive | 81.105 | 46.476 | 15.647 | 15.061 | 13.533 |
| Ubuntu | standard | 76.459 | 51.143 | 14.123 | 13.186 | 6.123 |
| Ubuntu | adaptive | 108.093 | 43.820 | 19.897 | 42.542 | 10.867 |

The 412 ms Windows stall spent 355 ms in manifest installation under the writer lock. Installation includes the move, file and directory barriers and WAL activation. We cannot attribute the delay to an individual call. The second Windows standard run peaked at 66 ms. Ubuntu's slowest adaptive checkpoint spent comparable time in staging and continuation sync. Separate time measurements for publication substeps and WAL versus directory sync would help isolate these delays.

The raw phases_us arrays use the five timing columns above in order, in microseconds. Staging includes the initial cut and private file sync. Remaining elapsed time includes work such as WAL copying, advancing the view and waiting for locks. Lock time measures intervals held. Some phases overlap the lock. The adaptive migration allowance after two staged files varied across runs instead of always reaching the same capped estimate. The workload provides too few migration samples to establish long-term placement quality.

## Reproduction and scope

The [concurrent workload](concurrent-checkpoints.md) uses 48 rows, two writers, two readers and 32 checkpoint rounds per trial. Each release harness alternated layouts across three repetitions. Windows x64 and Ubuntu 24.04 x64 under WSL shared the workstation. Rust release builds used locked dependencies, local temporary stores and warm OS caches. Both previous binaries were preserved before rebuilding. No timed jobs overlapped.

Round one ran Windows baseline, Ubuntu baseline, Ubuntu candidate and Windows candidate. Development and release tests occurred between baseline and candidate measurements. After a Windows publication spike we repeated the exercise with the candidate first, then the baseline, reversing the order of the four runs. Both rounds are included. These are small synthetic workloads with considerable run-to-run variance.

The table reports the median of six trial results per cell, averaging the middle two. Percentiles use nearest rank within each trial. The maximum spans all six trials. Across 48 trials the harness checked 1,536 checkpoints, 36,864 timed updates and 786,432 projected reads. All trials checked the reopened contents and integrity. The timing workload excludes automatic pack cleanup. Separate regression tests exercise pressure and compaction with 4,508 live rows, incremental page reuse, consolidation, a pinned snapshot, cleanup and reopen. The upper compaction limits are policy bounds, not measured capacity.

Run the following on each revision using the platform's historical server fixtures for PULSE_PREVIOUS_SERVER and PULSE_PC16_SERVER. The candidate adds phase capture to the existing harness. The previous binary lacks phase counters.

```sh
cargo test --locked --offline --release --lib --tests
cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

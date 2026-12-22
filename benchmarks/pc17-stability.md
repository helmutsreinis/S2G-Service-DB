# PC17 stabilization checks

Local changes based on 6ad2191. The PC17 ceiling, original samples and pinned digest are unchanged. [Reproduction and scope](../docs/pc17.md).

## Randomized cache loss

Ubuntu 24.04 on WSL2, ext4 backing files, LazyFS 3edad01, seed 1701. All four fixed checks passed. The additional campaign ran 2,000 separate mounts with two concurrent writers. Each writer recorded successful replies outside the faulting mount. The verifier compared rows and stored responses against these receipts before retrying.

| Injected event | Cases | Automatic recoveries | Refusals |
|---|---:|---:|---:|
| Before / after a WAL write | 344 / 341 | 685 | 0 |
| Before / after a WAL sync | 349 / 321 | 670 | 0 |
| Split WAL write | 645 | 420 | 225 |
| Total | 2,000 | 1,775 | 225 |

| Observed state | Acknowledged writes verified | Result |
|---|---:|---|
| Complete frames | 24,293 | Opened directly |
| Incomplete tail | 6,850 | Archived the exact suffix, then reopened |
| Invalid header or checksum | 3,900 | Refused inspection and writable open. The original WAL remained unchanged. A separate copy of the complete prefix contained all expected receipts. |

All 35,043 recorded acknowledgements were accounted for. **225 stores required intervention.** The prefix checks are evidence about the synthetic workload only. They do not prove that removing damaged data is safe. All verified stores or prefix copies also passed pending delivery counts, idempotent retry, another write, checkpoint and reopen. No test mount remained.

The pilot caught two assumptions in the runner. Splitting a group in half can land exactly between two complete frames. A FUSE request can also persist a later fragment and leave an interior gap. The final runner checks the actual bytes and the LazyFS fragment log. The campaign sampled writes and syncs on the initial WAL. It did not randomize every filesystem call or involve a physical power cut.

## Guest kernel loss and metadata ordering

Ubuntu kernel 6.8.0-31, QEMU 8.2.2 TCG, fresh 64 MiB ext4 images. Each writer stopped at the specified boundary. The harness terminated that guest without an orderly unmount and booted a new guest to recover the journal. Counts are from the first series, before PulseDB opened the recovered store.

| Stop or replay point | Block requests | Active markers | Private markers |
|---|---:|---:|---:|
| Before manifest move | 139 | 2 | 1 |
| Immediately after move, before directory sync | 140 | 2 | 1 |
| After directory sync | 144 | 3 | 0 |
| Previous flush of the last trace | 142 | 2 | 1 |

The unflushed rename rolled back in both series. The second series recorded 140, 140, 143 and 141 block requests with the same marker counts as the first. The same receipt, row, packed fields and pending delivery survived both visible outcomes. Each full write trace reconstructed the cut image byte for byte. The previous-flush image passed the same verifier. This is guest-level block replay with QEMU. Native device-mapper replay, controller faults, Windows kernel loss and physical power cuts remain untested.

## Decoder, SQL and session checks

The prior build completed 50,000 runs per decoder target with AddressSanitizer. WAL, segment, page and protocol took 46, 251, 13 and 12 seconds respectively. The segment limit reached 110 bytes, with a longest saved input of 98 bytes. The harness consumes at most 32 three-byte patches on a whole PC17 image. Bytes beyond 96 add no operations. The new runner seeds a full patch list and caps this target at 96 bytes.

The following are short local smoke tests with Linux nightly Rust, cargo-fuzz 0.13.2 and AddressSanitizer. The table uses the last completed run for each target, including repeats after harness changes.

| Target | Seed | Executions | Seconds |
|---|---:|---:|---:|
| WAL | 1701 | 16,249 | 31 |
| PC17 segment | 920017 | 3,819 | 61 |
| Row / index page | 1701 | 142,817 | 31 |
| Single protocol frame | 1701 | 80,702 | 31 |
| SQL | 920017 | 18,986 | 121 |
| Session | 920017 | 56 | 122 |

No campaign reported a crash, assertion failure, timeout or sanitizer error. Execution counts include corpus initialization and short inputs. The session harness performs a real login on a disposable fixture, uses an in-memory stream and checks committed state after disconnect by reopening the WAL. It does not exercise TLS. Session throughput is low. Multi-hour campaigns and sustained coverage growth remain to be demonstrated.

## Local release checks

The locked workspace release suite passed on Windows (320 passed, 9 ignored) and Ubuntu 24.04 on WSL2 (319 passed, 11 ignored). The Windows adapter adds a test on Windows. The two Linux filesystem tests are opt-in. Both suites ran the format contract using separate historical executables from f433966 and 92a936d. Clippy passed with warnings denied and the verification feature enabled on both platforms. Both workflows passed actionlint 1.7.12.

The initial CI rehearsal reused a PC16 executable when Cargo shared an output directory across both historical builds. The format test caught the mismatch. The workflow now builds into separate directories, rejects identical executables and checks the original frozen images as well as rewritten stores and backups. The hosted workflows have not run from this local checkout.

The opt-in ext4 launcher passed two local loopback start, health and shutdown cycles and a subsequent integrity check. It refused the Windows-mounted checkout. No external deployment was performed.

## Million-row adaptive store

The load includes 20 periodic checkpoints and reclamation. The first open starts automatic maintenance. After compacting a pack and checking 10,000 point reads, the test closes the store again. The last column includes a fresh open, login, full integrity scan and checks of selected values.

| Platform | Load ms | Open ms | Compaction ms | Point read p95 µs | Reopen and verify ms |
|---|---:|---:|---:|---:|---:|
| Windows | 18,735 | 76 | 55.863 | 39 | 1,990 |
| Ubuntu WSL2 | 24,302 | 60 | 43.420 | 11 | 1,204 |

## Concurrent checkpoints

Two writers and two readers shared one disposable store per trial. Each round had a fresh checkpoint, 24 concurrent updates and 512 point reads. Every trial reopened and checked all 48 final rows. These runs used ordinary filesystems on the same host, one benchmark at a time, outside LazyFS and without sanitizer instrumentation. Each p95 is the median of three trial p95 values. Worst is the single slowest checkpoint across those trials.

| Platform | Rounds per trial | Layout | Checkpoint p95 ms | Worst ms | Update p95 ms | Lock held p95 ms | Read p95 µs |
|---|---:|---|---:|---:|---:|---:|---:|
| Windows | 32 | Standard | 71.011 | 115.964 | 11.742 | 0.323 | 15 |
| Windows | 32 | Adaptive | 70.583 | 312.016 | 12.243 | 0.338 | 16 |
| Windows | 96 | Standard | 75.204 | 174.497 | 11.771 | 0.383 | 17 |
| Windows | 96 | Adaptive | 85.013 | 214.393 | 13.215 | 0.380 | 16 |
| Ubuntu WSL2 | 96 | Standard | 75.563 | 87.258 | 12.742 | 0.164 | 12 |
| Ubuntu WSL2 | 96 | Adaptive | 80.321 | 102.084 | 13.233 | 0.172 | 11 |

The three Windows 32-round adaptive p95 values were 70.583, 68.692 and 288.141 ms. The last trial prompted the 96-round repeat. The original 312.016 ms checkpoint spent 87.181 ms staging, 68.878 ms syncing the continuation and 96.155 ms publishing. Its writer lock was held for 0.344 ms. The repeat still had occasional long delays.

### Where slow checkpoints spent time

For each 96-round configuration, compare the slowest 15 of 288 checkpoints with the remaining 273. The table gives group means in milliseconds. Lock wait combines the cut, copy, catch-up and handoff waits. Lock held measures the checkpoint's own critical sections.

| Platform and layout | Elapsed, other | Elapsed, slow | Lock wait, other | Lock wait, slow | Lock held, other | Lock held, slow |
|---|---:|---:|---:|---:|---:|---:|
| Windows standard | 59.270 | 92.036 | 6.858 | 11.669 | 0.325 | 0.322 |
| Windows adaptive | 58.161 | 106.502 | 8.360 | 22.361 | 0.271 | 0.332 |
| Ubuntu standard | 51.666 | 79.085 | 18.056 | 45.398 | 0.120 | 0.126 |
| Ubuntu adaptive | 54.066 | 83.596 | 18.993 | 46.807 | 0.123 | 0.139 |

On Ubuntu adaptive, the slower group averaged 29.53 ms longer. Waiting to acquire the writer lock accounted for 27.81 ms of that difference, mostly during copying (+10.66 ms) and catch-up (+15.55 ms). The measurements do not identify what the competing writer or scheduler was doing. On Windows adaptive, staging (+20.44 ms, including the cut wait) and continuation sync (+10.44 ms) were also substantial. The Ubuntu adaptive result was below the [earlier 32-round result](pc17-lazyfs.md) of 96.543 ms. The different run lengths and host variability prevent a speedup claim.

[Raw measurements](pc17-stability.jsonl) include the two million-row runs and all 1,344 checkpoint samples. The `phases_us` array follows [the test harness](../tests/concurrent_storage.rs) in this order. The first 17 entries use microseconds. The final entry counts mirrored commits. Several phases overlap, as described in [operations](../docs/operations.md#adaptive-row-pages-and-shared-memory).

```text
elapsed, stage, file_sync, continuation_sync, publish, manifest_move,
manifest_flush, manifest_dir, initial_wal, initial_dir, locked_sync,
lock_held, cut_wait, copy_wait, catchup_wait, handoff_wait, tail_sync, mirrored_commits
```

```sh
cargo test --locked --release --workspace --lib --tests
cargo test --locked --release --test long_storage million_rows -- --ignored --nocapture
PULSE_BENCH_ROUNDS=96 cargo test --locked --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

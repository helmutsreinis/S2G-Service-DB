# PC17 verification

On Windows and Ubuntu 24.04 under WSL2, 314 release tests passed per platform, followed by the million-row and concurrent storage benchmarks. The final runs used PULSE_FUZZ_SEED=920017 and PULSE_FUZZ_CASES=10000 across five seed families per platform. Windows also ran the frozen 92a936d reader against the new checkpoints and backups. See the [recovery contract and limitations](../docs/pc17.md).

## Million rows

| Platform | Load ms | Open ms | Reopen and check ms | Compact µs |
|---|---:|---:|---:|---:|
| Windows | 18756 | 75 | 1996 | 53553 |
| Ubuntu WSL2 | 28143 | 66 | 1350 | 47789 |

## Concurrent checkpoints

Each layout ran three 32-round trials with two writers and two readers. Columns show the median of trial p95s and the maximum checkpoint across all trials. Both platforms shared a host. The initial runs overlapped other work. The Ubuntu repeat ran after Windows finished.

| Platform | Layout | Checkpoint p95 ms | Worst ms | Update p95 ms | Writer lock p95 ms | Read p95 µs |
|---|---|---:|---:|---:|---:|---:|
| Windows | standard | 69.601 | 134.288 | 12.269 | 0.298 | 14 |
| Windows | adaptive | 67.553 | 76.157 | 10.806 | 0.307 | 15 |
| Ubuntu WSL2 | standard | 102.338 | 128.509 | 15.565 | 0.211 | 15 |
| Ubuntu WSL2 | adaptive | 104.853 | 398.844 | 15.44 | 0.459 | 14 |
| Ubuntu WSL2 repeat | standard | 75.235 | 106.88 | 14.944 | 0.218 | 13 |
| Ubuntu WSL2 repeat | adaptive | 80.308 | 106.421 | 14.964 | 0.201 | 11 |

The last initial adaptive Linux trial had a 386.847 ms checkpoint p95. Its worst checkpoint spent 158.200 ms on continuation sync and 78.559 ms on the manifest directory barrier. The isolated repeat did not reproduce the spike. The comparison cannot identify a cause or establish a speedup.

[Raw samples](pc17-recovery.jsonl) include the original runs and repeat. The phase array follows tests/concurrent_storage.rs in microseconds. Overlapping phases are not additive.

```sh
cargo test --locked --offline --release --lib --tests
cargo test --locked --offline --release --test long_storage million_rows -- --ignored --nocapture
cargo test --locked --offline --release --test concurrent_storage -- --ignored --nocapture --test-threads=1
```

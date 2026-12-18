# Varied index keys, storage limits and online cleanup

The updated engine built an index on 32,768 varied keys in **106 ms** with **7.24 MiB** of peak scratch. The previous version took 117 ms and 9.26 MiB. Eight simultaneous transactions saved 16.65 MiB of peak scratch. Their sampled resident memory grew by 0.29 MiB.

## Index creation and recovery

Values are medians of three trials per version, except for one constrained trial per version. Links open the raw JSON Lines. The baseline is [4a167b4](https://github.com/helmutsreinis/S2G-Service-DB/commit/4a167b40fa7832d7eb6da6efdcaf6ae776071294). Both versions used the same [driver](../examples/index_build.rs), LZ4 support, two sort slots per store and the same accounting of live file lengths. Temporary and metadata quotas were unset for the comparison.

| Rows and key pattern | Build ms, before → after | Reopen ms | Peak scratch MiB | Scratch written MiB | Completed files MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32,768 × 256 varied [before](limits-varied-before.jsonl) / [after](limits-varied-after.jsonl) | 117.29 → 105.91 | 29.37 → 22.81 | 9.26 → 7.24 | 15.59 → 11.73 | 8.48 → 6.38 |
| 32,768 × 256 printable ASCII [before](limits-ascii-before.jsonl) / [after](limits-ascii-after.jsonl) | 134.17 → 124.95 | 25.23 → 24.87 | 9.40 → 9.40 | 15.75 → 15.75 | 8.65 → 8.65 |
| 65,536 × 528 repetitive [before](limits-wide-before.jsonl) / [after](limits-wide-after.jsonl) | 211.15 → 153.32 | 50.37 → 49.60 | 2.08 → 2.08 | 2.08 → 2.08 | 1.17 → 1.17 |
| 131,072 × 256 varied, 128 MiB limit [before](limits-scale-before.jsonl) / [after](limits-scale-after.jsonl) | 400.43 → 386.02 | 88.30 → 80.99 | 38.19 → 30.03 | 67.68 → 50.91 | 33.93 → 25.53 |

Varied keys use a permuted numeric prefix and deterministic uppercase suffixes. They have few repeated substrings. The new page dictionary needs at most 64 distinct byte values including framing and primary keys. A separate control drew suffix bytes from 94 printable ASCII characters. Peak scratch and total writes were identical across versions in that control. JSON escaping adds some bytes to those keys. Repetitive keys already compressed well with LZ4. All workloads now skip unrelated JSON fields in single-column disk scans. These trials measure the combined changes. Reopen includes checkpoint verification and replay before login. All ten updated single-build trials reused their verified run and wrote zero new scratch bytes during recovery.

| Workload | RSS after build MiB, before → after | Next checkpoint ms | 4,096 covering probes ms | Probe p99 µs |
| --- | ---: | ---: | ---: | ---: |
| Varied | 6.39 → 6.80 | 86.66 → 89.29 | 41.44 → 36.61 | 37.66 → 29.61 |
| Printable ASCII | 6.64 → 6.64 | 81.93 → 83.30 | 36.19 → 37.91 | 29.72 → 32.13 |
| Repetitive | 8.13 → 8.50 | 243.65 → 238.60 | 73.89 → 67.14 | 43.55 → 38.77 |
| Constrained | 7.86 → 8.06 | 3,142.84 → 813.29 | 63.61 → 84.64 | 35.61 → 58.79 |

The constrained run materialized 35,389,440 durable index bytes and verified 131,072 rows. Peak child RSS through integrity rose from 28.86 to 29.56 MiB. The slower probes and the unusually long baseline checkpoint are single observations. Repeat under controlled I/O before attributing either result. The address-space limit applies separately to each process and excludes the OS file cache.

### Eight overlapping builds

Each of eight sessions built the varied index on a private snapshot, checked one result and held the completed run open until all workers finished. All rolled back. The driver verified that scratch returned to zero and that no membership became visible. Two workers could sort at a time. Wall time includes admission, lookup and a sampling interval. This measures contention among private builds.

| Median per trial | [Before](limits-pressure-before.jsonl) | [After](limits-pressure-after.jsonl) |
| --- | ---: | ---: |
| All eight completed, ms | 393.21 | 364.84 |
| Peak scratch, MiB | 69.30 | 52.64 |
| Scratch written, MiB | 124.69 | 93.80 |
| Sampled peak RSS, MiB | 31.14 | 31.42 |
| Growth over pre-barrier RSS, MiB | 7.63 | 7.88 |

The sampler read process RSS about every 2 ms, yielding 170–185 samples per trial. Short peaks can be missed. The new accounting recorded a median 660,162 peak bytes for key versions and page directories across the eight sessions. This metric excludes allocator and map overhead, sort buffers, catalog data and history. It cannot be used as an RSS limit.

## Online reclamation with quotas

The [cleanup driver](../examples/storage_limits.rs) created 2,048 rows in 128-row batches, retained 64 events, built one secondary index, checkpointed, held a read transaction open and performed 12 updates with checkpoints. Each row has a 256-byte label and a 1,024-byte body. The page cache was 1 MiB and the dirty body budget was zero. In [all three trials](limits-gc.jsonl) the engine peaked at 3,125,556 bytes against an 8 MiB temporary quota and 144,071 bytes against a 2 MiB metadata quota. Both budgets recorded zero refusals. The [failure tests](../tests/storage_limits.rs) cover denials, rollback, recovery and release.

| Stage | Store bytes | Bytes removed | Median apply time |
| --- | ---: | ---: | ---: |
| Before cleanup | 10,585,274 | 0 | — |
| While old reader was open | 9,766,660 | 818,614 | 77.47 ms |
| After old reader closed | 6,451,473 | 3,315,187 | 25.72 ms |

Cleanup removed 39.05% of top-level regular file lengths. The preview changed no files. The first pass retained the old snapshot and all dependencies of the latest two checkpoints. A separate reader repeatedly fetched the current row through the first pass, completing 22,988 to 130,854 reads per trial with observed maxima of 1.07–1.64 ms. This was a closed loop without an offered rate. First-pass elapsed times ranged from 69.92 to 442.61 ms. The second pass released the pinned generation, leaving 3,315,155 bytes of older dependencies protected. A third pass removed zero bytes. Every reopen verified the updated row and all 2,048 records.

## Native server checks

The release clients used loopback TLS with a pinned reader, an online checkpoint and a restart after process termination. All six trials verified the changed keys and reported zero errors and conflicts. The figures are medians of three trials per platform. Scheduled latency includes delays before dispatch. With 40 requests, the Linux p99 represents the slowest observed request.

| Platform and workload per trial | Offered / achieved ops/s | Scheduled p50 / p95 / p99 ms | Checkpoint ms | Reopen ms | WAL growth bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Windows](limits-native-windows.jsonl), 8 clients, 600 reads and 600 updates, two indexes | 500 / 498.80 | 5.70 / 13.44 / 16.77 | 79.66 | 24 | 108,768 |
| [Ubuntu on WSL](limits-native-wsl.jsonl), 2 clients, 40 updates, no secondary index | 100 / 100.52 | 7.63 / 12.93 / 16.58 | 49.97 | 1 | 7,354 |

Use the [native load commands and budgets](lookups.md#native-server-checks). Server RSS was unavailable for these trials. They check scheduled traffic and checkpoint recovery separately from the cleanup experiment.

## Method and reproduction

Ubuntu 24.04 on WSL used the [development host](README.md), an ext4 virtual disk, Rust 1.100.1, the system allocator and optimized embedded builds. The baseline ran first. OS caches stayed warm. Index trials used fresh temporary stores, durable writes, 256-row transactions, 1,024 retained changes, checkpoints every 16,384 rows, 4 MiB each for cache and recent bodies, and a new process after ingest. After the build and reopen checks, each single-build trial checkpointed and verified three sets of 4,096 indexed probes on independent opens, then full integrity. Timed probes use one outstanding request. Disk readings exclude allocation granularity and file cache. CPU, allocator calls, instrumentation overhead and physical device traffic were unmeasured.

Run these commands from each version in Bash. Only the current release includes the final cleanup example.

```sh
cargo build --locked --release --no-default-features --example index_build
exe=target/release/examples/index_build
"$exe" 4096 256 0 varied >/dev/null
for i in 1 2 3
do
    "$exe" 32768 256 0 varied
done
for i in 1 2 3
do
    "$exe" 65536 528
done
for i in 1 2 3
do
    "$exe" 32768 256 8 varied
done
(ulimit -v 131072 && "$exe" 131072 256 0 varied)
cargo build --locked --release --no-default-features --example storage_limits
for i in 1 2 3
do
    target/release/examples/storage_limits
done
```

To reproduce the ASCII control in a disposable copy of each version, change only the suffix generator. The control ran separately, with some overlap with the end of release verification. Treat timing differences there as exploratory.

```sh
sed "s/b'A' + (x % 26)/b'!' + (x % 94)/" examples/index_build.rs > examples/index_ascii.rs
cargo build --locked --release --no-default-features --example index_ascii
exe=target/release/examples/index_ascii
"$exe" 4096 256 0 varied >/dev/null
for i in 1 2 3
do
    "$exe" 32768 256 0 varied
done
```

The next experiment should bound verification work per cleanup pass and measure scheduled read and write latency while multiple large generations are retired. The first-pass timing spread makes stalls during verification and directory sync worth measuring separately.

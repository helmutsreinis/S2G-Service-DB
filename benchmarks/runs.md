# Temporary space, index recovery and concurrent builds

On 65,536 rows with repetitive 528-byte keys, median peak temporary space fell from **67.75 to 2.08 MiB** and median reopen time fell from **363.55 to 46.51 ms**. The build took half as long. Less compressible keys reduced the space savings and took longer to sort. Eight simultaneous requests used less resident memory but took slightly longer to finish together.

## Single build and recovery

Each row links to raw JSON Lines. Measurements are medians of three trials per version except for one constrained trial per version. Times are milliseconds. Reopen includes verifying the existing checkpoint and replaying the index definition before any subsequent checkpoint. It excludes login.

| Rows and key pattern | Baseline build | New build | Baseline reopen | New reopen | Baseline peak scratch, MiB | New peak scratch, MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 65,536 × 16 bytes, repeated [before](runs-short-before.jsonl) / [after](runs-short-after.jsonl) | 103.22 | 102.96 | 109.35 | 24.36 | 3.75 | 0.78 |
| 65,536 × 528 bytes, repeated [before](runs-wide-before.jsonl) / [after](runs-wide-after.jsonl) | 370.49 | 185.28 | 363.55 | 46.51 | 67.75 | 2.08 |
| 32,768 × 256 bytes, varied [before](runs-varied-before.jsonl) / [after](runs-varied-after.jsonl) | 96.28 | 124.78 | 99.56 | 23.81 | 16.88 | 9.26 |
| 270,336 × 528 bytes, repeated, 128 MiB limit [before](runs-scale-before.jsonl) / [after](runs-scale-after.jsonl) | 1,897.78 | 816.09 | 1,910.57 | 178.70 | 279.47 | 8.66 |

| Workload | Scratch writes MiB, before → after | Completed run MiB, before → after | RSS after build MiB, before → after | First checkpoint ms, before → after |
| --- | ---: | ---: | ---: | ---: |
| Short | 3.75 → 0.95 | 1.88 → 0.63 | 6.45 → 5.70 | 42.10 → 40.31 |
| Wide | 101.63 → 2.08 | 33.88 → 1.17 | 6.87 → 8.12 | 235.94 → 227.05 |
| Varied | 16.88 → 15.59 | 8.44 → 8.48 | 6.26 → 6.52 | 81.09 → 84.15 |
| Constrained | 558.94 → 11.74 | 139.73 → 4.97 | 8.31 → 11.69 | 916.62 → 833.62 |

All ten updated single-build runs reused a verified PR01 file and wrote zero new scratch bytes during recovery. Missing or damaged files require a rebuild. The [recovery tests](../tests/run_recovery.rs) check correctness on those paths. Their timings are outside this comparison. Normal checkpoint and backup operations still materialize the full durable index.

The wide workload wrote 19 intermediate runs and merged once, compared with 23 runs and four merges before. The varied workload saved 45% of peak temporary space despite a 29.6% increase in build time. Its input files released 7,449,840 bytes during the merge. Total bytes written declined only 7.6%. The final directory added enough overhead to make the completed run slightly larger. Space and latency depend on the input distribution.

The constrained trial wrote 146,522,112 durable index bytes under a 128 MiB virtual address-space limit per process. The updated engine used 79 intermediate runs and three merges. Peak child RSS through creation rose from 23.51 to 23.76 MiB. Peak through the final integrity check fell from 36.61 to 34.53 MiB. The limit excludes OS page caches and other processes.

The short-key median for 4,096 covering probes after checkpointing moved from 28.65 to 28.21 ms. Wide-key probes moved from 61.50 to 66.70 ms. The widest spread in the new varied-key checkpoint runs was 76.01 to 307.50 ms. Three trials are insufficient to attribute that variance or establish production latency.

## Eight overlapping builds

Each of eight sessions began a private transaction on the same populated table, waited at a barrier and created the same secondary index on 32,768 repetitive 528-byte keys. Each verified a lookup. All completed indexes remained open until the last worker returned. The driver rolled all eight back and checked that scratch use reached zero and no new membership became visible. These are simultaneous requests with private results. They do not measure eight successful competing DDL commits.

| Metric | [Before](runs-pressure-before.jsonl) | [After](runs-pressure-after.jsonl) |
| --- | ---: | ---: |
| Median peak sampled RSS, MiB | 42.42 | 35.54 |
| Median per-trial increase over pre-barrier RSS, MiB | 19.13 | 12.13 |
| Median peak live scratch, MiB | 176.69 | 5.26 |
| Scratch bytes written, MiB | 406.50 | 8.01 |
| Median time to finish all builds and probes, ms | 340.23 | 364.54 |

Two active sorters served eight requests. Six waited in each trial. The 36.6% reduction in incremental RSS came with a 7.1% increase in total elapsed time. The driver sampled Linux VmRSS every two milliseconds plus scheduler and read overhead, collecting 135–173 samples per run. It took the initial reading after all logins and thread creation. Sampling can miss transient peaks. Allocator retention, thread stacks, login memory, held directories and query pages are included in RSS. The admission limit only bounds active sorters per open store.

## Native server regression checks

The [native load driver](../src/bench.rs) started a sibling release server with an empty PATH. It held a snapshot open, requested a checkpoint midway through scheduled loopback TLS traffic, killed the process, reopened the store and verified the events and changed keys. All six trials completed with zero conflicts and errors. The workloads differ across platforms and exercise recovery under traffic separately from the embedded index measurements.

| Platform | Work per trial | Median ops/s | Median scheduled p99, ms | Median checkpoint, ms |
| --- | --- | ---: | ---: | ---: |
| [Windows](runs-native-windows.jsonl) | 8 clients, 600 primary-key reads, 600 updates, two secondary indexes, 500 requests/s | 497.68 | 18.01 | 69.22 |
| [Ubuntu on WSL](runs-native-wsl.jsonl) | 2 clients, 40 updates, no secondary index, 100 requests/s | 100.67 | 15.50 | 48.51 |

Each platform ran three trials. Scheduled latency includes delays before dispatch. With 40 requests the Linux p99 is the slowest observed request. To reproduce, use the [same arguments and budget settings as the previous native checks](lookups.md#native-server-checks).

## Method and reproduction

The baseline is [4595800](https://github.com/helmutsreinis/S2G-Service-DB/commit/45958009536130f9eb3bf82b1486d487b09c8d5a). Both versions used the updated [embedded driver](../examples/index_build.rs), the same [development host](README.md), Rust and Cargo 1.100.1, x86_64-unknown-linux-gnu release builds with default features disabled, the system allocator, Ubuntu 24.04 on WSL with 12 logical CPUs and about 16 GiB guest RAM, and an ext4 virtual disk. OS file caches stayed warm. Durable commits remained enabled. Each series ran sequentially after a small warmup. The baseline ran first. There was no network transport.

Every trial creates a fresh synthetic store. Rows have a seven-digit ID, permuted seven-digit SKU prefix, integer tag and 512-byte body. The SKU suffix is either repeated lowercase s or deterministic uppercase characters generated by xorshift. The driver commits every 256 inserts, checkpoints every 16,384 rows and retains 1,024 change events. The page cache and recent row budgets are 4 MiB each. A new process opens the populated table and runs CREATE INDEX. Single-build trials check a lookup, close, reopen without a checkpoint, check another lookup, checkpoint, then verify all 12,288 probes across three fresh read-only opens and inspect the full store.

Scratch measurements sum file lengths. The baseline counted completed files including overlapping input and output runs. New counters also include in-progress writes, directory bytes and successful truncations. The baseline can miss brief peaks during simultaneous builds. These measurements exclude row spill, durable generations, WAL, filesystem allocation granularity and OS cache. CPU time, device I/O, individual allocator calls and actual free space on the physical host were unmeasured.

Run from Bash on a disk-backed temporary volume. To repeat the baseline, copy the updated driver into a separate checkout of the linked commit and use the same commands.

```sh
cargo build --locked --release --no-default-features --example index_build
exe=target/release/examples/index_build
"$exe" 4096 528 >/dev/null
for i in 1 2 3
do
    "$exe" 65536 528
done
(ulimit -v 131072 && "$exe" 270336 528)
for i in 1 2 3
do
    "$exe" 32768 528 8
done
for i in 1 2 3
do
    "$exe" 32768 256 0 varied
done
for i in 1 2 3
do
    "$exe" 65536 16
done
```

The next experiment should vary the number of admitted sorters and truncate interval with mixed key widths, concurrent readers and small temporary volumes. Measure the slowest waiting build and foreground read latency alongside peak file lengths and RSS.

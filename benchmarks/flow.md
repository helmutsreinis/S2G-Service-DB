# Blob directory synchronization and sustained writes

The [baseline](https://github.com/helmutsreinis/S2G-Service-DB/commit/ac0fd6852c66cbd717cc0f2ceec17ca2b95558c7) already reused WAL prefixes and sorted filenames. This comparison measures fewer directory barriers, a compact window that can absorb writer updates, and a time budget for adaptive maintenance. The on-disk format and the requirement to sync before acknowledging a durable write are unchanged.

## Directory stalls

The [blob driver](../examples/blob_churn.rs) commits 128 distinct external strings in four transactions, checkpoints twice and rolls back another 128 inserts. A sorted sweep removes all 128 unreferenced files. The driver reopens the store, verifies every live payload and checks for unexpected leftovers. Median times are in milliseconds. Each column covers four fresh stores and includes every outlier.

| Metric | [ac0fd68, 4 names](flow-before-batch.jsonl) | [Updated, 4 names](flow-after-batch.jsonl) | [Updated, 32 names](flow-after-batch32.jsonl) |
| --- | ---: | ---: | ---: |
| Initial insert time | 1,695.14 | 1,038.72 | 1,878.58 |
| Directory barriers for initial writes | 128 | 4 | 4 |
| Cleanup calls | 64 | 64 | 8 |
| Directory barriers during cleanup | 120 | 60 | 8 |
| Total cleanup time | 737.10 | 417.12 | 72.52 |
| Cleanup time in directory sync | Uninstrumented | 395.51 | 60.77 |
| Per-call p99 | 17.66 | 9.61 | 10.26 |
| Filename bytes | 16,384 | 8,192 | 8,192 |

At the same page size median cleanup time fell **43.4%**. The baseline performs one directory sync per newly installed payload, counted here from its write path and the 128 distinct names. The updated engine measures the four directory barriers directly. Each file still has its own file sync. Sixty of the 64 pages delete at least one file. With no pending generation work those pages now need only the final directory barrier.

Directory sync still accounts for most elapsed time. The slowest updated four-name run took 2,312.68 ms, including 2,288.07 ms in directory sync. Its longest call took 154.97 ms. That run was slower than every baseline run. The separate 32-name setting illustrates how to reduce the number of mandatory final flushes for this fixture. It changes only cleanup. Initial insert time varied even though that phase was identical for the two updated settings. The larger pages ran last in each round.

## Concurrent blob writes

For this workload the driver creates 64 live and 64 rolled-back payloads. It adds 32,768 empty files with deterministic SHA-256 names to stress directory enumeration and metadata checks. These are deliberately too short to delete. They do not model 32,768 full-size payloads. The driver then adds 64 real external values, alternating 32 inserts immediately before cleanup calls with 32 on a concurrent thread. The OS determines actual overlap. It retries the same cursor on deferral. It checks all 128 live rows and payloads, exactly 64 removals and all 32,768 short files after restart.

| Median per store | [ac0fd68](flow-before-churn.jsonl) | [Updated](flow-after-churn.jsonl) |
| --- | ---: | ---: |
| Directory walks | 38 | 7 |
| Entries visited | 1,251,078 | 230,441 |
| Peak filename bytes | 262,144 | 262,144 |
| Calls served from the window | 105 | 122 |
| Whole-page deferrals | 14 | 0 |
| Cleanup directory barriers | 126 | 56 |
| Cumulative cleanup time, ms | 2,046.50 | 1,053.25 |
| Wall time including writers, ms | 3,132.57 | 2,099.09 |
| Cleanup p99, ms | 39.12 | 35.13 |
| Writer p99, ms | 85.87 | 86.33 |

The window can now hold 8,192 binary digests in 256 KiB. It merged 18 names per trial. Entries visited fell **81.6%** and wall time fell **33.0%**. The 64-sample writer p99 is its maximum and showed no improvement. The window charge excludes the bounded 32 KiB journal, active candidate set, transient allocations and allocator overhead. More than 1,024 touches between checks can force another walk or defer removal. A cursor can pass new names that sort earlier, so schedule a fresh sweep after heavy churn.

## Sustained overload

The [scheduled driver](../examples/shared_disk.rs) opens three stores on one filesystem. Each store has 4,096 rows with 8 KiB bodies, a primary key, 64 retained events, a 1 MiB page cache and a 2 MiB dirty budget. Each store has a dedicated writer issuing 360 distinct durable updates at 6 ms intervals. A second session starts a full checkpoint and retirement of seven old generations 50 ms into the trace. All 1,080 writes are verified individually after reopen. The overall offered rate is 500 updates/s. No deadlines move when dispatch is late.

Adaptive uses a 5 ms local target. Hybrid adds a shared disk lock with a 20 s admission limit. Both revisions use the same settings. The updated scheduler distinguishes sustained pressure from a single delayed completion and budgets 1 ms of sleep per 4 ms outside adaptive sleep. It debits actual sleep time. The scheduler cannot guarantee either a latency target or a completion deadline.

| Build and policy | Updates/s | Scheduled p50 / p95 / p99 ms | Service p99 ms | Store p99 spread ms | Wall ms | Sleep ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [ac0fd68 · adaptive](flow-before-adaptive.jsonl) | 245.35 | 1345.98 / 2157.39 / 2230.75 | 54.50 | 8.13 | 1282.74 | 1101.06 |
| [Updated · adaptive](flow-after-adaptive.jsonl) | 241.94 | 1343.11 / 2215.86 / 2293.55 | 49.33 | 5.20 | 905.83 | 95.72 |
| [ac0fd68 · hybrid](flow-before-hybrid.jsonl) | 204.88 | 1248.46 / 3100.28 / 3178.39 | 70.97 | 5.62 | 3791.94 | 1091.34 |
| [Updated · hybrid](flow-after-hybrid.jsonl) | 248.83 | 1260.83 / 2087.32 / 2165.21 | 53.95 | 8.25 | 2062.05 | 93.13 |

Scheduled latency begins at the original due time. Service latency starts at dispatch. The per-store spread is the difference between the highest and lowest store p99 in each run. Wall time includes admission and ends when the last store finishes maintenance. Sleep is the sum across stores and can overlap. The driver samples each store's counters when maintenance ends.

The new adaptive policy reduced median maintenance completion time by **29.4%**. Service p99 fell 9.5%. Scheduled p99 rose 2.8% and throughput fell 1.4%. With shared admission, median maintenance time fell **45.6%**, scheduled p99 fell **31.9%** and throughput rose **21.5%**. The store p99 spread increased under the combined policy. The baseline hybrid runs ranged from 2.13 to 4.34 seconds of scheduled p99. The small number of trials limits generalization.

All 16 runs verified their final updates. No shared admission timed out. The sleep budget reduced measured pause time by over 90% in both modes. All modes accumulated a backlog and fell well short of 500 updates/s. Pacing remains optional. Use actual queue delay, service time and the maintenance window together when choosing a setting. For workloads like the blob fixture, the next experiment should adjust page size using observed directory sync cost, with a cap on per-call latency and a restart test at the final barrier.

## Native protocol

The standalone release load generator uses loopback TLS, a pinned older reader, an online checkpoint and a restart. Each row summarizes three fresh trials with 256-byte payloads, group size 32 and default maintenance settings. The two platforms use different offered loads. These runs check protocol behavior separately from the embedded comparisons.

| Trial platform | Workload | Ops/s | Scheduled p99 ms | Service p99 ms | Checkpoint ms | Replay ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Windows](flow-native-windows.jsonl) | 10,000 rows, 8 clients, 1,200 requests, 50% writes, 500/s | 498.06 | 18.41 | 6.83 | 81.95 | 27.00 |
| [Ubuntu WSL](flow-native-wsl.jsonl) | 1,000 rows, 2 clients, 40 writes, 100/s | 100.54 | 24.02 | 23.08 | 66.92 | 1.00 |

All 3,720 requests completed without conflicts or errors, including 1,920 updates. The third WSL trial reached only 27.07 operations/s and had a 1,087.33 ms scheduled p99. Its checkpoint took 397.23 ms. The two other WSL trials reached about 100 operations/s. All three are included. A separate local demo console was open during the native checks.

## Reproduction

The embedded runs used Ubuntu 24.04 x86-64 on WSL with ext4 on the [development host](README.md), Rust and Cargo 1.100.1, release mode, the system allocator, no network transport and durable local writes. Use the same current versions of both example drivers in a disposable baseline checkout and a current checkout with distinct target directories. The baseline and updated drivers were built in separate target directories. Their hashes were checked before the trials. No store was reused. The OS cache stayed warm. Full release builds ran separately from the timed comparisons. The host was not reserved exclusively. CPU utilization, physical device writes and resident memory were not sampled.

The blob workloads used 33,008-byte strings before JSON encoding, a primary key, 2 MiB each for page and dirty caches, and a process address-space limit of 128 MiB excluding the OS cache. The concurrent workload examines 256 filenames per call. Upload and rollback preparation are outside the cleanup timers. Page timings include preflight and synchronization. The checksum byte counters measure logical inputs. For each embedded workload the table reports the median of four trials, averaging the middle two. Percentiles use nearest ranks. Separate pilot runs checked both drivers before the comparison.

Build in both checkouts. Set `before` and `after` to their respective release examples directories.

```bash
cargo build --release --locked --no-default-features --example blob_churn --example shared_disk
for trial in 1 2 3 4
do
    order=("$before" "$after")
    if (( trial % 2 == 0 )); then order=("$after" "$before"); fi
    for workload in batch churn
    do
        for bin in "${order[@]}"
        do
            (ulimit -v 131072 && "$bin/blob_churn" "$workload")
        done
    done
    (ulimit -v 131072 && "$after/blob_churn" batch32)
done
for trial in 1 2 3 4
do
    order=("$before" "$after")
    if (( trial % 2 == 0 )); then order=("$after" "$before"); fi
    for policy in adaptive hybrid
    do
        for bin in "${order[@]}"
        do
            "$bin/shared_disk" "$policy" 6 360
        done
    done
done
```

For the native workloads run the [previously documented package commands](delta.md#reproduce) three times per platform.

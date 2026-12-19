# Automatic pipeline sizing under sustained TLS load

The [driver](../examples/sustained.rs) sends scheduled updates over a real loopback TLS connection. Separate sessions read and rotate checkpoints. Each link opens raw JSON lines, one per invocation. The summary uses the median of each metric across **two runs per configuration**, the arithmetic mean of the pair. With two samples the individual values matter. This is a burst and recovery experiment on one development host.

## Results

| Server | Policy | Updates/s | Scheduled p50 ms | Scheduled p99 ms | Service p99 ms | Read p99 ms | Updates per sync | Peak MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Windows 86724ac](auto-before.jsonl) | 16 | 1201.31 | 10.59 | 1211.95 | 25.15 | 16.28 | 6.40 | 19.15 |
| [Windows](auto-windows.jsonl) | 16 | 1201.24 | 11.30 | 1208.85 | 25.10 | 16.33 | 6.51 | 19.91 |
| [Windows](auto-windows.jsonl) | 32 | 1201.39 | 9.11 | 99.89 | 28.60 | 16.55 | 7.32 | 19.00 |
| [Windows](auto-windows.jsonl) | Auto, time only | 1201.51 | 8.21 | 546.92 | 14.63 | 16.10 | 7.01 | 18.94 |
| [Windows](auto-backlog-windows.jsonl) | Auto with backlog | 1199.67 | 7.02 | 51.68 | 15.09 | 15.73 | 6.77 | 20.24 |
| [Ubuntu WSL](auto-wsl.jsonl) | 16 | 1201.68 | 13.08 | 62.15 | 12.90 | 2.20 | 10.71 | 35.34 |
| [Ubuntu WSL](auto-wsl.jsonl) | 32 | 1202.75 | 11.68 | 34.57 | 13.40 | 1.87 | 12.67 | 35.67 |
| [Ubuntu WSL](auto-wsl.jsonl) | Auto, time only | 1202.76 | 13.05 | 2028.52 | 17.81 | 2.17 | 13.71 | 36.04 |
| [Ubuntu WSL](auto-backlog-wsl.jsonl) | Auto with backlog | 1202.77 | 12.61 | 468.53 | 34.60 | 2.19 | 13.50 | 35.99 |

| Server | Policy | Syncs | Mean sync ms | Mean queue ms | Worst maintenance cycle ms | Reopen ms | Worst write ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Windows 86724ac](auto-before.jsonl) | 16 | 11260.50 | 2.94 | 0.19 | 251.83 | 83.03 | 1504.35 |
| [Windows](auto-windows.jsonl) | 16 | 11065.50 | 2.98 | 0.20 | 252.33 | 76.06 | 1426.89 |
| [Windows](auto-windows.jsonl) | 32 | 9834.50 | 2.92 | 0.33 | 268.16 | 84.76 | 202.70 |
| [Windows](auto-windows.jsonl) | Auto, time only | 10277.50 | 2.79 | 0.30 | 106.47 | 73.47 | 757.21 |
| [Windows](auto-backlog-windows.jsonl) | Auto with backlog | 10642.00 | 2.72 | 0.28 | 103.68 | 76.98 | 127.14 |
| [Ubuntu WSL](auto-wsl.jsonl) | 16 | 3362.00 | 6.17 | 0.20 | 156.47 | 34.72 | 105.55 |
| [Ubuntu WSL](auto-wsl.jsonl) | 32 | 2846.00 | 5.98 | 0.25 | 139.03 | 35.04 | 53.75 |
| [Ubuntu WSL](auto-wsl.jsonl) | Auto, time only | 2626.00 | 6.96 | 0.28 | 326.73 | 35.33 | 2185.97 |
| [Ubuntu WSL](auto-backlog-wsl.jsonl) | Auto with backlog | 2667.50 | 6.62 | 0.31 | 489.50 | 36.48 | 539.61 |

### What changed

Across 18 scheduled trials the driver checked 1,008,000 update replies, 16,800 reads, 168 checkpoint and cleanup cycles and 180,000 final row tags after restart. The previous Windows executable and the updated build gave similar results at a fixed cap of 16. The workload keeps the arrival rate approximately constant, so the useful difference here is tail latency.

* The first automatic policy reacted to slow responses by reducing the next batch even when more updates were waiting. It selected a limit of one 42 and 40 times in the two Ubuntu runs. The revised policy never selected one in any of the four follow-up trials. It still sends one item if only one is ready.
* Windows scheduled p99 was 1,061.78 and 32.07 ms with timing alone, then 73.42 and 29.93 ms with backlog feedback. Fixed 32 returned 127.40 and 72.39 ms. The revised client used more syncs than fixed 32. Its first trial finished slightly behind the offered rate.
* Ubuntu scheduled p99 fell from 2,099.67 and 1,957.37 ms to 898.41 and 38.64 ms. The slower follow-up included an 806 ms maintenance cycle. The measurements do not isolate its effect. Fixed 32 was more consistent at 36.24 and 32.90 ms. For similar bursty Linux workloads with a strict tail-latency goal, start with a fixed cap of 32 and compare on the target disk.
* These short trials have substantial variation. The two policy versions ran at different times on a shared machine. A useful next test would alternate fixed 32 and automatic sizing over longer multi-producer runs, recording per-batch queue depth, sync duration and concurrent checkpoint phases to locate the remaining stalls.

## How to read the results

* Fixed 16 and 32 are maximum batch sizes, even when fewer writes are ready. Automatic sizing starts at four. With only round-trip feedback, it doubles on a full batch within 15 ms and halves after two consecutive round trips over 20 ms or an error. The revised client recognizes a backlog when the producer also offers at least one more ready command beyond a full batch. That signal makes a successful full batch double its next limit up to 32 even on a slow reply. An error still halves the limit. It never waits to fill a batch. All modes preserve a separate frame and result per update. A sender with no backlog may dispatch a single update. The server group limit is 32 frames or 4 MiB with no deliberate wait. It synchronizes the WAL before acknowledging a durable change.
* The scheduled clock starts at the **original arrival deadline** of each update and ends at receipt of the complete batch. Service time starts just before the producer builds the commands for that batch. The controller measures the time inside `write_ready`, including serialization and the complete server round trip. It cannot observe or cap prior scheduling delay. Read latency also includes scheduling delay. Each percentile uses nearest ranks. Worst write is the maximum scheduled latency per trial. All members of a batch use its final reply time.
* Throughput divides the number of successful updates by the time from the first deadline to the last reply. The last burst is due 100 ms before the end of the arrival period, so the quotient can slightly exceed 1,200/s. The load is capped. These results do not establish peak throughput. The second table reports the per-run maximum duration of a checkpoint and its following cleanup, server group sync time divided by groups, server queue time divided by frames, and time to open a killed store before login. Server queue time starts on admission. It excludes time in the client backlog. Raw `widths` and `limits` arrays are histograms of actual batch size and the selected limit, starting at size one.
* Every trial checks the ID of every reply, the total frame count, one foreground group per batch, read IDs, integrity and the latest tag on all 10,000 rows after killing the server. A write or read failure stops the driver. This trace has no retries. It does not check intermediate versions of overwritten keys on reopen. Separate tests check duplicate operation IDs, partial permission denials, split groups and recovery after uncertain publication.

## Workload

The test starts with 10,000 rows keyed by an integer, a mutable integer tag and a 256-byte text body. The primary key is the only index. Twenty transactions of 500 inserts seed a new directory. A checkpoint precedes restart and 32 warmup reads. The server uses a 1 MiB page cache, a 2 MiB dirty budget and a 64-event retention limit. The dataset exceeds the configured cache. The sampler reads only child process RSS or working set, targeting one sample per 10 ms. See raw sample counts for actual frequency.

One producer offers 1,200 updates/s. Alternating seconds use uniform arrivals and ten bursts of 120 simultaneous writes. Keys advance by 37 modulo 10,000. A reader offers 20 primary-key reads/s with a stride of 97. The maintenance session starts at second one and schedules a checkpoint and cleanup every five seconds. Each Windows trial covers 60 seconds, 72,000 updates, 1,200 reads and 12 maintenance cycles. Each Ubuntu trial covers 30 seconds, 36,000 updates, 600 reads and six cycles.

The [previous Windows executable](https://github.com/helmutsreinis/S2G-Service-DB/commit/86724ac38aff0a2fc06c7f2d44791ca9fd7f69a4) also ran twice with a cap of 16 using the new producer. These early baselines ran separately during development. Compare sizing policies within the updated build. The first series offered at most the current limit to the client, so the automatic policy could only use timing and outcomes. The Windows order for the updated server was 16, auto, 32, 32, auto, 16. The Ubuntu order was 32, auto, 16, 16, auto, 32. After reviewing the timing-only trials, we changed the client and ran two more automatic trials on Windows, followed by two on Ubuntu. The same server binaries handled both series. The revised driver offers up to one more **already due** update to signal backlog. It sends at most the current limit and never looks at future arrivals. No timed comparison samples were dropped. A four-second development smoke run preceded the timed series.

The [development host](README.md) runs Windows x86-64 on local NTFS and Ubuntu 24.04 x86-64 under WSL on ext4. The operating systems share hardware. Rust and Cargo 1.100.1, release profile, system allocator, network and UI features, synthetic local stores, empty runtime PATH and warm OS caches were used. The repeated comparison ran sequentially after compilation and the full suites. The local market demo was built and opened during the Windows series, including setup during the second automatic trial. The Ubuntu series ran while the demo was available. Other activity on this shared host was possible. CPU time, allocator traffic, device I/O, sampler overhead and physical write amplification were unmeasured. This is a process restart test. Physical power loss and long-running production behavior remain unverified.

## Ordinary protocol check

| Trial platform | Workload | Ops/s | Scheduled p99 ms | Service p99 ms | Checkpoint ms | Replay ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Windows](auto-native-windows.jsonl) | 10,000 rows, 8 clients, 1,200 requests, 50% writes, 500/s | 498.04 | 18.12 | 6.41 | 66.91 | 31.00 |
| [Ubuntu WSL](auto-native-wsl.jsonl) | 1,000 rows, 2 clients, 40 writes, 100/s | 100.67 | 14.80 | 13.54 | 48.16 | 1.00 |

The [standalone benchmark](../src/bench.rs) repeats the [pinned-reader package workloads](delta.md#reproduce) three times per platform using individual commands. It checks an online checkpoint and recovery. Each column gives the per-metric median. The platforms use different offered loads. See [Windows samples](auto-native-windows.jsonl) and [Ubuntu samples](auto-native-wsl.jsonl).

## Reproduce

Build the UI and Rust tools as described in the [README](../README.md). From a fresh shell with no storage or pacing overrides, build the additional example.

```sh
cargo build --locked --release --features ui --bins --example sustained
```

These commands run fixed widths and the revised automatic policy. To exercise the original timing-only behavior with the same code, change the ready range in `examples/sustained.rs` to `sent..n.min(sent + limit)` and rebuild the example. With the released code, repeating `auto` twice on each system reproduces the follow-up workload.

On Windows use a disposable Command Prompt. Use double percent signs in batch files.

```bat
set "PATH="
for %m in (16 auto 32 32 auto 16) do target\release\examples\sustained.exe %m 60 1200
```

On Linux use

```sh
for m in 32 auto 16 16 auto 32; do
    PATH="" ./target/release/examples/sustained "$m" 30 1200
done
```

To repeat the baseline, copy the new example binary to an `examples` directory immediately below a separate directory containing the previous release server. Invoke that copy twice with `16 60 1200`. The driver starts the server from its parent release directory and creates a new temporary store each time. The three arguments are the policy (`auto` or 1–32), duration (2–600 s) and update rate (10–4,000/s). A run is limited to one million updates.

## Optional MariaDB control

MariaDB was unavailable on both test systems. No cross-database performance result is claimed. The [SQL generator](https://github.com/helmutsreinis/S2G-Service-DB/blob/main/benchmarks/mariadb.mjs) provides a separate control for the width-one [closed-loop example](../examples/pipeline_tls.rs). It emits SQL only. The offline check verified the statement count and each of the 512 update keys and values. Server execution remains unverified.

Use the [MariaDB command-line client](https://mariadb.com/docs/server/clients-and-utilities/mariadb-client/mariadb-command-line-client) with an independently configured private options file and an empty disposable local schema named `pulse_bench`. Check the selected server and schema before running it. Each invocation leaves one uniquely named table in that schema. Do not use a production server.

```sh
node benchmarks/mariadb.mjs | mariadb --defaults-file="$HOME/.pulse-bench.cnf" --batch pulse_bench
```

Record the server version, TLS cipher and durability settings printed at the start. Use InnoDB with per-commit log flushing and equivalent binary log settings across runs. Reject a result unless 512 rows verify. Compare against `target/release/examples/pipeline_tls 1` on the same host with the same transport protection. Both traces have 512 primary keys, 256-byte bodies, sixteen warmup reads and 512 individual tag updates. The control measures elapsed server time between statements, including client pacing. It omits recovery timing and is unsuitable for a performance ratio against either the scheduled workload or a multi-write batch.

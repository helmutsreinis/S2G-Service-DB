# Forma checkout under contention

The same 100 buyers now need four transactions instead of 126–128 in this particular burst. Forma groups identical carts, uses ordered multi-key reads and writes separate orders, lines and charge entries in one commit per winning group. A batch holds up to 32 submissions. Independent carts can still conflict. The driver opens connections lazily in both versions.

## Cold checkout

Each cell is the median of three runs. All times are milliseconds. [Raw observations](checkout-contention.jsonl) include sold-out requests. Each run recorded ten distinct purchases, 90 sold-out responses, zero remaining stock and one simulated charge per winning key.

| Mode | Version | Burst | p50 | p95 | p99 | Conflicts per burst |
|---|---|---:|---:|---:|---:|---:|
| Manual | ef35814 | 817.3 | 581.9 | 785.2 | 809.6 | 26–27 |
| Manual | Batched | 218.9 | 175.5 | 195.7 | 208.3 | 0 |
| Automatic | ef35814 | 902.9 | 650.6 | 881.6 | 895.8 | 26–28 |
| Automatic | Batched | 215.3 | 164.7 | 190.1 | 204.8 | 0 |

Manual median p95 fell 75.1%. Batched checkout used 24 native requests and one TLS login per burst. Earlier runs opened four connections. These are end-to-end improvements. The comparison includes fewer logins, fewer protected reads and fewer commits. It does not isolate a change in database execution speed. Each protected bulk read produces one audit event, and each winning batch shares a transaction boundary.

Automatic mode enables 4 KiB WAL rotation, generation reclamation and local audit export. Earlier runs covered one rotation and one retirement each. The new bursts often finished before the 250 ms worker poll. Only one of the three overlapped rotation and none overlapped retirement. An exploratory run hit a busy checkpoint during manual fixture setup. We now create two recovery points before starting automatic maintenance. Failed exploratory runs are excluded from the table. The timing difference with automation enabled cannot establish maintenance overhead.

## Warm checkout

After a 100-request sold-out warmup, ten consecutive waves of 100 new order IDs sold ten restocked units each. **100 purchases, 900 sold-out responses, zero conflicts** across 40 transactions and 240 native requests. The run took 960.5 ms including restocks and inventory checks. Per-request p50 was 58.3 ms, p95 75.1 ms and p99 80.0 ms. Two checkpoints rotated, two generations retired and the export cursor advanced 164 positions. This short run exercises overlap. Longer soak testing and varied product distributions remain open.

## Reproduction

Build with `cargo build --locked --release --features ui --bin pulsedb` and run `node benchmarks/checkout.mjs target/release/pulsedb.exe`. Use a separate checkout at ef35814 for the earlier harness. Both use a Windows x64 release binary with Rust 1.100.1, the default allocator and normal durable commits. The host ran Windows build 26300, Node 22.15.1, Ryzen 5 3600 with 12 logical CPUs and 32 GiB RAM. Temporary storage used the system temp directory. Disk cache, background load and device activity were uncontrolled.

The baseline ran first, then the updated harness. Each alternates manual and automatic modes on fresh synthetic stores. Node sends simultaneous HTTP requests over loopback for one unit of product 2 at warehouse 1. The website uses the native TLS driver with four available slots and primary-key lookups. Each latency spans request creation through response consumption. Nearest-rank percentiles cover all 100 attempts per cold burst or all 1,000 timed warm attempts. These closed bursts do not model a constant arrival rate. The second-process test with mixed quantities, duplicate checks, row verification and crash tests are outside the timed interval.

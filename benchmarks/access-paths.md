# Access paths and audited read contention

Run `cargo run --release --locked --features ui --example access_paths` from the repository root. The [embedded harness](../examples/access_paths.rs) uses a fresh temporary store. [Raw output](access-paths.jsonl) also includes the before and after runs of the separate PR experiment. Windows x64, Ryzen 5 3600, Rust 1.100.1, Node.js 22.15.1. Timings are local single-run observations.

## Query plans

Each SELECT gets one warmup, then 40 measured executions with result equality checked every time. The 12,288-row dataset has four zones and 3,072 sensors per zone. The comparison holds the engine constant, first with a zone index alone and then with a reading index and a composite (sensor, zone) index. Both layouts are checkpointed. Setup and index creation are outside the timer.

| Query | Before | After | Median before / after | p95 before / after |
|---|---|---|---:|---:|
| 30 negative readings in a half-open range | Scan | One secondary span | 31.686 / 0.142 ms | 33.896 / 0.210 ms |
| Three sensors in one zone | Zone equality | Three composite probes | 9.033 / 0.034 ms | 9.905 / 0.035 ms |

The range estimate was 34 candidates for 30 results. The zone equality estimate was 1,537 for 3,072 candidates before filtering. The three-probe estimate was three. Edge pages, skew and stale overlay entries make estimates approximate. This does not measure large cold scans, cost of index updates or every distribution.

## Audited reads

One column-restricted reader performs 100 sets of three reads on a fixed 30 ms schedule. Latencies include lateness from the scheduled start. The workload compares get, get_many and select as separate commands versus one read_batch. Both return the same data. The batch shares one snapshot and one audited operation. Four closed-loop writers increment independent counters on another table in the same store. The harness verifies counts of committed mutations and audit decisions.

| Writers | Requests per set | Audit frames | Shared decisions | Set p50 | Set p95 | Writes/s |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 3 | 300 | 0 | 8.448 ms | 9.232 ms | — |
| 0 | 1 | 100 | 0 | 3.184 ms | 3.694 ms | — |
| 4 | 3 | 300 | 300 | 10.306 ms | 13.181 ms | 1,451 |
| 4 | 1 | 100 | 100 | 4.601 ms | 7.477 ms | 1,452 |

All 300 separate decisions shared a flush with mutations under this load. Total flush counts were similar (1,094 and 1,092). Most savings here came from fewer serial waits. A lone protected access still waits for durable publication.

## Review of [PR #2](https://github.com/helmutsreinis/S2G-Service-DB/pull/2)

The unchanged [experiment at 938181b](https://github.com/helmutsreinis/S2G-Service-DB/blob/938181b293394c1083b2c085920d19b5197eb223/examples/shop/read-latency.mjs) ran against de4c67e and the updated release. Both had zero idle flushes per point read without policy and one after a column grant, including for the unrestricted reader. Under writer load, restricted point-read p50 moved from 5.55 ms to 5.36 ms, p95 from 6.40 ms to 6.32 ms. There is no clear single-read speedup. The script sleeps after each response, uses four writer connections for sixteen loops, and includes writer warmup in its write count.

Finding 23 correctly identifies store-wide policy activation. In de4c67e, publish returns immediately for an empty transaction. The access decision then enters the shared writer queue in [audit.rs](https://github.com/helmutsreinis/S2G-Service-DB/blob/de4c67e/src/audit.rs). An idle flush count alone cannot identify group sharing. The mixed-group fault test verifies sync, failure handling and recovery.

Finding 24 gives a plausible percentile explanation. With nearest-rank p95, 13 readings select the maximum while 39 select the second largest. This does not rule out a real transient stall during the initial burst. Finding 25 is reproduced and covered by the new composite plan test. The additional API consistency points in finding 26 remain separate work.

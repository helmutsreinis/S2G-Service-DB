# Mixed-cart checkout under contention

Run `node benchmarks/atomic.mjs target/wh/release/pulsedb.exe` with a release binary. The [six runs](atomic.jsonl) alternate which mode runs first across three pairs. Results are medians per column. Latencies are milliseconds per order, including pool waits and retries.

| Forma path | Orders/s | p50 | p95 | p99 | Native requests per 240 orders | Conflicts |
|---|---:|---:|---:|---:|---:|---:|
| Explicit transactions | 79.3 | 149.2 | 294.8 | 328.3 | 4,270 | 170 |
| Atomic commands | 902.2 | 15.6 | 26.9 | 29.4 | 240 | 0 |

Each burst submits 240 distinct order IDs in waves of 24. Each cart draws two different products from eight at one warehouse. A fresh checkout handler per buyer prevents identical-cart grouping. Both paths share a warm four-connection native TLS pool. Each mode gets 24 warmup orders. Stock replenishment and validation run outside the timer. The harness checks orders, lines, simulated charges and remaining stock.

The comparison measures the combined effect of fewer round trips, server-side price guards, indexed stock updates and avoiding optimistic retries. It does not isolate index lookup cost. All measured purchases succeeded. HTTP checkout, remote networks, payment providers, declines, sustained overload and scheduled maintenance are outside this test.

Windows x64 build 26300, Ryzen 5 3600, 12 logical processors, 32 GiB RAM, Rust 1.100.1 release with UI, local disposable store with durable WAL and policy auditing. These are Forma results. The independent shop still needs a separate run.

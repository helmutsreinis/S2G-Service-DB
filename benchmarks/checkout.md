# Forma checkout contention

This is the original baseline. See the [batched checkout comparison](checkout-contention.md) for the updated harness and results.

Run `node benchmarks/checkout.mjs target/wh/release/pulsedb.exe` with a Windows release binary or substitute the path to your own build. These [six runs](checkout.jsonl) used Node.js 22.15.1 on Windows with the PulseDB engine from b36d3c3. Each run uses a fresh synthetic store, four initially cold native TLS sessions and 100 simultaneous loopback HTTP checkout requests with distinct UUIDs for the last ten units of one product at one warehouse.

| Mode | Median burst duration | Median p50 | Median p95 | Median p99 | Conflicts per burst |
| --- | ---: | ---: | ---: | ---: | ---: |
| Manual | 738.8 ms | 535.0 ms | 717.1 ms | 731.7 ms | 24–25 |
| Automatic with audit export | 793.2 ms | 574.7 ms | 764.9 ms | 787.0 ms | 26–28 |

Percentiles use nearest ranks across all 100 responses, including sold-out declines. The table gives the median of three alternating runs per mode. Durations include HTTP, connection setup, waiting, conflict retries and response consumption. Setup and verification are excluded. The pool queue peaked at 96. This burst measures contention on one row and cannot estimate sustained checkout capacity. The p95 ranges overlap. The sample is too small to attribute the 47.8 ms difference to a specific maintenance task.

The automatic mode reopens the seeded store with a 4 KiB WAL rotation threshold, generation reclamation and a local external audit directory. Two preliminary checkpoints make old generations eligible for retirement. During each timed burst counters advanced by one rotation, one retirement and 375–409 audit sequence numbers. No attempt was made to isolate disk contention from other local activity.

Every burst committed ten distinct orders, ten lines and ten simulated charge entries. All 90 other responses reported insufficient stock. Inventory ended at zero. There were no unknown outcomes during timing. [The harness](../tests/checkout.mjs) verifies the rows, then tests retries, altered carts, rollback and eight concurrent copies of a two-item order outside the timer. [Separate driver tests](../tests/node-driver.mjs) exercise lost commit replies and forced server termination. No payment network or customer data is involved.

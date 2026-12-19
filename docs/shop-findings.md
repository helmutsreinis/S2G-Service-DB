# Independent shop findings

Baseline [62df25d](https://github.com/helmutsreinis/S2G-Service-DB/commit/62df25d), PC12, Windows 11 x64 release, Rust 1.100.1, Node 22.15.1. The shop used the stock driver and applied workarounds in application code. The original assessment preceded the import of [Pickup Shop](../examples/shop/README.md) and its [acceptance suite](../tests/shop.mjs) in PR #1. Reported figures below come from that independent run. Local probes reproduced four refusals among twelve valid logins, integer rounding, duplicate errors and SQL limitations. See the [follow-up engine measurements](../benchmarks/membership.md) and [PR findings](../examples/shop/FINDINGS.md).

| ID | Priority | Baseline finding and impact | Disposition |
|---|---|---|---|
| 1 | P0 | A new certificate and possibly new ports invalidate a pool after restart. The wrapper repinned from disk. | Opt-in stable external DER identity and atomic public certificate replacement. Pin ports explicitly. HTTP sessions still require login. |
| 2 | P0 | Five of twelve simultaneous valid logins returned DENIED. Pool warmup and reconnect storms hit a shared four-login gate. | Bounded admission queue and LOGIN_BUSY for capacity exhaustion. Keep verification and failed-login limits. |
| 3 | P1 | No guarded arithmetic update or affected count. 240 orders over eight SKUs at concurrency 24 produced 212–239 retries and 0.8–2.6 s p95. | [Guarded decrement](operations.md#guarded-stock-updates) added. [Atomic batches](operations.md#atomic-batches) now cover the whole order. |
| 4 | P1 | UPDATE and DELETE require primary keys. Resolving product and location costs another read. | [Complete index keys](operations.md#indexed-mutations) target at most one visible match. Ambiguous changes fail. |
| 5 | P0 | The Node driver read 9007199254740993 as 9007199254740992. | Parse unsafe integer tokens exactly and reject unsafe Number inputs. Use bigint for exact writes. |
| 6 | P1 | Nine sequential native requests for one item, eleven for two. Warm single checkout p50 21.7 ms and p95 23.7 ms. | Forma uses one request on successful individual orders and retains business IDs for reconciliation. |
| 7 | P3 | Missing LIKE, IN, OR, a second join, OFFSET and ordering on unprojected columns. Price ranges scan. | Bounded IN lists support primary, single-column secondary and equality-bound composite indexes. Signed integer ranges can use indexes. Text search, keyset paging and extended joins remain open. GROUP BY with COUNT and SUM worked. |
| 8 | P4 | The webhook idempotency header identifies delivery or batch. Payments need the business UUID. | Open. Keep delivery identity and deduplicate on the order ID in the payload. Evaluate a separate approved business key. |
| 9 | P2 | Monitoring write_stats, delivery history and webhook workspace requires elevated access. The site holds an admin token. | [Observer access](security.md#restricted-monitoring) provides store-wide aggregates only. Tenant filtering remains open. |
| 10 | P2 | Policy activation makes sensitive reads durable audit events. About 3,600 exported records in the 240-order run included background reads. | See the [read latency comparison](../benchmarks/access-paths.md). Protected reads remain durable. Same-table batches can amortize the decision. |
| 11 | P0 | Duplicate inserts shared INVALID with malformed requests. | Add DUPLICATE_KEY, FOREIGN_KEY and NOT_NULL for row writes. Keep tenant-sensitive denials opaque. |
| 12 | P4 | Key-only change polling needs a second read and acknowledgement. | Open. Evaluate bounded long polling and authorized projections with explicit historical semantics. Durable cursors worked. |
| 13 | P4 | An existing hook needs replace true as well as a current revision. | Document the flag and clarify the error. |
| 14 | Tuning | Five failures open the shared fixture circuit for 30 seconds. | Tune per destination. Test-only short cooldowns are unsuitable as general defaults. |
| 15 | P4 | MCP refusals carried an error in text without the tool error flag. | Mark failed tool results with isError while preserving the JSON body. |
| 16 | P2 | Four sessions hold a queue behind long transactions. The independent 100-buyer burst saw 700–800 ms p95. | [Mixed-cart checkout](../benchmarks/atomic.md) tested at concurrency 24. The independent 100-buyer workload now exercises structured guard errors. |

## Local follow-up checks

The updated driver completed 12 simultaneous valid logins. A separate 80-client native run admitted all 80. A 96-request HTTP login burst returned 70 successful logins and 26 retryable LOGIN_BUSY responses, with no credential denials. These are individual runs. The exact split depends on scheduling. The Node regression checks signed BIGINT endpoints, an ID above the safe Number limit and rejection of unsafe inputs before transmission.

The [stock microbenchmark](../benchmarks/stock.md) measured ten successful reservations out of 100 on every burst. This isolates a single guarded update and does not verify end-to-end performance in the independent shop.

## Regression criteria

The independent shop reported no partial orders after forced termination, no overselling in four maintenance and export configurations, successful outbox recovery, once-only simulated charging with receiver deduplication, 28 passing permission checks and a 30–70 ms engine restart. Retain these checks. The 100 buyers for ten units produced 26–28 conflicts and 60 two-item carts produced 34–42 retries. Measure these workloads separately from Forma’s identical-cart benchmark.

Reproduction in the independent shop checkout uses `SHOP_ONLY=findings node tests/shop.mjs target/release/pulsedb.exe` in a POSIX-style shell. In this repository use the [driver tests](../tests/node-driver.mjs), [protocol tests](../tests/protocol.rs) and [Forma benchmark](../benchmarks/checkout-contention.md).

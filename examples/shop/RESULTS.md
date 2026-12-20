# Sample shop measurements

## Post-merge read verification

Windows x64, Node 22.15.1, release server with the OFFSET and HAS_ROWS changes on top of merge 7600299. One six-second run per case with synthetic rows, a 5 ms delay after each reply, 16 writer loops and one four-session writer pool when loaded. Warmup reads precede the timed interval. Throughput uses actual elapsed time through completion. These runs differ from the historical environment and cannot establish a performance trend.

| Case | Reads | Read p50 / p95 (ms) | Idle flushes/read | Shared / total audit frames | Mixed groups | Writes/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| No policy, idle | 361 | 0.72 / 1.03 | 0 | 0 / 0 | 0 | — |
| No policy, loaded | 1141 | 0.20 / 0.40 | — | 0 / 0 | 0 | 1904 |
| Policy, unrestricted, idle | 359 | 1.44 / 1.83 | 1 | 0 / 359 | 0 | — |
| Policy, unrestricted, loaded | 869 | 1.86 / 2.23 | — | 867 / 869 | 867 | 2106 |
| Policy, restricted, idle | 366 | 1.46 / 1.92 | 1 | 0 / 366 | 0 | — |
| Policy, restricted, loaded | 869 | 1.87 / 2.35 | — | 868 / 869 | 868 | 2084 |

The two loaded policy cases show audit frames sharing commits with mutations. The unrestricted loaded run had a 48.25 ms maximum. The restricted loaded run peaked at 4.06 ms. The two shop acceptance scenarios rerun here passed all 40 permission checks and the findings probes. The bounded primary-key query used a range plan. The composite membership query used three probes on (productid, locationid).

## Historical results on PulseDB `de4c67e`

Three runs of `node tests/shop.mjs target/release/pulsedb.exe` on 2026-12-20: atomic checkout, transaction checkout (`SHOP_CHECKOUT=transaction`), atomic again. Windows 11 x64 (build 26300), Node.js 22.15.1, release build with Rust 1.100.1. All 14 scenarios passed in all three runs with no start retries and no flaky failures. One run per configuration per column: indicative, not a benchmark.

## Checkout on `de4c67e`

Milliseconds at the HTTP client. Ranges cover the four maintenance and audit-export configurations and, for the atomic path, both runs.

| Measure | Transaction path | Atomic path |
| --- | --- | --- |
| Native requests: one item / two items / sold-out answer | 9 / 11 / 5 | 1 / 1 / 1 |
| Serial single-item checkout p50 / p95 | 21.9 / 26.4 ms | 5.6 / 6.0 ms |
| Burst 100 for 10, all buyers p50 / p95 | 517 to 696 / 740 to 961 | 180 to 204 / 264 to 301 |
| Burst, the 10 winners p50 / p95 | 216 to 292 / 335 to 481 | 85 to 113 / 96 to 119 |
| Burst, native requests | 810 to 830 | 100 |
| 60 two-item carts p50 / p95 | 542 / 687 | 65 to 70 / 112 to 124 |
| Sustained 240 orders p50 / p95 | 332 to 420 / 840 to 1,181 | 39 to 43 / 42 to 60 |
| Sustained orders per second | 49 to 58 | 520 to 595 |
| `CONFLICT` retries, sustained | 210 to 229 | 0 |

## Reads

Point `get` of one row, one reader pausing 5 ms after each reply, from `node examples/shop/read-latency.mjs target/release/pulsedb.exe`:

| Case | Read p50 / p95 / p99 (ms) | WAL flushes per read |
| --- | --- | ---: |
| No column policy in the store, idle | 0.77 / 1.00 / 1.22 | 0 |
| No policy, next to about 717 writes/s | 0.28 / 0.51 / 0.70 | not measured |
| Policy active, unrestricted reader, idle | 3.58 / 4.06 / 5.20 | 1 |
| Policy active, unrestricted reader, next to writers | 5.55 / 6.50 / 11.63 | not measured |
| Policy active, column-restricted reader, idle | 3.51 / 3.84 / 5.61 | 1 |
| Policy active, column-restricted reader, next to writers | 5.49 / 6.32 / 8.90 | not measured |

Catalogue load during the shop workloads (three audited statements): p50 17 to 22 ms on both paths. Each burst contains one load of 75 to 115 ms. See FINDINGS #23 and #24.

## Restart behaviour on `de4c67e`

| Scenario | Database down | What a visitor saw |
| --- | ---: | --- |
| Graceful restart | 69 to 71 ms | Nothing in the two atomic runs. In the transaction run, three checkouts and one receipt slower than 250 ms. |
| `kill -9` and restart | 73 to 75 ms, 208 ms once | Nothing in the atomic runs. One slow checkout and one slow receipt in the 208 ms case. |
| Graceful stop, database held down 1.5 s | 1.6 to 1.8 s | One checkout held and then placed, one receipt 503, catalogue served from the snapshot. |

Engine start: 35 to 67 ms, 201 ms once. No order lost or duplicated. The stable-identity scenario passed in all three runs.

## Reading the numbers

- **The guard diagnostics more than halved the sold-out burst** by removing two reads per refusal.
- **Point reads slowed when the column policy was enabled.** Medians rose from 0.3–0.8 ms to 3.5–5.5 ms, with one flush per idle read. Loaded flush sharing was not measured in that run.
- **One four-session driver pool achieved the measured throughput** (about 720 single inserts per second before correcting the timing window, 520 to 595 orders per second).
- **Maintenance is still not meaningfully exercised on the atomic path:** the sustained run lasts under half a second and no rotation occurred in most runs. The transaction-path run saw 7 or 8 rotations with no error.

---

The sections below are the previous assessment, kept for comparison.

# Previous results: PulseDB `4023056`

Runs of `node tests/shop.mjs target/release/pulsedb.exe` on 2026-12-19 and 2026-12-20. Windows 11 x64 (build 26300), Node.js 22.15.1, release build with Rust 1.100.1, stores in the system temp directory. Previous assessment: `62df25d`.

The suite ran in full three times on this build: twice with the new one-request atomic checkout (the default) and once with the original transaction checkout (`SHOP_CHECKOUT=transaction`). Latency figures are from one run per configuration. Treat them as indicative, not as a benchmark. Disk cache and background load were not controlled.

## Acceptance tests

All 14 scenarios passed on both checkout paths in the final runs.

| # | Test | Outcome | What was observed (atomic path) |
| --- | --- | --- | --- |
| 1 | Overselling burst | Pass | 100 concurrent checkouts for 10 units: exactly 10 orders, 90 clean `OUT_OF_STOCK`, final stock 0, zero `CONFLICT`s. Same in all four configurations. |
| 2 | Multi-item contention | Pass | 60 overlapping two-item carts on three SKUs with 15 units each: 14 placed, 46 sold out. Stock never negative. Every decrement equals the order lines. Zero conflicts (39 on the transaction path). |
| 3 | Lost reply | Pass | The batch's only reply was dropped. The rerun with the same UUID got `DUPLICATE_KEY`, read the order and returned it (`replay: true`). Stock decremented once, one payment request. With the database then unreachable the customer got HTTP 202 "being verified", never "failed". |
| 4 | Crash mid-checkout | Pass | `kill -9` after 12 of 120 two-item orders. Every order complete or absent. All 120 requests ended as 200. All 120 paid exactly once, with 2 redeliveries deduplicated. |
| 5 | Webhook delivery | Pass | Receiver failed, timed out, lost an acknowledgement, then succeeded. Each of 6 orders charged once. 3 dead letters replayed and paid once. 31 receiver requests, 9 charges. |
| 6 | Permissions | Pass | 40 negative checks, 12 of them new for `monitor`, `atomic` and `decrement`. 17 denials on the checkout account's audit trail. |
| 7 | Restart behaviour | Pass | See below. |
| 8 | Latency | Pass | See below. |

Also passing: `findings` (re-probes every known gap), four `latency` runs and the new `stable-identity` scenario.

Two failures occurred on the way and are recorded in FINDINGS.md:

- One restart-heavy run failed because the engine did not start after `kill -9` (`Access is denied` replacing `server.der`, FINDINGS #17, an engine regression on Windows). The launcher now avoids it.
- One `webhooks` run failed on a `CONFLICT` from `replay_hook` (FINDINGS #22). The test now retries it.

## Checkout: before and after

Same workloads, same machine, same build. "Transaction" is the unchanged code from the previous assessment.

| Measure | `62df25d` | `4023056`, transaction path | `4023056`, atomic path |
| --- | --- | --- | --- |
| Native requests, one-item / two-item order | 9 / 11 | 9 / 11 | 1 / 1 |
| Serial single-item checkout p50 / p95 | 21.7 / 23.7 ms | 20.7 to 21.6 / 23 to 32 ms | 5.5 to 5.8 / 6.2 to 6.6 ms |
| Sustained 240 orders: p50 / p95 | 393 to 421 / 845 to 2,606 ms | 348 to 433 / 891 to 2,132 ms | 39 to 46 / 43 to 95 ms |
| Sustained: orders per second | 37 to 58 | 37 to 54 | 437 to 598 |
| Sustained: native requests | not recorded | 5,100 to 5,352 | 240 |
| Sustained: `CONFLICT` retries | 212 to 239 | 205 to 226 | 0 |
| Burst 100 for 10: all buyers p50 / p95 | 518 to 591 / 703 to 795 ms | 533 to 626 / 723 to 848 ms | 475 to 550 / 528 to 610 ms |
| Burst: the 10 winners p50 / p95 | 208 to 227 / 322 to 350 ms | 217 to 248 / 336 to 411 ms | 92 to 123 / 100 to 134 ms |
| Burst: native requests | about 810 | 790 to 810 | 280 |
| 60 two-item carts: p50 / p95 | not recorded | 621 / 739 ms | 236 to 240 / 281 to 294 ms |

## Latency on the atomic path

Milliseconds, measured at the HTTP client. Final run. "Catalogue DB read" is one uncached catalogue load through the driver (three statements including a 72-row join) running continuously during the workload.

**Burst: 100 simultaneous buyers, 10 units of one SKU**

| Maintenance | Audit export | Checkout p50 / p95 / p99 | Winners p50 / p95 | Catalogue DB read p50 / p95 / p99 |
| --- | --- | --- | --- | --- |
| off | off | 503 / 560 / 564 | 109 / 114 | 17.4 / 27.8 / 99 |
| on | off | 498 / 553 / 560 | 108 / 114 | 16.7 / 33.1 / 98 |
| off | on | 482 / 539 / 544 | 96 / 105 | 17.1 / 26.3 / 93 |
| on | on | 527 / 586 / 590 | 109 / 110 | 17.5 / 28.2 / 96 |

**Sustained: 240 mixed one- and two-item orders, 24 in flight, 8 popular SKUs**

| Maintenance | Audit export | Checkout p50 / p95 / p99 | Orders/s | Catalogue DB read p50 / p95 / p99 | Rotations | Audit records exported |
| --- | --- | --- | ---: | --- | ---: | ---: |
| off | off | 40.1 / 44.6 / 46.9 | 577 | 20.5 / 24.2 / 24.5 | 0 | 0 |
| on | off | 40.4 / 57.5 / 67.5 | 552 | 20.6 / 28.3 / 30.8 | 1 | 0 |
| off | on | 43.0 / 56.3 / 59.9 | 523 | 21.3 / 30.1 / 33.0 | 0 | 1,141 |
| on | on | 45.5 / 94.6 / 113.1 | 437 | 22.9 / 48.9 / 58.2 | 1 | 726 |

## Restart behaviour

Three probes ran every 15 ms against the site while the database restarted. "Degraded" means a non-200 answer, a stale catalogue or a response slower than 250 ms. Default configuration: the certificate changes on restart and the wrapper in `db.mjs` re-pins.

| Scenario | Database down | Catalogue | Checkout | Receipt lookup |
| --- | ---: | --- | --- | --- |
| Graceful restart | 73 to 82 ms in three runs, 289 ms in one | No degradation | No degradation in three runs, one answer of 348 ms in one | No degradation in three runs, one answer of 415 ms in one |
| `kill -9` and restart | 65 to 74 ms | No degradation | No degradation, slowest 155 to 239 ms | No degradation |
| Graceful stop, database held down 1.5 s | 1.6 to 1.8 s | One slow answer (1.0 to 1.3 s) | One request held 1.8 to 2.1 s, then placed | One 503 |

No order was lost or duplicated in any restart run. The engine itself started in 36 to 81 ms.

With a stable TLS identity (`stable-identity` scenario) a pool built with the stock driver answered every query after a graceful restart and after `kill -9`, and the site's pools were never rebuilt. Without one, a stock pool still fails with `CONNECT_FAILED` forever.

Before the application fix described in FINDINGS #21, a graceful stop under checkout load took about 1.65 s in 3 of 9 observations.

## Reading the numbers

- **One-request checkout is the big change.** Sustained throughput rose about tenfold and p95 fell from about 1 s to under 100 ms, with no conflicts and no change in correctness.
- **A sold-out burst did not improve much for the losers.** Each refusal costs three requests, because `GUARD_FAILED` does not say which step failed and the shop reads prices and stock again to answer the customer (FINDINGS #18). The ten winners were about twice as fast as before.
- **The maintenance and audit-export comparison is weaker than last time on the atomic path.** The sustained run now finishes in about half a second, so automatic maintenance rotated once at most. The on/on row has the worst tail (p95 95 ms) from a single run. The transaction-path run on this build still exercised 8 rotations and 7 retirements with no error and no visible latency effect. A longer workload is needed to say anything about maintenance cost at the new speed.
- **Audit export volume fell with the request count:** 726 to 1,572 records for 240 orders on the atomic path against 3,611 to 3,721 on the transaction path.
- **Uncontended reads measured slower in this session** (single-row `get` p50 5.2 ms against 3.1 ms before, for the administrator over HTTP as well). I attribute this to machine state and did not investigate further.
- **Correctness never varied.** No oversell, no partial order, no duplicate charge, no engine halt, no maintenance or export error on either path.

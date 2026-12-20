# Findings from building the sample shop

Engine under test: `de4c67e` (PC12), Windows 11 x64 release build, Rust 1.100.1, Node.js 22.15.1, stock `drivers/node/index.mjs`. Previous assessments: `62df25d`, `4023056`. The engine (`src/`) was not modified. Every workaround lives in `examples/shop/`.

Most reproductions are automated in the `findings` scenario of `tests/shop.mjs`, which prints `confirmed` or `RESOLVED` per probe:

```sh
SHOP_ONLY=findings node tests/shop.mjs target/release/pulsedb.exe
```

## Reading this report on current main

The numbered assessments are historical. The current engine supports LIKE, OR, multiple joins, ordered OFFSET, bounded indexed ranges and composite IN probes. Index choice depends on the predicate, available indexes and estimated cost. A scan on the shop's unindexed price field cannot establish that range scans are unavailable. The findings scenario reports a bounded primary-key plan and a composite membership plan separately. Scalar equality subqueries and IN subqueries are different tests.

## Assessment of `de4c67e`

Three full suite runs (atomic, transaction, atomic): all 14 scenarios passed each time. Sections further down keep their numbers. Their text describes `4023056` unless this section says otherwise.

### Engine fixes verified

| # | Finding at `4023056` | Status at `de4c67e` | Evidence |
| --- | --- | --- | --- |
| 17 | Startup fails on Windows while `server.der` is open | **Fixed.** | The `findings` probe starts the server with the file held open: `RESOLVED` in all three runs. Zero start retries across 18 server starts. |
| 18 | `GUARD_FAILED` does not say which step refused | **Fixed.** | The reply carries `step` and, for guards and indexed adjustments, `missing`. A sold-out answer is now 1 request (was 3). The 100-buyer burst uses 100 native requests (was 280). |
| 19 | Guarded decrement only | **Partly fixed.** | `increment` works in SQL, JSON, by index key, in batches and inside a transaction by primary key. Compare-and-set works as guard plus update in one batch. An increment with an upper bound is still not accepted. |
| 20 | Indexed mutation in a transaction returns `DENIED` | **Fixed.** | Now `INVALID: indexed mutations require autocommit or an atomic batch`. `EXPLAIN DELETE` by index key still does not parse. |
| 7 | Missing SQL | **`IN` added.** Rest open. | `IN` works on primary keys, single-column indexes, text, parameters, the joined table and with two lists. `EXPLAIN` reports `probes`. `LIKE`, `OR`, `OFFSET`, `NOT IN`, a second join and range scans are unchanged. |

### Effect on the same workloads

| Measure | `4023056` atomic | `de4c67e` atomic |
| --- | --- | --- |
| Burst 100 buyers for 10 units, all buyers p50 / p95 | 475 to 550 / 528 to 610 ms | 180 to 204 / 264 to 301 ms |
| Burst, native requests | 280 | 100 |
| Burst, the 10 winners p50 | 92 to 123 ms | 85 to 113 ms |
| 60 two-item carts p50 / p95 | 236 to 240 / 281 to 294 ms | 65 to 70 / 112 to 124 ms |
| Sustained 240 orders p50 / p95 | 39 to 46 / 43 to 95 ms | 39 to 43 / 42 to 60 ms |
| Sustained orders per second | 437 to 598 | 520 to 595 |

The transaction path on `de4c67e` measured the same as before (burst p95 740 to 961 ms, 210 to 229 conflicts in the sustained run), so nothing regressed for existing code.

### 23. Isolated point reads incurred one WAL flush each with a policy active

**Status: new, measured. High. This is the engine's largest remaining cost for a read-heavy application.** It sharpens #10.

[read-latency.mjs](read-latency.mjs) uses its own store: one reader waiting 5 ms after each completed point `get`, alone and next to 16 writer loops, before and after one account is given a column list.

| Case | Read p50 / p95 / p99 | WAL flushes per read |
| --- | --- | ---: |
| No policy in the store, idle | 0.77 / 1.00 / 1.22 ms | 0 |
| No policy, next to about 717 writes/s | 0.28 / 0.51 / 0.70 ms | not measured |
| Policy active, **unrestricted** reader, idle | 3.58 / 4.06 / 5.20 ms | 1 |
| Policy active, unrestricted reader, next to writers | 5.55 / 6.50 / 11.63 ms | not measured |
| Policy active, column-restricted reader, idle | 3.51 / 3.84 / 5.61 ms | 1 |
| Policy active, column-restricted reader, next to writers | 5.49 / 6.32 / 8.90 ms | not measured |

The idle run measured one WAL flush per audited point read. Both accounts read the same table. The loaded run measured 717 to 726 writes per second, but did not measure how many requests shared a flush.

**Correction after merge.** Even at `de4c67e`, `src/audit.rs` queued protected read decisions through `record_access`. The engine processes `Item::Decision` alongside mutations and replies after durability. The policy catalog activates auditing for designated read operations across the store, including point reads by unrestricted accounts. Some operations, including list and audit, are exempt. A serial idle reader leaves little opportunity to share a flush. Under load, the updated experiment reports audit frames, shared audit frames and mixed groups directly. These counters cover the whole measurement window. See the [rerun](RESULTS.md#post-merge-read-verification).

### 24. The reported rise in read p95 during bursts is a sampling effect

**Status: sensitive to sample size.** `benchmarks/membership.md` notes that catalogue read p95 during the burst rose from 24 to 43 ms to 86 to 109 ms. Sample counts affect how the reported figures should be interpreted.

- The burst now finishes in about 300 ms (was 750 to 980 ms), so the background reader completes 12 or 13 catalogue loads where it used to complete 38 to 40.
- Every burst has exactly one slow load of 75 to 115 ms, at the moment all 100 requests arrive. On the transaction path the same sample appears as p99 and max (74 to 115 ms).
- With 13 samples, p95 is the largest sample. With 39, it is the second largest. The median is unchanged at 17 to 22 ms on both paths.

The slow load is real. Its cause requires separate investigation. The experiment uses a closed-loop reader with a delay after each reply. A fixed arrival rate would require an independent schedule.

### 25. Composite IN planned as a single-column lookup on `de4c67e`

**Status: new. Medium.** `WHERE productid IN (1,2,3) AND locationid = 1` on a table with an index on `(productid, locationid)` plans as `access: "locationid"`: it reads every stock row at the location and filters. `IN` is planned only for a primary key or a single-column index, and any equality index takes precedence. This is the natural "stock for all cart lines" query. A correct plan is three composite probes.

Related: `WHERE id > 20` and other ranges on the primary key still plan as `scan`.

### 26. Small inconsistencies in the new operations

**Status: new. Low.**

- In a batch, an `update` by a primary key that does not exist returns `INVALID: missing key`. A `decrement` of a missing row returns `GUARD_FAILED`. The documentation says a mutation that affects zero rows yields `GUARD_FAILED`.
- `GUARD_FAILED` from a decrement by primary key has `step` but no `missing`, so "no such row" and "not enough" cannot be told apart. The indexed form reports both. This is documented. It means a client should prefer the indexed form or add a guard.
- `NOT IN` and an empty `IN ()` are rejected with a parser position rather than a message naming the limit.

### Driver observation on `de4c67e` with one four-session pool

In the read-latency runs, 16 concurrent writer loops on one pool reached 717 to 726 inserts per second with p50 22 ms per insert, while a single insert takes about 5 ms. The pool allows four requests in flight, so each group commit carries at most four writes from one process. The engine's group commit accepts 32. Letting a connection carry several autocommit requests at once (replies already carry the request number) would raise throughput per process without more logins.

## What changed between `62df25d` and `4023056`

Commits `ba0b808` and `4023056` answer the previous findings one by one (see `docs/shop-findings.md` in the repository). Retested here against the shop:

| # | Finding at `62df25d` | Status at `4023056` | Evidence |
| --- | --- | --- | --- |
| 1 | The certificate changes on every restart | **Fixed, opt-in.** Default behaviour unchanged. | With `PULSE_TLS_CERT_DER` and `PULSE_TLS_KEY_DER` a stock driver pool answered `ok` straight after a graceful restart and after `kill -9`, with zero wrapper rebuilds (`stable-identity` scenario). |
| 2 | A fifth simultaneous login is refused with `DENIED` | **Fixed.** | 12 of 12 and 100 of 100 simultaneous correct logins accepted (100 in about 1.2 s). A wrong password still gets `DENIED`. The login gate in `db.mjs` is deleted. |
| 3 | No conditional or arithmetic `UPDATE` | **Fixed for decrements.** Increment and general conditions still missing (#19). | Guarded decrement returns `{"affected":1}` or `{"affected":0}`. Zero `CONFLICT`s in every atomic-mode run. |
| 4 | `UPDATE` and `DELETE` by primary key only | **Fixed for complete index keys.** | `UPDATE`/`DELETE ... WHERE productid = @p AND locationid = @l` work. Ambiguous matches return `AMBIGUOUS_KEY`, a missing index `INDEX_NOT_FOUND`. |
| 5 | The driver silently rounds integers above 2^53 | **Fixed in the driver.** | `9007199254740993` and `9223372036854775807n` round-trip as `bigint`. An unsafe `Number` is refused with `UNSAFE_INTEGER` before it is sent. `assertSafeNumbers` in `db.mjs` is deleted. HTTP `/api` clients still need their own lossless parser. |
| 6 | Nine round trips per checkout | **Fixed.** | One request for any cart size with `atomic`. Serial single-item checkout p50 5.5 ms (was 21 ms). |
| 7 | Missing SQL (`LIKE`, `IN`, `OR`, second join, `OFFSET`, ordering by an unprojected column) | Open, as stated upstream. | All probes still `INVALID`. |
| 8 | Webhook `Idempotency-Key` cannot be the business key | Open, as stated upstream. | Unchanged. The receiver deduplicates on the order UUID in the payload. |
| 9 | Operational status needs an administrator | **Mostly fixed.** | `set_monitor` plus `{"op":"monitor"}` gives `shop_ops` the aggregates. The running site no longer holds an administrator session. Per-delivery history still needs one. |
| 10 | Reads by a column-restricted account are audited writes | Open. | Single-row `get` by the catalogue account: p50 5.2 ms in this run. Refused batches and guards are audited too. |
| 11 | Duplicate keys have no error code | **Fixed.** | `DUPLICATE_KEY`, `FOREIGN_KEY`, `NOT_NULL` returned, inside transactions and batches as well. |
| 12 | Change feed is poll-only and carries keys only | Open, as stated upstream. | Unchanged. |
| 13 | Updating a hook needs an undocumented `replace: true` | **Fixed.** | Documented in docs/webhooks.md. The error text now names the flag. |
| 14 | Default circuit breaker holds payments for 30 s | Tuning note, unchanged. | |
| 15 | MCP refusals do not set `isError` | **Fixed.** | `mcp-example.mjs` reports all three refusals with `isError` set. |
| 16 | Four sessions per pool cap burst throughput | **Largely relieved** by one-request checkout. The cap itself is unchanged. | Sustained run: 500 to 600 orders/s (was 37 to 58). The sold-out burst still queues (#18). |

New in this iteration:

| # | Finding | Severity for a webstore |
| --- | --- | --- |
| 17 | **Regression:** the server fails to start on Windows while any process has `server.der` open | High |
| 18 | `GUARD_FAILED` does not say which step refused | Medium |
| 19 | Guarded decrement only: no increment, no other condition | Medium |
| 20 | Indexed mutations inside an explicit transaction are refused with `DENIED`; `EXPLAIN DELETE` does not accept an index key | Low |
| 21 | A graceful shutdown waits for an in-flight webhook whose receiver calls back into the database | Low (application-side fix) |
| 22 | `replay_hook` returned `CONFLICT` once | Low |

What held up well is listed at the end.

## 1. Certificate changes on every restart

**Status: fixed when a stable identity is configured. Default unchanged.**

By default `server.der` is still regenerated at each `serve`, and a stock driver pool created before a restart still fails forever with `CONNECT_FAILED` (the `restart` scenario still prints `confirmed`).

New: set `PULSE_TLS_CERT_DER` and `PULSE_TLS_KEY_DER` to the paths of a self-signed localhost certificate and its PKCS#8 key, and pass fixed ports to `serve`. Measured in the `stable-identity` scenario with a plain `createPool` and no wrapper logic: four queries after a graceful restart and four after `kill -9` all answered `ok`, and the site's own pools recorded zero rebuilds.

Remaining rough edges:

- The operator has to create the certificate. PulseDB has no command for it, and plain Node cannot make an X.509 certificate without a dependency. The test shells out to `openssl` and skips itself when `openssl` is missing. On this machine `openssl` also needed a private config file, because `OPENSSL_CONF` pointed at a file that does not exist.
- A request in flight when the server stops still fails once, by design (`UNKNOWN` for a write). The pool reconnects on the next request.
- `CONNECT_FAILED` still does not distinguish "server down" from "certificate changed".

The launcher passes the two variables through when they are set. `createResilientPool` in [db.mjs](db.mjs) is kept for the default case and now also guards against #17.

**Suggested change:** a `pulsedb identity STORE` command that writes the key and certificate once, so that stable pinning does not depend on OpenSSL.

## 2. Simultaneous logins

**Status: fixed.** Logins now wait for one of four verification slots (64 waiters, 3 seconds) and saturation returns `LOGIN_BUSY`, not `DENIED`.

Measured: 12 of 12 simultaneous single-session pools signed in. 100 of 100 signed in, in 1.2 to 1.3 s (about 12 ms per Argon2 check with four in parallel). A wrong password returned `DENIED`. I did not manage to provoke `LOGIN_BUSY` with 100 clients, so the retry path in `db.mjs` (jittered backoff, then the same request again) is untested against a real refusal.

The process-wide login gate and the retry-on-`DENIED` hack are removed from `db.mjs`.

## 3. Conditional UPDATE

**Status: fixed for the stock case.**

```sql
UPDATE shop.stock SET available = available - @q WHERE id = @k AND available >= @q
-- {"affected":1}, or {"affected":0} when there is not enough
UPDATE shop.stock SET available = available - @q
WHERE productid = @p AND locationid = @l AND available >= @q
-- same, through the composite index
```

The JSON form is `{"op":"decrement","table":...,"id" | "by":...,"column":...,"amount":...}`. Column rights are enforced: the catalogue account and a decrement of an ungranted column are both `DENIED` (automated in `permissions`).

Effect on the shop, same workloads as before:

| Workload | `CONFLICT` retries at `62df25d` | Transaction path at `4023056` | Atomic path at `4023056` |
| --- | ---: | ---: | ---: |
| 100 buyers, 10 units | 26 to 28 | 25 to 27 | 0 |
| 240 orders, 8 SKUs, 24 in flight | 212 to 239 | 205 to 226 | 0 |
| 60 two-item carts | 34 to 42 | 39 | 0 |

See #19 for what the new form does not cover.

## 4. UPDATE and DELETE by index key

**Status: fixed for complete index keys.** Verified on a scratch table with an index on `(a, b)`: `UPDATE` and `DELETE` with both columns bound work in either column order and return an affected count. Two matching rows return `AMBIGUOUS_KEY` and change nothing. No match returns `{"affected":0}`. A predicate without an index returns `INDEX_NOT_FOUND`. There is no scan fallback, as documented.

The shop's stock decrement now goes straight through `(productid, locationid)`, which removed one read per cart line. See #20 for two edges.

## 5. Integers above 2^53

**Status: fixed in the Node driver.**

- Reading: a value outside the safe range arrives as `bigint` (`9007199254740993n`), including from `SUM`.
- Writing: an unsafe `Number` throws `UNSAFE_INTEGER` in the driver before dispatch. A `bigint` up to `9223372036854775807n` is stored exactly. One above that is refused by the server (`INVALID: invalid type`).

Two consequences for an application:

- A column can now return `number` for small values and `bigint` for large ones. Code that does arithmetic on such a column has to handle both. `JSON.stringify` throws on `bigint`, so [server.mjs](server.mjs) now serializes them as strings.
- The HTTP `/api` endpoint is unchanged and correct on the wire, but a client that uses `JSON.parse` still rounds (the shop's admin client read `9007199254740992`). This is documented upstream. It needs the same reviver the driver uses.

## 6. Round trips per checkout

**Status: fixed.** Measured with the pool's `requests` counter on one warm session:

| Path | One item | Two items | Sold-out answer | Serial single-item p50 / p95 |
| --- | ---: | ---: | ---: | --- |
| Explicit transaction | 9 | 11 | 5 | 20.7 / 32.1 ms |
| Atomic batch | 1 | 1 | 3 | 5.5 / 6.2 ms |

The batch the shop sends: insert the order, guard each price, decrement each stock row by index, `insert_many` the lines, insert the payment request. It is all or nothing. A refused batch left no order behind in any test, including the permission tests where a later step was `DENIED`.

Things I checked because a store depends on them:

- **Idempotency.** The order insert is the first step, so a repeated UUID answers `DUPLICATE_KEY` before any guard can fail. The shop then reads the stored order and compares carts. After a lost reply the rerun finds the order this way (`lost-reply` scenario).
- **`operation_id`.** Replaying a batch with the same `operation_id` returned the original `{"applied":3}` and did not apply twice. The same id with a different body returned `INVALID: operation id already used`. The shop does not use it: the order UUID as primary key already gives the same protection without depending on receipt retention.
- **Outbox.** A `payment_requests` row inserted by a batch fires the webhook exactly like one inserted in a transaction. All payment tests pass on the atomic path.
- **Crash.** `kill -9` in the middle of 120 atomic checkouts: every order complete or absent.
- **Limits.** 64 steps accepted, 65 refused. A batch with only guards is refused. A batch inside a transaction is `DENIED`.

## 7. Missing SQL

**Status: open, unchanged.** `LIKE`, `IN`, `OR`, a second join, `OFFSET`, `HAVING`, subqueries and ordering by an unprojected column all still return `INVALID`. Range predicates still scan. The shop still filters its cached catalogue in JavaScript and reads a receipt in three statements.

With checkout fixed, this is now the main thing between the sample and a real catalogue. Order of value for a store: text search, `IN` lists, keyset or `OFFSET` paging, a second join.

## 8. Webhook Idempotency-Key

**Status: open, unchanged.** PulseDB sends its delivery ID. The payload template carries the order UUID and the receiver deduplicates on it.

## 9. Operational status without an administrator

**Status: mostly fixed.** `{"op":"set_monitor","user":"shop_ops","enabled":true}` at provisioning, then `{"op":"monitor"}` through the driver's `monitor()`.

What `shop_ops` gets: `halted`, `queue_depth`, write flush counters, `automatic` (rotations, retired, errors, WAL bytes), `audit_export` (attached, pending, bytes, failures), `deliveries` (pending, dead letters, oldest age, limits) and history counts. `write_stats`, `audit` and `delivery_history` stay `DENIED` for it, and `monitor` is `DENIED` for the catalogue and checkout accounts (automated in `permissions`).

The ops page now runs on this alone. The site holds an administrator session only when started with `SHOP_OPS_DETAIL=1`.

Still missing for an ops page:

- Per-delivery status (which order's payment is stuck, attempts, last HTTP code). `monitor` has totals only. `delivery_history` still needs an administrator.
- `monitor.audit_export` has no exported-through position, which `write_stats.audit_export.through` has. The page can show the backlog but not progress.
- Changing the grant revokes the account's sessions, so it has to happen before pools sign in. This is documented and sensible. It is easy to trip over when adding the grant to a running system.

**Suggested change:** a payload-free delivery list (`id`, `hook`, `status`, `attempts`, `code`, `age`) under the same monitoring grant.

## 10. Audited reads

**Status: open.** Unchanged in substance. A single-row `get` by the catalogue account measured p50 5.2 ms, p95 5.8 ms in this run (3.1 ms in the previous assessment, the same read by the administrator over HTTP now measures 5.2 ms too, so I read the difference as machine state, not as an engine change).

New data point: with one-request checkout the audit volume per order fell. The 240-order sustained run exported 1,241 to 1,572 audit records on the atomic path against 3,611 to 3,721 on the transaction path. Guards and refused batches are audited.

The audited read is now the largest single cost in a sold-out answer (#18).

## 11. Error codes for constraint violations

**Status: fixed.** A duplicate primary key returns `DUPLICATE_KEY`, a missing parent `FOREIGN_KEY`, a missing required field `NOT_NULL`. Verified in autocommit, inside a transaction and inside a batch. The checkout relies on `DUPLICATE_KEY`.

## 12. Change feed

**Status: open, unchanged.** Poll, then `get_many`, then acknowledge. The durable cursor again survived every restart.

## 13. `replace: true` on hooks

**Status: fixed.** Documented, and the error now reads `Use replace: true with the current revision for an existing webhook only`.

## 14. Circuit breaker defaults

**Status: tuning note, unchanged.**

## 15. MCP isError

**Status: fixed.** Refused tool calls now carry `isError: true` and keep the JSON body.

## 16. Four sessions per pool

**Status: largely relieved, cap unchanged.** A checkout now holds a session for one request (about 5 ms) where it held it for nine or more.

| Workload | Transaction path p50 / p95 | Atomic path p50 / p95 |
| --- | --- | --- |
| Sustained, 240 orders, 24 in flight | 348 to 433 / 891 to 2,132 ms | 39 to 45 / 43 to 75 ms |
| 60 overlapping two-item carts | 621 / 739 ms | 236 / 281 ms |
| Burst, 100 buyers for 10 units, all buyers | 533 to 626 / 723 to 848 ms | 475 to 550 / 528 to 610 ms |
| Same burst, the 10 winners only | 217 to 248 / 336 to 411 ms | 92 to 123 / 100 to 134 ms |

The burst barely moved for the losers. The reason is #18, not the pool size alone.

## 17. Regression: startup fails while `server.der` is open (Windows)

**Status: new in `4023056`. High.** `src/net.rs` now publishes the certificate by writing a temporary file and renaming it over `server.der`. On Windows the rename fails if any process has `server.der` open, and the server exits:

```
Error: Io(Os { code: 5, kind: PermissionDenied, message: "Access is denied." })
```

Reproduction (automated in `findings`, on its own throwaway store): start the server once, open `server.der` for reading from another process, start the server again. It fails. Close the file and it starts. With a client polling the file in a loop, 25 of 30 starts failed.

Why it matters: reading `server.der` after a restart is exactly what a client must do to re-pin when no stable identity is configured. So the clients that are waiting for the server to come back can stop it from coming back. In the suite it hit once in six restart-heavy runs, as a `crash` test where the engine did not restart after `kill -9`. A backup agent or virus scanner holding the file would do the same.

I did not rerun the old binary. The previous build wrote the file in place, and the same tests never failed this way in the previous assessment.

Workaround in [launch.mjs](launch.mjs): `endpoint()` refuses to read the file while the server is starting, and `start()` retries a failed start up to five times. After that change, three restart reruns and the final full run all passed with zero start retries. A stable identity (#1) removes the need to reread the file at all, but the server still rewrites `server.der` at each start, so an external reader can still block it.

**Suggested change:** on Windows retry the replacement for a short time, or skip it when the bytes on disk already match. With a configured identity the file never changes, so the second option removes the problem for that setup.

## 18. `GUARD_FAILED` does not say which step refused

**Status: new. Medium.** A batch that fails a price guard, hits a missing stock row or runs out of stock returns the same `GUARD_FAILED` with no step index. A store has to tell the customer which of those happened, so the shop follows every refusal with two more reads (prices with `get_many`, then stock by index). Both are audited reads at about 5 ms each.

Measured: a sold-out answer costs 3 requests against 1 for a successful order. In the 100-buyer burst the 90 losers account for 270 of the 280 native requests, and they queue on four sessions. That is why burst p50 stayed near 500 ms while the sustained run fell to 40 ms.

The follow-up reads also run after the batch, so they describe a slightly later state. The shop treats "everything looks fine now" as a race and sends the batch again, a bounded number of times. This did not occur in any run (`guardRaces: 0`).

**Suggested change:** return the zero-based index of the failing step with `GUARD_FAILED`, for example `{"error":"GUARD_FAILED","step":3}`. It discloses nothing the caller could not already learn by sending the steps one at a time, and it makes a decline a single request.

## 19. Guarded decrement only

**Status: new. Medium.** The new form is deliberately narrow:

```sql
UPDATE shop.stock SET available = available + 1 WHERE id = 1
-- INVALID: expected literal or parameter at token 7
UPDATE shop.stock SET available = available - 1 WHERE id = 1 AND available >= 2
-- INVALID: decrement and guard must match at token 17
UPDATE shop.stock SET available = 5 WHERE id = 1 AND available > 0
-- INVALID: trailing SQL at token 11
```

`{"op":"decrement", "amount": -1}` is refused as well (`positive integer quantity required`).

What a store cannot do atomically yet: restock or return an item to stock (cancellation, refund, failed payment), keep a safety margin (`available - @q >= reorder_at`), or flip a status only from an expected state (`SET status = 'paid' WHERE id = @id AND status = 'pending'`). The last one is possible inside a batch with a `guard` step followed by an `update`, which is a good pattern and worth documenting as such. Increments still need read, compute, write in a transaction, with `CONFLICT` retries under contention.

The shop does not cancel orders, so it did not need these. A real store would on day one.

**Suggested change:** an `increment` operation (unguarded, or guarded by an upper bound), accepted in batches. Then compare-and-set on one column.

## 20. Two edges of indexed mutations

**Status: new. Low.**

- Inside an explicit transaction, `{"op":"decrement","by":{...}}` returns `DENIED`. The documentation says this form is rejected there, and the reason is sound, but `DENIED` reads as a permission problem and sent me to the grants first. The same decrement by primary key works inside a transaction. `INVALID` with a message, or a dedicated code, would be clearer.
- `EXPLAIN DELETE FROM t WHERE a = 1 AND b = 2` returns `INVALID: trailing SQL at token 9`, while the `DELETE` itself works. The plan for an indexed delete cannot be inspected.

## 21. Graceful shutdown and a webhook receiver that calls back

**Status: new. Low. Fixed in the application.** In the first runs on this build a graceful stop under checkout load sometimes took about 1.65 s (2 of 3 suite runs, 1 of 6 in a separate probe) against 20 to 30 ms normally. Idle stops and stops under catalogue-only load were always fast.

Likely cause, not proven: the server drains in-flight webhook attempts before it exits. The shop's payment receiver records the outcome in PulseDB before it answers, and its pool waited up to 1.5 s for the database to come back. So the server waited for a receiver that was waiting for the server. The 1.65 s matches that wait.

Fix in [launch.mjs](launch.mjs): the receiver's pool now gives up after 150 ms and answers 503, and PulseDB redelivers after the restart. After the change, 20 of 20 graceful stops under checkout load took 21 to 48 ms, and four later restart tests measured 73 to 82 ms of database downtime three times and 289 ms once.

Nothing was lost or duplicated in the slow cases. The same shape would appear with any receiver that writes back to the store, which is the pattern the brief prescribes, so it deserves a sentence in docs/webhooks.md.

## 22. `replay_hook` returned `CONFLICT` once

**Status: new. Low.** In one of six runs of the `webhooks` scenario, `{"op":"replay_hook",...}` over HTTP as administrator failed with `CONFLICT` while payments were being recorded. Sending it again worked. The test now retries it like other administrative writes. I could not reproduce it on demand. Worth knowing for any operator tooling built on `replay_hook`.

## What held up well

- **Everything from the previous assessment still holds**, on both checkout paths: no overselling in four maintenance and audit configurations, complete-or-absent orders after `kill -9`, exactly-once charging through the outbox with failing, slow and forgetful receivers, dead-letter replay, durable change-feed cursor.
- **The old checkout path is unbroken.** The unchanged transaction code passes the whole suite on the new build, with figures in the same range as before. Adopting the new operations is optional.
- **Atomic batches are the right primitive.** One request, no conflicts, all or nothing, same grants as the individual operations. Sustained throughput rose about tenfold and p95 fell from around 1 s to 43 to 75 ms.
- **Permissions extend cleanly to the new operations.** 40 negative checks pass, 12 of them new: batches and decrements cannot touch ungranted tables or columns, a guard cannot probe a hidden column, and a refused batch leaves nothing behind.
- **Upstream took the findings seriously.** Nine of sixteen are fixed or mostly fixed, and the ones left open are stated as open with a reason.
- **Restart speed.** The engine was back in 36 to 81 ms after a graceful stop or a kill.

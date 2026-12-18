# PulseDB implementation status

This is a local, single-node prototype. Run the commands in README.md from the workspace root. Only behavior covered by the listed checks should be relied on. A passing test for one example does not imply full SQL, durability or policy coverage.

| Area | Evidence | Remaining work |
| --- | --- | --- |
| 1–3 · Rust distribution | Cargo.lock, ui/management/package-lock.json, native binaries and bundled React interface | Recheck on pristine Windows and bare-metal Linux machines. Verify the container recipe. |
| 4 · Retail integration | tests/protocol.rs launches a CLI, TLS client, both MCP transports and signed HTTP receiver, kills the child and reopens its directory | Add network cancellation and interrupted shutdown coverage. |
| 5 · Storage | src/storage.rs and src/model.rs, checksummed WAL and immutable content-addressed payloads. Storage tests cover torn tails and corrupt records. src/pages.rs, src/layout.rs and src/pool.rs implement disk-backed rows and indexes, a shared cache and spill for row bodies. PC04 reuses unchanged pages for up to seven successive incremental generations. Streaming checkpoints with concurrent writes, bounded log copying, offline compaction to a fresh directory, backup, restore and read-only inspection are available. Injected failures cover partial log writes, failed sync, post-sync interruption and both sides of manifest publication. | Bound index creation and recent keys, reduce directory memory, qualify filesystem guarantees and reclaim retired generations online. |
| 6 · Transactions | src/engine.rs, structurally shared snapshots, configurable durable autocommit groups, FIFO handoff, write timings, retries, disjoint explicit updates and a staged WAL byte limit. src/record.rs shares unchanged cells. src/snapshots.rs tracks explicit transactions and checkpoints. Per-key sequences survive cache eviction and checkpoint switches. src/history.rs bounds receipts and rejects expired retries under an explicit policy. | Extend dependency validation to inserts, deletes, foreign keys and unique fields. Add client reconciliation helpers. |
| 7 · SQL and documents | src/sql.rs and src/query.rs, composite equality indexes, JSON pointer replacement, tests/retail.rs and tests/invariants.rs | Primary-key updates and deletes only. Extend grammar, cost planning, indexes, document patches and streaming. |
| 8 · Relationships | src/relations.rs and tests/retail.rs, nine-row fixture, stale plans and shared products | Composite keys, multiple roots, reparenting by primary key update and spill. |
| 9 · Security | Argon2id accounts, scoped grants, denials, generations and nested roles and separate AI identities | Tenant and column policies, API keys, throttling, complete audit and revocation tests. |
| 10 · Clients and events | src/net.rs, src/cli.rs, embedded Session and committed changes. src/streams.rs supports persisted consumer positions, lag, opt-in retention and explicit gap handling. tests/history.rs and tests/protocol.rs exercise the receipt window and eviction. | Pooling, streaming, prepared statements, field projections, filtered subscriptions and optional C# SDK. |
| 11 · MCP | src/http.rs and tests/protocol.rs, real stdio and Streamable HTTP clients, eight tools and independent delete approval | Additional tools, resources, prompts, protocol authorization and approvals for outbound configuration. |
| 12 · Webhooks | src/events.rs, filtered committed INSERT, HMAC, transactional queue, retries across process termination, local fixture and separate limits on successful and dead-letter records | No production destinations. Expand filter grammar, leases, event types, batching, replay and destination policies. |
| 13 · Administration | ui/management, including administrator write timings, row and index statistics, checkpoint controls, page reuse, history limits, snapshot inspection and browser smoke at 1340 and 390 pixels | Relationship graph, policy simulator, richer webhook editor, continuous telemetry and MCP tool inspector. |
| 14–16 · Verification | tests/, benches/, src/bench.rs, benchmarks/ | Random-key and long-duration checkpoint tests, detailed allocation accounting and equivalent external database comparisons. |

## Coverage boundaries

The first integration path runs through the engine, native protocol, console and MCP. The demo uses Retail and Automation, grants on databases, tables and collections, a manually approved cascade and one local webhook destination. It omits arbitrary network destinations and broad AI write access. The seeded tables illustrate the supported subset of each domain.

The memory-resident catalog, uncheckpointed keys, pending deliveries and single writer limit this prototype to development stores. [History limits](docs/operations.md#history-limits-and-safe-retries) require explicit activation. Active approvals are protected. Operators must decide how to archive old audit and dead-letter records. Old manifests and WAL files remain on disk. Desktop and mobile-width UI tests use Chrome on Windows. The Linux target is Ubuntu 24.04 under WSL. There is no optional C# client, Windows service installer, MySQL wire adapter, distributed transaction manager, replication or automatic failover.

## Prioritized next work

1. Compare cache allocation for rows and index pages under random updates and point reads. Measure lookup latency, page misses and full consolidation cost across multiple readers. Spill index creation and recent membership changes to sorted runs.
2. Track durable references independently of snapshots and reclaim retired generations and blobs safely. Bound pending work through admission control and add history export.
3. Extend indexes, SQL and relationship planning. Add statement cancellation, prepared queries, result streaming, predicate and projection policies, stronger session controls and complete audit coverage.
4. Add approved destination management, webhook replay, delivery leases and batching. Extend MCP discovery and improve administration and diagnostics.
5. Check native packaging on fresh machines and compare equal durability workloads on larger datasets.

## Latest verification

The [PC04 experiments](benchmarks/indexes.md) include a 139.7 MiB secondary index built and verified under a 128 MiB process address-space limit. The import used 33 checkpoints. In a separate 65,536-row workload, median reopen RSS fell from 43.3 to 4.0 MiB and median checkpoint time after a 64-row change fell from 267.88 to 30.01 ms. The 1,024 indexed lookups took 26% longer. The small-change results exclude periodic full checkpoints. Bounded history kept the latest segment near 25 KB after 1,024 durable operations on an otherwise empty table.

Run `cargo test --locked --test incremental --test history` for multi-page probes, version transitions, backup independence, consolidation, corruption and eviction. The [verification report](docs/verification.md) covers Windows and Ubuntu under WSL. Keep a verified rollback copy before upgrading. PC04 requires the current reader.

## Earlier measurements

The [paged storage experiments](benchmarks/paging.md) compare PC03 with its predecessor. Median Windows reopen time fell from 403 to 138 ms with 100,000 small rows. The new checkpoint took longer to write. An embedded Linux workload opened, scanned and compacted a 1.01 GiB checkpoint with a 128 MiB process address-space limit. Peak resident memory was 52.2 MiB. The test capped retained events and used no secondary indexes. Run `cargo test --locked --test pages` for spill, replay, eviction, snapshot and corruption coverage. This result predates PC04.

The [checkpoint and memory experiments](benchmarks/checkpoints.md) compare Windows and Linux runs with the prior server. On Windows with 100,000 rows, 500 scheduled writes/s and one reader holding a snapshot, the median scheduled p99 fell from 250.28 to 21.86 ms across seven runs per version. Sampled peak working set fell from 262.4 to 117.1 MiB. Checkpoint completion rose from 261 to 380 ms and reopen time rose from 351 to 490 ms. Test a pinned reader, the transaction budget, seeded recovery and four concurrent writers with `cargo test --locked --test checkpoints`. The continuation fault cases cover multi-chunk log copying, an additional commit during the final sync window, simulated disk exhaustion and an abrupt subprocess exit on both sides of manifest publication.

See [verification](docs/verification.md) and [write measurements](benchmarks/writes.md). In three short Windows trials with 100,000 rows and four writers the median rose from 64 to 700 updates/s. The log grew by the same 35,326 bytes per trial. The [scheduled workload](benchmarks/writes.md#scheduled-arrivals) measures delay before dispatch, wait overshoot, peak queue depth, and latency through a checkpoint. Exercise queue failure handling with `cargo test --locked --lib engine::faults`, snapshot conflicts with `cargo test --locked --test transactions`, and durable delivery positions with `cargo test --locked --test streams`.

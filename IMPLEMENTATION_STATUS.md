# PulseDB implementation status

This is a local, single-node prototype. Run the commands in README.md from the workspace root. Only behavior covered by the listed checks should be relied on. A passing test for one example does not imply full SQL, durability or policy coverage.

| Area | Evidence | Remaining work |
| --- | --- | --- |
| 1–3 · Rust distribution | Cargo.lock, ui/management/package-lock.json, native binaries and bundled React interface | Recheck on pristine Windows and bare-metal Linux machines. Verify the container recipe. |
| 4 · Retail integration | tests/protocol.rs launches a CLI, TLS client, both MCP transports and signed HTTP receiver, kills the child and reopens its directory | Add network cancellation and interrupted shutdown coverage. |
| 5 · Storage | src/storage.rs and src/model.rs, checksummed WAL and immutable content-addressed payloads. Storage tests cover torn tails and corrupt records. src/pages.rs and src/pool.rs implement disk-backed rows, shared cache budgets and spill. Streaming checkpoints with concurrent writes, bounded log copying, offline compaction to a fresh directory, backup, restore and read-only inspection are available. Injected failures cover partial log writes, failed sync, post-sync interruption and both sides of manifest publication. | Secondary indexes, recent keys and historical metadata remain resident. Bound index memory, qualify filesystem guarantees and reclaim retired generations online. |
| 6 · Transactions | src/engine.rs, structurally shared snapshots, configurable durable autocommit groups, FIFO handoff, write timings, retries, disjoint explicit updates and a staged WAL byte limit. src/record.rs shares unchanged cells. src/snapshots.rs tracks explicit transactions and checkpoints. Per-key sequences survive cache eviction and checkpoint switches. | Extend dependency validation to inserts, deletes, foreign keys and unique fields. Bound receipt retention. |
| 7 · SQL and documents | src/sql.rs and src/query.rs, composite equality indexes, JSON pointer replacement, tests/retail.rs and tests/invariants.rs | Primary-key updates and deletes only. Extend grammar, cost planning, indexes, document patches and streaming. |
| 8 · Relationships | src/relations.rs and tests/retail.rs, nine-row fixture, stale plans and shared products | Composite keys, multiple roots, reparenting by primary key update and spill. |
| 9 · Security | Argon2id accounts, scoped grants, denials, generations and nested roles and separate AI identities | Tenant and column policies, API keys, throttling, complete audit and revocation tests. |
| 10 · Clients and events | src/net.rs, src/cli.rs, embedded Session and committed changes. src/streams.rs supports persisted consumer positions, lag, opt-in retention and explicit gap handling. | Pooling, streaming, prepared statements, field projections, filtered subscriptions and optional C# SDK. |
| 11 · MCP | src/http.rs and tests/protocol.rs, real stdio and Streamable HTTP clients, eight tools and independent delete approval | Additional tools, resources, prompts, protocol authorization and approvals for outbound configuration. |
| 12 · Webhooks | src/events.rs, filtered committed INSERT, HMAC, transactional queue, retries across process termination and local fixture | No production destinations. Expand filter grammar, leases, event types, batching, replay and destination policies. |
| 13 · Administration | ui/management, including administrator write timings, page statistics, checkpoint controls, snapshot inspection and browser smoke at 1340 and 390 pixels | Relationship graph, policy simulator, richer webhook editor, continuous telemetry and MCP tool inspector. |
| 14–16 · Verification | tests/, benches/, src/bench.rs, benchmarks/ | Sustained checkpoint and large-index tests, detailed allocation accounting and equivalent external database comparisons. |

## Coverage boundaries

The first integration path runs through the engine, native protocol, console and MCP. The demo uses Retail and Automation, grants on databases, tables and collections, a manually approved cascade and one local webhook destination. It omits arbitrary network destinations and broad AI write access. The seeded tables illustrate the supported subset of each domain.

The memory-resident catalog, unbounded historical metadata and single writer limit this prototype to development stores. Desktop and mobile-width UI tests use Chrome on Windows. The Linux target is Ubuntu 24.04 under WSL. There is no optional C# client, Windows service installer, MySQL wire adapter, distributed transaction manager, replication or automatic failover.

## Prioritized next work

1. Page secondary indexes and retained history. Measure memory as key cardinality grows under the same 128 MiB process limit. Test several slow readers and repeated checkpoint cycles. Profile cold WAL startup and checkpoint cost.
2. Track durable references independently of snapshots and reclaim retired generations and blobs safely. Apply retention to receipts, outbox records and audit history.
3. Extend indexes, SQL and relationship planning. Add statement cancellation, prepared queries, result streaming, predicate and projection policies, stronger session controls and complete audit coverage.
4. Add approved destination management, webhook replay, delivery leases and batching. Extend MCP discovery and improve administration and diagnostics.
5. Check native packaging on fresh machines and compare equal durability workloads on larger datasets.

## Latest verification

The [paged storage experiments](benchmarks/paging.md) measure PC03 against the previous release. Median Windows reopen time fell from 403 to 138 ms with 100,000 small rows. The new checkpoint took longer to write. An embedded Linux workload opened, scanned and compacted a 1.01 GiB checkpoint with a 128 MiB process address-space limit. Peak resident memory was 52.2 MiB. The test capped retained events and used no secondary indexes. Run `cargo test --locked --test pages` for spill, replay, eviction, snapshot and corruption coverage. New generations require the current reader. Retain a verified backup made with the earlier executable for rollback.

## Earlier measurements

The [checkpoint and memory experiments](benchmarks/checkpoints.md) compare Windows and Linux runs with the prior server. On Windows with 100,000 rows, 500 scheduled writes/s and one reader holding a snapshot, the median scheduled p99 fell from 250.28 to 21.86 ms across seven runs per version. Sampled peak working set fell from 262.4 to 117.1 MiB. Checkpoint completion rose from 261 to 380 ms and reopen time rose from 351 to 490 ms. Test a pinned reader, the transaction budget, seeded recovery and four concurrent writers with `cargo test --locked --test checkpoints`. The continuation fault cases cover multi-chunk log copying, an additional commit during the final sync window, simulated disk exhaustion and an abrupt subprocess exit on both sides of manifest publication.

See [verification](docs/verification.md) and [write measurements](benchmarks/writes.md). In three short Windows trials with 100,000 rows and four writers the median rose from 64 to 700 updates/s. The log grew by the same 35,326 bytes per trial. The [scheduled workload](benchmarks/writes.md#scheduled-arrivals) measures delay before dispatch, wait overshoot, peak queue depth, and latency through a checkpoint. Exercise queue failure handling with `cargo test --locked --lib engine::faults`, snapshot conflicts with `cargo test --locked --test transactions`, and durable delivery positions with `cargo test --locked --test streams`.

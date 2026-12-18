# PulseDB implementation status

This is a local, single-node prototype. Run the commands in README.md from the workspace root. Only behavior covered by the listed checks should be relied on. A passing test for one example does not imply full SQL, durability or policy coverage.

| Area | Evidence | Remaining work |
| --- | --- | --- |
| 1–3 · Rust distribution | Cargo.lock, ui/management/package-lock.json, native binaries and bundled React interface | Recheck on pristine Windows and bare-metal Linux machines. Verify the container recipe. |
| 4 · Retail integration | tests/protocol.rs launches a CLI, TLS client, both MCP transports and signed HTTP receiver, kills the child and reopens its directory | Add network cancellation and interrupted shutdown coverage. |
| 5 · Storage | src/storage.rs and src/model.rs, checksummed WAL and immutable content-addressed payloads. Storage tests cover torn tails and corrupt records. An administrator checkpoint during service, offline compaction to a fresh directory, backup, restore and read-only inspection are available. Injected failures cover partial log writes, failed sync, post-sync interruption and both sides of manifest publication. | The catalog and row metadata remain resident. Bound resident data, qualify filesystem guarantees, track readers and reclaim retired generations online. |
| 6 · Transactions | src/engine.rs, structurally shared snapshots, configurable durable autocommit groups, FIFO handoff, write timings, retries and disjoint explicit updates | Extend dependency validation to inserts, deletes, foreign keys and unique fields. Bound receipt retention. |
| 7 · SQL and documents | src/sql.rs and src/query.rs, composite equality indexes, JSON pointer replacement, tests/retail.rs and tests/invariants.rs | Primary-key updates and deletes only. Extend grammar, cost planning, indexes, document patches and streaming. |
| 8 · Relationships | src/relations.rs and tests/retail.rs, nine-row fixture, stale plans and shared products | Composite keys, multiple roots, reparenting by primary key update and spill. |
| 9 · Security | Argon2id accounts, scoped grants, denials, generations and nested roles and separate AI identities | Tenant and column policies, API keys, throttling, complete audit and revocation tests. |
| 10 · Clients and events | src/net.rs, src/cli.rs, embedded Session and committed changes. src/streams.rs supports persisted consumer positions, lag, opt-in retention and explicit gap handling. | Pooling, streaming, prepared statements, field projections, filtered subscriptions and optional C# SDK. |
| 11 · MCP | src/http.rs and tests/protocol.rs, real stdio and Streamable HTTP clients, eight tools and independent delete approval | Additional tools, resources, prompts, protocol authorization and approvals for outbound configuration. |
| 12 · Webhooks | src/events.rs, filtered committed INSERT, HMAC, transactional queue, retries across process termination and local fixture | No production destinations. Expand filter grammar, leases, event types, batching, replay and destination policies. |
| 13 · Administration | ui/management, including an administrator write timing view and browser smoke at 1340 and 390 pixels | Relationship graph, policy simulator, richer webhook editor, continuous telemetry and MCP tool inspector. |
| 14–16 · Verification | tests/, benches/, src/bench.rs, benchmarks/ | Sustained checkpoint tests, larger workloads, resource accounting and equivalent external database comparisons. |

## Coverage boundaries

The first integration path runs through the engine, native protocol, console and MCP. The demo uses Retail and Automation, grants on databases, tables and collections, a manually approved cascade and one local webhook destination. It omits arbitrary network destinations and broad AI write access. The seeded tables illustrate the supported subset of each domain.

The memory-resident catalog, unbounded historical metadata and single writer limit this prototype to development stores. Desktop and mobile-width UI tests use Chrome on Windows. The Linux target is Ubuntu 24.04 under WSL. There is no optional C# client, Windows service installer, MySQL wire adapter, distributed transaction manager, replication or automatic failover.

## Prioritized next work

1. Reduce time spent holding the writer lock during checkpoints. Compare scheduled latency and memory use with slow concurrent readers, then add disk exhaustion, interrupted directory operations and recovery under sustained contention.
2. Bound memory, report the oldest live snapshot and reclaim generations and blobs after durable and in-memory references are released. Apply retention to receipts, outbox records and audit history.
3. Extend indexes, SQL and relationship planning. Add statement cancellation, prepared queries, result streaming, predicate and projection policies, stronger session controls and complete audit coverage.
4. Add approved destination management, webhook replay, delivery leases and batching. Extend MCP discovery and improve administration and diagnostics.
5. Check native packaging on fresh machines and compare equal durability workloads on larger datasets.

## Latest verification

See [verification](docs/verification.md) and [write measurements](benchmarks/writes.md). In three short Windows trials with 100,000 rows and four writers the median rose from 64 to 700 updates/s. The log grew by the same 35,326 bytes per trial. The [scheduled workload](benchmarks/writes.md#scheduled-arrivals) measures delay before dispatch, wait overshoot, peak queue depth, and latency through a checkpoint. Exercise queue failure handling with `cargo test --locked --lib engine::faults`, snapshot conflicts with `cargo test --locked --test transactions`, and durable delivery positions with `cargo test --locked --test streams`.

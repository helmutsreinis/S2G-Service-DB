# Native release verification

Tested 19 December 2026 with synthetic stores. New Rust tests cover automatic checkpointing, deferred cleanup, archive publication, bounded capture and recovery. Counts describe distinct passing tests per platform. The embedded run exercises shared tests again without the ten protocol cases, the standalone load driver's scheduling test or the fifteen network-only sender tests.

| Check | Windows x64 | Ubuntu 24.04 x86-64 on WSL |
| --- | --- | --- |
| Rust 1.100.1, formatting and Clippy with warnings denied | Passed | Passed |
| TypeScript check and production bundle with locked dependencies | Node 22.15.1, npm 11 | Node 22.22.2, npm 10 |
| Native server, CLI and benchmark executable | Passed | Passed |
| Console build suite | 191 passed, 0 failed | 190 passed, 0 failed |
| Default protocol demo | 10 passed | 10 passed |
| Ten protocol cases repeated against standalone release binaries | 10 passed | 10 passed |
| Tests with default features disabled | 165 passed, 0 failed | 164 passed, 0 failed |
| Held request, ordered retry, shared rate, circuit probe, socket reuse, capacity rejection, retention and replay | Passed | Passed |
| Service key scope and revocation across native TLS, HTTP and MCP | Passed | Passed |
| Policy WAL and PC09 rejection by the previous reader, cleanup and restore by the new reader | Passed | Passed |
| PC10 upgrade, archive interruption and catch-up, PC11 recovery, reclamation and offline export | Passed | Passed |
| Independent upgrade from PC09 via audit limits or a tenant hook, old reader rejection and restore | Passed | Passed |
| Signed tenant delivery, revocation during a request, approval mismatch and retry after restart | Passed | Passed |
| Statement timeout, scoped cancellation, held delivery and orderly exit | Passed | Passed |
| Cross-version store, retirement, backup and restore with 12 external values | Passed | Passed |
| Partial batch after lost acknowledgment and a 503 with Retry-After | Passed | Passed |
| OAuth exchange and HTTPS receiver requiring a test client certificate | Passed | Passed |
| Webhook editor, tenant selection and preview, OAuth profile, local test, redirect rejection, replay, pause, batch preview, revision update, ordering and queue limits | Chrome at 1340 and 390 px | Browser unverified |
| Embedded example with default features disabled | Passed | Passed |
| Standalone stdio and Streamable HTTP MCP clients | Passed | Passed |
| Storefront, live stock changes, restricted reader and revocation | Integration and Chrome at 1366, 768, 390 and 320 px | Integration only |
| Node.js website example using a read-only product account | Passed | Passed |
| Node.js market example with 6,001 rows and three procedures | Passed | Passed |
| Browser sign-in, browse, SQL, live join cancellation at 390 px, procedure inspection and call preparation, write timing, checkpoint creation, page reuse, cache allocation, temporary index counters, sorter waits, recovery counts, storage limits, blob selection, pacing, reference summaries, WAL and directory counters, blob barriers, directory merge counts, shared disk coordination, peak queue position, adaptive pacing and pause limits, adaptive blob batch size, cleanup preview and apply, retention, snapshot inspection, access previews, tenant assignment, audit filtering, audit budget changes, maintenance and archive status and sign-out | Chrome at 1340 and 390 px | Browser unverified |
| Offline init, seed, checkpoint, backup, restore, check with empty PATH | Passed | Passed |
| Opt-in log benchmark, ignored by ordinary test runs | Ran separately | Ran separately |

TypeScript checks and production bundle builds ran on both platforms. The final bundles were byte-identical. Windows used a separate release target because a running console held the prior executable open. Ubuntu used a fresh source copy, a separate Rust installation and cached compiler artifacts. The ten protocol tests also ran against standalone release executables. Both systems share a development host. No .NET executable is part of the build scripts or runtime. The console is served from bundled assets. Browser automation requires Node.js and Chrome.

## Rotation and external export checks

The [engine tests](../src/automation.rs) simulate a busy checkpoint, advance the dirty timer, leave an empty log idle and release a pinned external value. The [archive tests](../src/export.rs) inject a torn acknowledgement or a stop after sync and carry both an export acknowledgement and another decision through an overlapping checkpoint. The [integration tests](../tests/automation.rs) exercise bounded retirement after restart, atomic rejection on a full queue, recovery after retention, a conflicting archive file, a copied prefix and offline authorization.

Use a release binary built at `2226398` as the first argument to [the upgrade test](../tests/rotation.mjs). Both processes use synthetic stores. The test removes the archive directory from view, writes eight decisions, terminates the process abruptly and recovers pending records. It checks the prior reader's refusal of the new WAL change and PC11 manifest, startup configuration, automatic cleanup, graceful drain, redaction and equality with the offline snapshot. A separate store commits 513 events in a single transaction while only two are retained locally. A time-triggered checkpoint runs during the outage. After the archive returns, all 513 events arrive in three consecutive files with no gaps.

```sh
cargo test --locked --test automation
cargo test --locked --lib -- engine::automation engine::export
node tests/rotation.mjs /path/to/previous/pulsedb target/release/pulsedb
node tests/storefront.mjs target/release/pulsedb --browser
```

See [benchmark methodology](../benchmarks/rotation.md) and [storefront setup](../examples/storefront/README.md) for reproduction details.

## Security checks

[Group commit fault tests](../src/faults.rs) stop the writer while three protected reads and one insert queue. All four frames sync together. An injected error after sync returns `UNKNOWN` to every caller. Reopening recovers all decisions and the write. A second test submits 132 decisions to the 128-slot queue with a 1,024-byte group target and counts all 132 committed decisions in the live snapshot. The [history test](../tests/history.rs) checks the precise serialized array length, changed limits, stale revisions, checkpoint plus WAL replay, backup and the existing history cap.

An earlier [pipeline test](../tests/transactions.rs) expected the queue peak to remain zero even after rejecting agent and transaction requests. Both platforms now queue those denials. The test verifies zero queue use for malformed input and exactly two durable denials, zero mutation frames and unchanged rows after the authorization checks.

The [upgrade check](../tests/audit-compat.mjs) opens an existing PC09 database from [b89abdf](https://github.com/helmutsreinis/S2G-Service-DB/commit/b89abdfe7dd286964a1904c43d13681891058d1c). That reader still opens the unchanged store after a checkpoint. It rejects the new `AuditLimits` and `TenantHook` changes on separate copies and both PC10 checkpoints, even when the scoped hook was retired. The current reader also verifies the retained suffix in a backup and restore.

The [tenant receiver](../tests/webhook-tenants.mjs) verifies signatures, scoped preview and sample delivery, update and delete images, and an in-flight response that fails after access is removed. Reopening under a different approved tenant leaves the original retry suspended. Restoring approval sends identical bytes and ID. A [batch test](../src/webhooks/sender/pool.rs) also removes access to an old filter column after editing a hook. It checks pending and dead-letter authorization, including after a checkpoint. Browser tests change the budget, block an ordinary route on a protected table and preview a tenant row at both widths using a reserved hostname without sending to it.

```sh
cargo test --locked --features ui --lib -- mixed_group mandatory_decisions protected_batches endpoint_approval
cargo test --locked --test history --test transactions
node tests/audit-compat.mjs previous-pc09/pulsedb target/release/pulsedb
node tests/webhook-tenants.mjs target/release/pulsedb
node ui/management/webhook-smoke.mjs target/release/pulsedb
```

See the [concurrent audit measurements](../benchmarks/audit.md) for per-platform latency, sync counts and restart checks.

[Security integration tests](../tests/security.rs) use two tenants with matching indexed values and a separate auditor. They check projection, aggregate, predicate, join, JSON path, EXPLAIN, schema, procedure and webhook boundaries. Cases include hidden fields on empty results, forged labels, invalid enrollment, a cross-tenant foreign key, a mixed pipeline, a multirow rollback, a delete and reinsert, an expiring grant during a transaction, stale permission previews and a change of tenant during a session. Saved consumers, historical deletes, backup and restart retain their scope.

[The service key test](../tests/security.rs) exercises rotation, revocation and attempts to expand a key with a database-wide grant. It checks the generated clear keys against the top-level store files and the administrative responses. A [protocol test](../tests/protocol.rs) uses one scoped key with the native TLS client, a loopback HTTP bearer and a real Streamable HTTP MCP session. All three lose access on revocation. The test stops the process, opens the store again and checks the audit trail and login result.

An initial [cascade assertion](../tests/invariants.rs) expected every statistic to stay fixed after a denial. The new durable audit entry advanced the sequence once. The test now requires precisely one new sequence, a matching denial record, unchanged customer tree, row and table counts, event count and pending deliveries. Desktop and mobile Chrome tests apply an exact read-only change, filter its audit record and check screen width. The mobile case also assigns a tenant.

[The upgrade fixture](../tests/policy-compat.mjs) starts with a checkpoint from [05bd58d](https://github.com/helmutsreinis/S2G-Service-DB/commit/05bd58d47768d9256a46dd80be7412553870e89c). That reader accepts the original store, then rejects the Policy log change and the PC09 manifest. The new reader opens the source, backup and restore, including a large external value after cleanup. The separate publication fixture keeps policies disabled so both versions can still read it.

```sh
cargo test --locked --test security --test invariants
cargo test --locked --test protocol tenant_bound_service
node tests/policy-compat.mjs previous/pulsedb target/release/pulsedb
node ui/management/smoke.mjs target/release/pulsedb
```

See the [security guide](security.md) for what is audited and [measurements](../benchmarks/security.md) for timing and log growth. These checks cover isolated synthetic fixtures. An independent security review and production qualification remain open.

## Transaction and shutdown checks

[Dependency tests](../tests/dependencies.rs) stage related inserts, a unique value transfer, a change of parent and a cascade. They check event positions, audit sequence and replay after unrelated commits. A second test rejects duplicate unique values, new inbound references and changed parents. An absent key inserted then removed by another session remains a conflict, including after event eviction. Twelve synchronized races pair a parent deletion with a new child reference. Exactly one participant may commit, and integrity is checked again after reopen.

[Fault tests](../src/faults.rs) hold the log lock to queue two writes competing for a unique value. Cancelling the leader frees that value for the follower. Shutdown rejects a third request, drains the accepted write and recovers one event. A test-only failpoint requests cancellation after WAL sync for an explicit transaction and a grouped commit. Both requests are too late and both rows recover. An uncertain flush still returns `UNKNOWN` and the final drain reports failure.

[Protocol tests](../tests/protocol.rs) interrupt a real join by deadline and by an authorized second TLS session. The test checks cross-account isolation, discards uncommitted changes, releases the snapshot and reuses the connection. The [browser smoke test](../ui/management/smoke.mjs) cancels through the original bearer and then reads the same table. A separate child process holds a signed delivery open during shutdown, completes that attempt and reopens with one durable pending item. An idle TLS peer cannot block exit. Both platforms used the opt-in parent pipe for this shutdown check.

An initial Linux crash-test run received attempt two instead of one. Node's default SIGTERM now initiates a graceful drain. The held receiver timed out and the server persisted the first attempt. The [lost-acknowledgment test](../tests/webhook-recovery.mjs) now explicitly sends SIGKILL for that interruption. The unchanged checks for identical delivery IDs, bytes, attempt numbers and deduplication pass on both platforms. This covers abrupt process death separately from a cooperative stop.

The [transaction measurements](../benchmarks/transactions.md) use the prior build and the updated build on the same host. To repeat the focused tests run the following from the workspace root with the UI bundle built.

```sh
cargo test --locked --no-default-features --test dependencies
cargo test --locked --lib cancel
cargo test --locked --features ui --test protocol -- cancellation shutdown
```

## File publication and recovery

The [fault suite](../src/faults.rs) deliberately poisons the view lock separately from the log mutex. After either an explicit or a grouped publication failure, the diagnostic flag must report a halt before the next write. The next group must leave the WAL length unchanged. Reopening must recover the first committed row exactly once. A second test poisons both locks and checks that diagnostics still work and the queue rejects writes. Checkpoint tests force a directory flush to fail after the active marker becomes visible, then verify recovery of concurrent writes. Blob barrier failure tests verify that neither commit path appends a referencing frame.

The [file tests](../src/storage.rs) exercise a real directory, a missing path, a Unicode name, a duplicate destination and temporary name cleanup. Windows also rejects a regular file as a directory and checks for embedded NULs before the [platform call](../src/winfs/lib.rs). The [scan test](../src/pages.rs) forces a missing base, an invalid page number and a missing backing segment. Each case returns one error, with no later overlay rows. Ordinary memory-only membership scans still work.

The [compatibility check](../tests/publication-compat.mjs) used [05bd58d](https://github.com/helmutsreinis/S2G-Service-DB/commit/05bd58d47768d9256a46dd80be7412553870e89c) in this run to create a checkpoint and a later WAL entry in a directory with a non-ASCII name. The new server reads both, publishes additional generations and reclaims old data. The test crosses the incremental generation limit because a shorter sequence can leave older segments protected. It requires positive removed bytes and at least two directory barriers. Both readers verify twelve rows in the source, backup and restore, including a final write after the last checkpoint. The driver checks the full external values through indexed reads. This is a process-recovery check. Physical power loss was outside the test environment.

Run the commands below from the repository root with a copy of the previous release as the first server path. Append `.exe` to server paths on Windows. The [publication measurements](../benchmarks/publication.md) include the corresponding native TLS workload.

```sh
cargo test --locked --workspace --no-default-features --lib
node tests/publication-compat.mjs previous/pulsedb target/release/pulsedb
node benchmarks/publication.mjs target/release/pulsedb
```

## Previous destination traffic checks

The [editor smoke test](../ui/management/webhook-smoke.mjs) selects approved synthetic Bearer and OAuth HTTPS profiles without sending to either. It switches to a loopback-only receiver, configures a filter and JSON payload, verifies a signed PATCH with a public header and encoded query, rejects a redirect, replays the original delivery ID, then pauses, resumes and edits the hook. A separate [sender test](../src/webhooks/sender.rs) checks bounded metadata for an oversized response and confirms that modifying the preview invalidates the test send. The [TLS exercise](../src/webhooks/sender/tests_tls.rs) issues ephemeral certificates, requires mutual TLS on the local issuer and receiver, checks the encoded client credentials and scope, and observes two callers sharing one token. A receiver 401 triggers cache invalidation. The next request obtains a new token. The same test verifies a separate certificate-only route. Only test builds can direct this exact reserved hostname to the local TLS fixture. All HTTP deliveries went to controlled local receivers. Public DNS, remote TLS handshakes and third-party authentication remain unverified.

Run these checks from the repository root after building the release server and console. On Windows append `.exe` to the server path.

```sh
cargo test --locked --test webhooks
cargo test --locked --lib webhooks::
node ui/management/webhook-smoke.mjs target/release/pulsedb
node tests/webhook-recovery.mjs target/release/pulsedb
node tests/webhook-flow.mjs target/release/pulsedb
node benchmarks/traffic.mjs target/release/pulsedb
node benchmarks/workers.mjs target/release/pulsedb
node benchmarks/webhooks.mjs target/release/pulsedb
```

The [traffic test](../tests/webhook-flow.mjs) holds one response open while an update to the same key commits and a different key reaches the receiver. A 503 forces the first event to retry with its original ID, followed by the update. Two hooks share one rate limit. The test holds the single recovery probe beyond a token refill and checks no other request arrives. A full outbox rejects an entire two-hook insert. Trimming terminal history frees space. A separate byte limit blocks a test send and then a dead-letter replay. Raising it allows the same ID to succeed. Reopening verifies the policy and retained count. The [connection measurements](../benchmarks/traffic.md) count actual receiver sockets.

The PC08 compatibility run used [aa793f4](https://github.com/helmutsreinis/S2G-Service-DB/commit/aa793f462d50292ce60af80afdb098b1b983bfb4) to create a 16-row store on both platforms. This build opened it, saved an ordered batched subscription and queued an update. The earlier binary rejected the new WAL change and then rejected the PC08 store, backup and restore. This build verified 16 rows in all three directories. The console exercise used different rates at desktop and mobile widths because Save stays disabled until the administrator makes an edit.

The [release-server test](../tests/webhook-recovery.mjs) first checks invalid worker limits, missing credentials, malformed OAuth and invalid PEM input. It requires startup to fail without announcing readiness or printing the supplied synthetic credential. It then terminates the child server while the receiver holds a response open. The next offline writer adds a third event. On restart, the two original events keep their exact bytes and batch identifier through a 503 and a scheduled retry. Both histories show 503 then 204. With hook ordering and two available slots, the later event arrives separately after the earlier batch succeeds. The receiver deduplicates by delivery ID and applies each event once, including across the server crash. The [bulk check](../benchmarks/workers.md) also restarts between acknowledged batches.

## Previous worker checks

The existing single-request benchmark caught a backlog ordering error when commit IDs crossed a decimal digit boundary. The derived pending index now compares numeric sequence and ordinal within each hook. The benchmark keeps its original order assertion. A regression test compares positions 99-1, 99-2, 99-10 and 100-1 and checks the legacy event format. Parallel completion and delayed retries can still reorder results for unordered subscriptions.

In the PC07 compatibility run on both platforms, the previous release created a checkpoint with 16 rows. The new server registered a batched UPDATE hook and changed a product through its TLS client. A pending delivery appeared suspended without a receiver. The previous binary rejected WorkerHook replay and then the PC07 manifest. The new reader verified the 16 rows in the original, backup and restored store. A separate local demo setup initially raced a schema change with a worker acknowledgment and returned a transaction conflict. The setup now allows the test queue to drain before changing the schema.

## Previous managed hook checks

In the PC06 compatibility run on both platforms, [57aae16](https://github.com/helmutsreinis/S2G-Service-DB/commit/57aae16b969e9c5119b237f6eaf794e1acd4e88c) created a 16-row store and checkpoint. The new server registered a managed UPDATE hook and changed a product through its TLS client. A pending delivery remained suspended without a receiver. The older reader rejected the new WAL variant and then rejected the PC06 store, backup and restore. The updated reader verified all sixteen rows in each. See the [operator guide](webhooks.md).

The first Ubuntu embedded run reported `directory locked` during the immediate reopen in `disk_full_in_continuation_leaves_original_log_appendable`. Three consecutive isolated repetitions passed, followed by a clean full embedded rerun. The cause was not established. The exclusive lock was left intact. A Windows link attempt against the running demo failed, so the verified binaries were built in a separate target directory. An early sender test omitted required history settings and the browser exercise initially selected the wrong history entry after a redirect. Both test setups were corrected before the final passes.

## Previous procedure and pipeline checks

On Windows and Ubuntu, [86724ac](https://github.com/helmutsreinis/S2G-Service-DB/commit/86724ac38aff0a2fc06c7f2d44791ca9fd7f69a4) created a PC04 store. The new server opened the store and created and called a two-step procedure. The old executable rejected the new Procedure WAL variant before checkpointing. After checkpointing it rejected the PC05 manifest, including both the backup and the restored directory. The new server read the updated value, listed and called the procedure and verified the data in all three directories. A separate seed, checkpoint, backup and restore kept all sixteen rows. The child processes ran with an empty PATH. Keep a backup from the original release before enabling procedures.

Run `cargo test --locked --test procedures` to check transaction rollback, caller permissions, grants, revocation, undeclared bindings, malformed definitions, audit redaction, catalog recovery and retries of sized writes. Run `cargo test --locked --lib pipeline::tests` and `cargo test --locked --lib login::tests` to check sizing behavior, message budgets, shared login windows and slot expiry. Run `cargo test --locked --test protocol scoped_procedure` for the HTTP and TLS case. Four incorrect HTTP attempts and one incorrect native attempt exhaust one normalized account’s window. Both transports reject a subsequent login. A new process starts with an empty window.

The Chrome check created a point-read procedure in Query, inspected the stored steps and grants in Procedures, prepared its call, bound a key and checked the result at both viewport widths. The [Node.js website test](../tests/website.mjs) checked direct and procedure reads, a missing key, invalid input, denial of a product write and a customer read, granting and revoking execution on an open session, invalidating that session and signing out. It ran on both platforms separately from Cargo.

The [market test](../tests/market.mjs) initializes a fresh store, refuses to seed it twice, joins orders to customers and checks a nested receipt against the order lines and payment. It also checks procedure results, terminates the child server and verifies all 6,001 rows in 13 tables and collections on reopen. Run `node tests/market.mjs target/release/pulsedb` with Node.js 22, adding `.exe` on Windows. The initial import tried to duplicate an index that a foreign key had already created. Removing the redundant definition fixed the import on a fresh store.

The [sustained trials](../benchmarks/auto.md) use the optimized native driver. Each successful run validates the per-update results, group and frame counts, reads and recovered final tags. The first development build needed an explicit percentile argument type. Clippy also requested the integer multiple check in the schedule. Both issues were corrected before release testing.

After observing the timing-only policy shrink batches under sustained load, we updated the client and the example to account for waiting commands. Both platforms repeated formatting, Clippy, the complete console and embedded suites, five procedure tests and seven protocol tests, with the latter seven using the same standalone release servers as the first pass. The follow-up measurements used the rebuilt release driver. Server code was unchanged.

## Earlier checks

On Windows and Ubuntu, [2250e2a](https://github.com/helmutsreinis/S2G-Service-DB/commit/2250e2a5a20964fbe44a80c6e9e8b83e40a427af) and the updated server each created a store with sixteen committed 40 KiB payloads. The updated writer inserted two rows in one parameterized SQL statement and fourteen with a pipeline, then repeated the pipeline with unchanged operation IDs and checked the same receipts. The other executable recovered every value from the WAL over TLS, made two checkpoints and rolled back sixteen additional inserts. The updated collector reopened between pages, reused the cursor and deleted exactly sixteen orphan files. Both executables verified the original and restored directories with sixteen live files and zero historical files. A separate seed, checkpoint, backup and restore kept all sixteen demo rows. The child processes ran with an empty PATH, shared admission, a 5 ms pacing target, 1 MiB page cache and zero dirty budget.

Run `cargo test --locked --test transactions` for the SQL and pipeline cases. Run `cargo test --locked --lib maintenance::tests` and `cargo test --locked --test reclamation` for admission and cleanup coverage. See the [reproduction commands and results](../benchmarks/fair.md) for embedded, TLS and restart workloads, including the `pipeline_tls` release example.

The [website test](../tests/website.mjs) starts a separate server with its own seed data. It first verifies that the new account cannot read a product. After a table-level read grant, the account can fetch a product but cannot change its name or read customer data. The example returns only the ID and name, handles a missing key, rejects a non-integer ID and receives HTTP 401 after sign-out. This test runs separately from Cargo. See [website setup](operations.md#connecting-a-website).


The Windows [ac0fd68](https://github.com/helmutsreinis/S2G-Service-DB/commit/ac0fd6852c66cbd717cc0f2ceec17ca2b95558c7) compatibility fixture ran in both directions. Each server wrote 100 long mixed labels, checkpointed, built an index and updated a key. The other server used the existing PR02 run without a rebuild and checked that key over TLS. Both checked a restored backup. The earlier executable then verified the new PC04 generation and found the second updated key after online cleanup. The offline checks on both platforms used an empty PATH, shared admission and a 5 ms adaptive target, zero page and dirty budgets and limits of 8 MiB for scratch and 2 MiB for metadata. Both the original and restored directories passed integrity checks on 16 rows.

The two Windows versions also exchanged stores containing sixteen committed external strings of just over 40 KiB each, two checkpoints and sixteen rolled-back files. The consuming server checked two payloads over TLS and reclaimed exactly the sixteen orphans. Both executables then verified all sixteen live values and no remaining historical files. The updated writer reported a single directory barrier for the committed transaction. The updated collector used one directory barrier where the previous collector used two.

One initial Linux UI test failed when the no-UI demo compiled into the same debug target directory during the suite. The server returned a page without the console title. Rerunning the suite separately passed the UI assertion. Run feature combinations sequentially or use a separate `CARGO_TARGET_DIR` per concurrent build. The standalone protocol check uses a copied release server.

Visual review of the 390 px console caught text overlapping inside the navigation buttons. The original smoke check only compared the page width with the viewport. The buttons now wrap across rows, and the browser suite checks the width of every label. After the UI-only adjustments, both platforms rebuilt the embedded assets and repeated all six protocol tests against the updated release server. Chrome repeated the sign-in through sign-out flow at both widths on Windows.

## Reproduce the final suite

Run the release script in the [README](../README.md). To explicitly target the packaged server for the whole suite in Windows Command Prompt run

```bat
call scripts\dev.cmd
set "PULSE_TEST_SERVER=%CD%\target\package\pulsedb.exe"
cargo test --locked --workspace --features ui
set "PULSE_TEST_SERVER="
```

On Linux run

```sh
PULSE_TEST_SERVER="$PWD/target/package/pulsedb" cargo test --locked --workspace --features ui
```

The native protocol test checks that ordinary users and administrators in explicit transactions cannot trigger a checkpoint. It then uses an administrator to publish a checkpoint, writes another row over TLS, terminates the child and verifies the recovered sequence. The scheduled driver checks the full event count and changed keys after each run. Its unit test covers scheduling arithmetic and percentile ranks.

The previous Windows compatibility check paired b289307 with [f768b15](https://github.com/helmutsreinis/S2G-Service-DB/commit/f768b15a02f1a522336ecdab0b00eb947657f35e). Each server created 100 mixed repetitive and varied labels of about 1,800 bytes, checkpointed, built an index and updated a row. The other server reopened that WAL over TLS, reused PR02 without a rebuild and checked the changed label. Both executables verified the restored backup. The new server created another generation and applied cleanup. The previous binary then found the changed key through its index and verified all 100 records. Both platforms also initialized, seeded, checkpointed, backed up, restored and checked 16 records with empty PATH, zero row and cache budgets, 8 MiB temporary space and 2 MiB metadata limits.

An earlier Windows compatibility check paired the first PR02 release with [4a167b4](https://github.com/helmutsreinis/S2G-Service-DB/commit/4a167b40fa7832d7eb6da6efdcaf6ae776071294). Both directions used 100 deterministic varied labels of about 1,800 bytes, a checkpoint, index creation and a later update. The older server rebuilt the PR02 file from the WAL. The current reader reused PR01. Each checked the updated row through the native client. Both verified restored stores and the previous release verified the final PC04 checkpoint without the cache. Child processes had an empty PATH. Separate standalone trials on Windows and Ubuntu set both row and cache budgets to zero, temporary space to 8 MiB and metadata to 2 MiB. Both verified all 16 seed records after checkpoint, backup and restore.

An earlier Windows compatibility check paired the PR01 release with [4595800](https://github.com/helmutsreinis/S2G-Service-DB/commit/45958009536130f9eb3bf82b1486d487b09c8d5a). In each direction the first server committed 100 rows, checkpointed, built an index over 1,800-byte labels and changed a label over TLS. The second server reopened the uncheckpointed index and returned the changed row. The previous binary ignored the additional audit fields. The current reader reported a rebuild on the older WAL. Backup and restore made independent PC04 generations without PR01 files. Both executables verified each restored fixture. The test disabled the row and page budgets and cleared PATH in child processes.

The previous Windows compatibility check read a PC04 store created by f12924c, compacted it to a new directory and verified the compacted fixture with both executables. This checks the 16-row seed. Larger and partially rewritten layouts are covered by engine tests. The separate Windows migration check used 8252df2 to initialize, seed and checkpoint the 16-row fixture. With both page budgets at zero and PATH empty, the new server checked the store, compacted it to PC04 and checked the result. The prior executable rejected that manifest. The test also initialized a fresh store and verified multiple starts, backup and restore. Keep a backup made by the previous executable before upgrading.

The packaged protocol regression verifies both the five-table counts and the recovered keys. Customer 1, address 401, orders 11 and 12, items 101–103 and payments 301–302 are gone. Customer 2, order 13, item 104 and shared product 42 remain. The test reads the base64 attachment via MCP before the delete and checks the full set of deletion events after termination. The retry case forces a 503, terminates the child and verifies the repeated request with the original ID, payload and a valid signature.

Two further recovery tests use six writers issuing 144 distinct mutations and duplicate retries, then check every row and the committed event count after restart. Separate file-damage checks reject a corrupt external value and an invalid checkpoint. These are deliberately scoped tests. Real power loss, actual volume exhaustion, hostile inputs, clean-machine installation and sustained resource limits have not been qualified. See the separate [optional .NET 10 compatibility checks](../benchmarks/dotnet.md) for Windows and Ubuntu NuGet, ADO.NET, EF Core and signed webhook coverage. Docker and Compose were unavailable.

The coordinator tests hold the writer lock and queue jobs deterministically. They cover same-group duplicate receipts, uniqueness conflicts, splitting a group at a byte boundary, and withholding a dependent rejection if the sync outcome is unknown. The storage tests inject a partial final frame, simulate a sync failure, interrupt after successful synchronization, and interrupt either side of manifest publication. Fault injection is compiled only for unit tests. The sync simulation skips the flush after writing a complete frame. It cannot predict which bytes would survive a real device failure.

## Quotas and online checkpoint cleanup

The [storage tests](../tests/storage_limits.rs) verify that denied writes leave sequence, rows and events unchanged, private builds share one quota, rollback releases files and a tighter restart budget preserves an existing PR02 cache. They also exercise corruption recovery, an old reader across rotations, read-only and agent restrictions, a damaged retained manifest, WAL and segment, and two passes over 68 checkpoints. The protocol case checks both quota errors and a denied cleanup request through TLS.

The [reclamation suite](../tests/reclamation.rs) holds an old reader before the first checkpoint, shares one blob between rows, rolls back private writes, verifies both retained WALs and checks independent backups. It tests limits on the number of files per pass, cursors, invalid options, damage and repeated shared parent references. A 40 KiB metadata limit permits reopening and rotating a 1,536-row Unicode index whose complete high keys alone exceed that budget. Lookup results agree across a page rewrite and reopen.

The [directory synchronization experiments](../benchmarks/flow.md) exercise a larger directory with writer activity and compare pacing under overload. Fault injection stops an explicit transaction, an autocommit and a full group before WAL append. Another test terminates a child just after directory synchronization and confirms that reopening finds no new rows. Four unreferenced files can then be removed. A transaction that reuses a digest after capture protects just that file. A journal that wraps during verification blocks further deletion. The scheduler test checks the allowance after an oversleep using a synthetic elapsed time.

The [incremental cleanup workload](../benchmarks/delta.md) checks that the active WAL can grow across multiple batches without losing older references. The tests interrupt an active prefix by changing its contents before a later append. A separate commit between capture and verification leaves the next page responsible for the new frame. A tiny budget forces full frame checking. Variable page sizes, reversed cursors and a 65-marker backlog exercise directory fallbacks. The scheduler tests use synthetic pressure to check bounded backoff and recovery without timing assertions.

The earlier continuation tests preserve IDs in a shared parent and a prior root. They cover WAL additions between batches, restart, rotation, summary exhaustion and altered files. The suffix test compares shared Unicode boundaries with full keys, including duplicates, exact serialization and release of the metadata budget. Admission tests check invalid files, a waiting checkpoint alongside a foreground commit and an abrupt subprocess exit while holding the permit. A native protocol client confirms the retryable error for both checkpoint and cleanup when another process holds the lock. See the [five-trial comparisons](../benchmarks/refs.md).

One deterministic race commits a new row using the exact hash selected for deletion between verification and unlink. Cleanup must defer. A separate child process exits after one of two eligible blobs is gone. The next open checks all six events and three pending deliveries, finishes collection, verifies the live blob and checks pending work on another restart. [The measurements](../benchmarks/sweep.md) report both elapsed cleanup time and scheduled latency.

A fault test commits another write and injects an error after retirement markers are published. Reopening must preserve the write, finish cleanup and report zero bytes on the next pass. The [online cleanup experiment](../benchmarks/limits.md) verifies a current reader and an old reader during reclamation, file length changes, quota peaks and restart integrity.

## Indexed reads and builds

The [access tests](../tests/index_access.rs) check a covering composite index with aliases, aggregation, additional predicates, embedded zeros, Unicode keys, old snapshots and row-fetch fallback. The cache pressure test shows that recent index pages survive a burst of row reads and become eligible for eviction once idle. The join test uses more than one million potential pairs with fan-out, nulls and unmatched left rows. It covers both operand orders and a large externalized string.

A separate test builds and rolls back an index on 900 existing rows, commits the definition, mutates records and reopens without another scratch write. It verifies an older reader can retain its temporary files across checkpoint publication. After that reader closes, temporary index bytes fall to zero.

[Recovery tests](../tests/run_recovery.rs) check absent, truncated and same-length corrupt files, trailer corruption, read-only fallback, successful reuse, rollback, dropped sessions, conflicting transactions and a process exit with both committed and uncommitted runs. Another transaction modifies rows before and after creating two indexes across a checkpoint at the same sequence. It verifies each membership count after replay.

The checkpoint fault test publishes a later index in the continuation WAL, then injects a failure after syncing a third index. Reopening must reuse the second and rebuild the third. Sort tests damage an intermediate file, trim reverse-ordered pages during a validated scan, and make a third caller wait for a cleared batch. The [constrained Linux trial](../benchmarks/runs.md) checks 270,336 rows and the eight-session trial verifies private lookup and rollback under contention.

## Checkpoint regression coverage

- The PC01 and PC02 fixtures exercise old inline rows, retention settings, zero-budget spill, WAL continuation and migration to PC04. A PC03 fixture includes a nonempty inline index and verifies its on-disk replacement. The frame test compares fixed little-endian bytes and rejects invalid UTF-8, future versions, bounds and ordering. The corrupt-page test loads a page, modifies the file, checks that integrity inspection detects the damage and verifies that eviction, a new point read and a reopen cannot hide it.
- [Incremental tests](../tests/incremental.rs) run equality queries over multiple pages, merge index updates and deletions, check snapshot isolation, carry direct references to multiple files and consolidate at depth seven. Removing or damaging a required parent prevents restart. A backup still opens independently. A warmed index page is damaged to verify that integrity scans bypass cached data. A truncated source blocks checkpoint publication. Seed `0x4104` checks 576 mixed writes against an ordered reference map through four restarts. Lookup values include prefixes, Unicode and an embedded zero.
- [History tests](../tests/history.rs) cover opt-in policy validation, permissions, pruning, receipt expiration, live approvals, pinned readers, pending deliveries, backup and replay. A unit test checks terminal delivery byte and count limits after restart. A separate TLS test exercises retries before and after the receipt leaves the window.
- A deterministic checkpoint test creates a new index and table during the copy, updates an existing unique index in both copy phases and checks the result live and after recovery.
- The continuation test forces more than 128 KiB of writes after the snapshot, then a late commit after the first continuation sync. It covers the initial log and a later generation. The Windows regression case requires using the locked log handle without disturbing its append position.
- A simulated disk-full failure writes half of a continuation chunk, returns a storage error and verifies that the partial generation is discarded. The original log still accepts writes. The subprocess test exits without cleanup immediately before or after changing the manifest. Recovery checks the number of published generations, restores the outbox, retries a receipt and writes another row before reopening again.
- The embedded tests hold a reader across a status update, a checkpoint and a backup with a 100 KiB payload. They verify automatic release on rollback and session drop. Four writers retry 128 inserts during checkpoint attempts. Another test checks a 16 MiB transaction overflow, and seed `0x5EED1248` exercises 128 inserts, updates, deletes and rollbacks against a reference map with four restarts.

Run the focused checks from the workspace root.

```sh
cargo test --locked --lib engine::faults
cargo test --locked --test checkpoints
cargo test --locked --test pages --test incremental --test history --test index_access
cargo test --locked --test run_recovery --test storage_limits --test reclamation
cargo test --locked --lib blob
cargo test --locked --lib shared_suffix_search
cargo test --locked --lib maintenance
cargo test --locked --lib commit_between_capture
cargo test --locked --lib writer_journal_wrap
cargo test --locked --lib mixed_cleanup
cargo test --locked --lib index_build
cargo test --locked --lib checkpoint_retires
cargo test --locked --lib storage::checkpoint
cargo test --locked --no-default-features --lib subprocess_manifest_switch
```

See the [index and retention experiments](../benchmarks/indexes.md), [paging and address-space experiment](../benchmarks/paging.md), [checkpoint and memory results](../benchmarks/checkpoints.md), [write experiments](../benchmarks/writes.md) and [original workload notes](../benchmarks/README.md) for reproduction commands and caveats.

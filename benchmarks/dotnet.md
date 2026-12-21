# .NET 10 client compatibility and latency

Windows, .NET SDK 11.0.101 compiling for net10.0, runtime 10.0.16, local Rust release server at 764a961. The harness resolves PulseDB.Data 0.1.0-preview.1 and its transitive PulseDB.Client dependency from a local NuGet feed. It uses no external database. See the [build and test commands](../drivers/dotnet/README.md).

Three independent harness launches created fresh stores and verified every timed reply. Each row uses one warmed loopback TLS session, 30 warm-up calls and 500 sequential calls. Times are microseconds per request including client decoding and result checks. Each cell gives p50 / p95. Connection setup and authentication are excluded.

| Operation | Run 1 | Run 2 | Run 3 |
| --- | ---: | ---: | ---: |
| Typed primary key read | 242.4 / 311.6 | 182.3 / 248.7 | 230.7 / 298.7 |
| Parameterized SQL | 217.6 / 298.2 | 189.8 / 261.5 | 223.8 / 304.3 |
| Prepared SQL | 202.8 / 274.3 | 185.5 / 249.3 | 213.6 / 289.8 |
| Prepared ADO.NET reader | 221.0 / 313.7 | 210.9 / 287.5 | 223.2 / 320.7 |

The two SQL cases project price only. The typed read and ADO.NET reader fetch a wider row. These are warm single-row measurements. They do not measure throughput under contention or represent a remote deployment.

## Compatibility checks

- The typed harness covers exact decimal patches, preservation of other fields, delete preview, restricted identities, transaction cleanup, bulk receipt replay, 64-bit IDs, multi-page results, early stream exit, statement cache eviction and rejection of an untrusted pin.
- A separate local TLS peer fragments headers and bodies, sends oversized, mismatched and truncated responses, drops a COMMIT reply and exercises in-flight cancellation. Uncertain outcomes must close the lease and report UNKNOWN.
- ADO.NET exercises provider factory registration, redaction after login, sync and async readers, input parameters, prepared commands, DataTable.Load, null values, scalar and affected-row results, commit and rollback.
- The Rust dispatcher delivers a real signed insert to the ASP.NET Core example. Additional checks cover tampering, malformed signatures, timestamps outside the window, rotation, duplicate retries after reopening the inbox, conflicting bodies and eight concurrent retries.
- The separate Rust protocol, streams, transactions and webhooks integration suites passed 28 tests. Run `cargo test --locked --features ui --test protocol --test streams --test transactions --test webhooks` after preparing UI assets.

## EF Core 10 and Linux portability

Each column is one fresh run against a native local Rust release server. Windows used SDK 11.0.101 targeting net10.0. Ubuntu 24.04 x64 under WSL used SDK 10.0.405 and a Linux server built from 67b07e5. Both used runtime 10.0.16 and EF Core Relational 10.0.15. The last column reused the three Windows-built nupkg files on Linux. All package consumers restored into fresh caches with Microsoft dependencies available offline.

| Microseconds p50 / p95 | Windows | Ubuntu, Linux packages | Ubuntu, Windows packages |
| --- | ---: | ---: | ---: |
| Typed primary key read | 170.5 / 296.9 | 458.2 / 627.2 | 430.5 / 565.2 |
| Parameterized SQL | 183.0 / 307.4 | 486.3 / 668.4 | 435.3 / 591.1 |
| Prepared SQL | 195.0 / 299.2 | 465.9 / 643.7 | 416.8 / 556.5 |
| Prepared ADO.NET reader | 267.1 / 365.3 | 482.2 / 672.1 | 426.7 / 551.8 |
| EF Core SingleAsync | 324.0 / 411.9 | 676.7 / 917.8 | 558.9 / 865.3 |

The first four rows use the methodology above. EF runs a different workload in a separate store. It reads one four-column entity by parameterized primary key with AsNoTracking, reuses a context and borrows a pooled connection per query. It warms up 20 times and measures 200 sequential queries through materialization, validating each label after timing. These measurements include host and virtualization effects. They cannot isolate provider overhead or predict performance on a dedicated Linux host.

Both suites passed on all three runs. EF checks include tracked inserts, updates and deletes, identity resolution, ordered projections, nulls, decimals, quoted strings, Count, explicit rollback, duplicate-key atomicity, read-only authorization, cancellation and rejection of unbounded reads, excessive Take, Skip and set deletion. Run `bash test-linux.sh ../../target/release/pulsedb` in `drivers/dotnet` after building the release server.

Other Linux distributions, ARM, arbitrary decimal precision, production key management and filesystem power-loss behavior of the sample inbox remain unqualified.

## Schema and relationship preview

Both package suites passed on Windows and Ubuntu 24.04 x64 under WSL using 0.1.0-preview.2, the same SDK/runtime setup as above and disposable local Rust stores. The suites ran during overlapping build and test windows. Each cell reports microseconds p50 / p95 for one run.

| Operation | Windows | Ubuntu |
| --- | ---: | ---: |
| EF SingleAsync | 417.0 / 809.4 | 541.9 / 816.4 |
| EF collection Include | 398.3 / 634.9 | 616.9 / 986.5 |

The no-tracking Include reads two ordered parents with two and zero children respectively through a limited key subquery and a left join. Both EF cases use 20 warmups and 200 measured calls. Tests also cover schema replay, DDL generation, migration targeting and drift rejection, graph insert and delete order, missing parents, joins, reference loading, a one-parent limit preserving both children and rejection of a 10,000-child graph before tracking. These timings use tiny warm datasets. The overflow case is a correctness check.

## Ordered OFFSET and Any

Windows and Ubuntu under WSL passed the two .NET package suites and 26 Rust tests per platform across join planning, ingest, migrations, streams and transactions. The Windows rerun after merge 7600299 used the same engine and driver sources as Linux. Each cell reports milliseconds p50 / p95.

| Operation | Windows rerun | Ubuntu |
| --- | ---: | ---: |
| AnyAsync, nonempty | 0.62 / 1.02 | 0.75 / 0.95 |
| Skip 9,000 and take 20 | 33.04 / 50.34 | 19.09 / 24.94 |
| Collection Include | 0.39 / 0.65 | 0.56 / 0.86 |
| SingleAsync | 0.31 / 0.71 | 0.47 / 0.75 |

The first two cases alternate 10 warmups and 50 measured calls each over 10,000 rows. The no-tracking page orders by ascending numeric ID and verifies its size and first key. Any stops at the first qualifying row. The last two cases follow the previous methodology. Run-to-run variance was substantial. Two earlier Windows deep-page medians were 47.11 ms during compilation and 103.00 ms in a separate full run (p95 80.06 and 202.80 ms). The difference remains unexplained. OFFSET avoids transferring skipped rows, but ordered execution can still scan and sort the candidate set. For long sequential reads prefer snapshot streaming.

## Integer page selection and EF Core preview.3

The EF harness runs on disposable native release servers, using .NET runtime 10.0.16 on Windows x64 and Ubuntu 24.04 x64 under WSL. The following runs were sequential after Rust compilation finished. Cells are milliseconds p50 / p95.

| Operation | Windows | Ubuntu |
| --- | ---: | ---: |
| Skip 9,000 and take 20 | 1.31 / 1.86 | 1.22 / 1.99 |
| ExecuteUpdate, 100 rows | 2.08 / 2.78 | 3.31 / 3.99 |
| AnyAsync, nonempty | 0.23 / 0.36 | 0.40 / 0.58 |
| Collection Include | 0.44 / 0.60 | 0.54 / 0.75 |
| SingleAsync | 0.29 / 0.39 | 0.48 / 0.61 |

The deep page and other reads follow the workloads above. The previous recorded deep-page medians were 33.04 ms on Windows and 19.09 ms on Ubuntu. An earlier preview.3 run during build activity measured 2.51 / 3.57 ms on Windows and 2.02 / 3.26 ms on Ubuntu. These are separate runs with variable host load. The new path partitions signed integer primary keys and fetches only the requested window. It still scans keys and applies only to eligible unfiltered queries on up to 65,536 rows. Larger or filtered workloads need separate measurements.

The update benchmark uses one autocommitted statement per call, increments 100 rows by foreign key and checks each affected count and the final total. It uses five warmups and 30 measured calls. Earlier runs during build activity measured 3.17 / 4.30 ms on Windows and 4.73 / 6.18 ms on Ubuntu.

Both platforms passed the .NET package suites and 43 Rust release tests across atomic, rules, join_planning, transactions, planner, migrations, ingest, streams and index_access. The tests cover identity propagation and rollback, stale updates and deletes from separate contexts, grouped and empty aggregates, checked integer arithmetic, scope and column restrictions, overlapping transactions, operation replay and rejection of oversized sets. Run the [driver harness](../drivers/dotnet/README.md) with a matching Rust binary.

## Preview 4 • large integer pages and generated versions

Release builds of the .NET 10 packages and native Rust server, local disposable stores, runtime 10.0.16. Timings are end-to-end milliseconds per call after native compilation finished. Ubuntu 24.04 ran under WSL on the same host. Each row uses five warmups and 30 measured calls.

| EF operation | Windows p50 | Windows p95 | Ubuntu p50 | Ubuntu p95 |
|---|---:|---:|---:|---:|
| Skip 90,000 and take 20 of 100,000 | 27.99 | 28.92 | 32.01 | 33.88 |
| Save one composite-key row with two concurrency tokens | 1.50 | 2.13 | 3.65 | 4.43 |
| Update 100 rows in one statement | 2.19 | 2.54 | 3.76 | 4.64 |

The page test projects two integer columns with no tracking and checks all returned keys. The large-table plan scans the key directory up to twice and retains 38 counters plus the requested key window. Latency still scales with key count. The guarded save increments a tracked quantity and checks the returned version after each commit. It uses two key fields, a nullable application token and a database-generated long. Conflict cases run outside the timed section. During the Windows build the Ubuntu page and save medians were 31.47 and 4.57 ms respectively.

Both platforms passed the client, ADO.NET, webhook and EF integration checks plus 45 Rust tests across the same nine suites as preview 3. The Rust page regression uses 70,002 signed keys with a checkpoint and subsequent changes. Recovery tests cover rollback, WAL replay and delete followed by reinsertion. See the [EF harness](../drivers/dotnet/EfTests/Program.cs) and [engine tests](../tests/atomic.rs).

## Preview 5 • persistent ranks, version backfill and overlapping commits

The [EF harness](../drivers/dotnet/EfTests/Program.cs) ran against native release servers on Windows and Ubuntu 24.04 under WSL on one host. Both used .NET 10.0.16 and disposable stores. The table shows end-to-end milliseconds per operation with five warmups and 30 measured calls, after compilation finished.

| EF operation | Windows p50 | Windows p95 | Ubuntu p50 | Ubuntu p95 |
|---|---:|---:|---:|---:|
| Skip 90,000 and take 20 of 100,000 before checkpoint | 0.465 | 0.752 | 0.655 | 1.092 |
| Same page after checkpoint | 0.493 | 0.749 | 0.697 | 0.909 |
| Guarded composite save | 1.536 | 2.190 | 3.608 | 4.284 |
| Update 100 rows | 2.147 | 2.875 | 3.587 | 4.160 |

Compared with the preview 4 measurements above, median latency for the same pre-checkpoint page fell from 27.99 to 0.465 ms on Windows and from 32.01 to 0.655 ms on Ubuntu. These are separate runs. Each request verifies every returned key. The post-checkpoint test uses warm reads. An earlier Ubuntu run during compilation measured 0.811 and 0.769 ms for those two pages. The [rank directory](../src/rank.rs) scans counts per range and reads keys in matching ranges. Maintaining it adds metadata and work on inserts and deletes. Filtered queries and other orderings can use different plans.

One forward EF migration per platform added a generated version to 10,000 existing rows in 18.6 ms on Windows and 16.1 ms on Ubuntu. The test checks existing data, migration replay and version 10,001 on the next insert. A separate test held each of 20 guarded transactions open across an independent commit on another table. All 20 completed on both platforms in 122.7 ms total on Windows and 219.5 ms on Ubuntu. The test controls the interleaving and measures elapsed time for both commits in each pair.

The client, ADO.NET, webhook and EF checks passed on both platforms. All 63 selected Rust release tests passed per platform across the previous nine suites plus checkpoints, online, pages and storage_limits. Coverage includes reopen with signed keys and WAL changes, rollback and replay of the backfill, and rejection of competing clock advances and new foreign-key dependencies.

## Preview 6 • filtered secondary ranks, disjoint updates and online backfill

The [EF harness](../drivers/dotnet/EfTests/Program.cs) ran against local release servers on Windows and Ubuntu 24.04 under WSL on one host. Both used .NET 10.0.16. Timings are end-to-end milliseconds per operation with five warmups and 30 measured calls after native compilation finished.

| EF operation | Windows p50 | Windows p95 | Ubuntu p50 | Ubuntu p95 |
|---|---:|---:|---:|---:|
| Filtered secondary order, skip 70,000 and take 20 | 0.579 | 0.790 | 0.635 | 0.866 |
| Primary key, skip 90,000 and take 20 | 0.571 | 0.768 | 0.638 | 0.972 |
| Same primary page after checkpoint | 0.593 | 0.765 | 0.615 | 0.891 |
| Guarded composite save | 2.103 | 2.517 | 3.652 | 4.323 |
| Update 100 rows | 2.582 | 3.203 | 4.198 | 4.645 |

The secondary test loads 100,000 distinct integer scores in reverse primary-key order. The range includes 80,000 scores from −40,000 inclusive to 40,000 exclusive. The harness asserts the ranked plan and verifies every returned score and ID. During Windows compilation the Ubuntu median for this page was 0.988 ms. Windows primary pagination and guarded saves were slower in this sample than in preview 5. The runs do not isolate the cause. Maintaining extra directories costs metadata and write work on indexed changes.

In 20 controlled pairs, each transaction held an uncommitted guarded update while another session updated a different row in the same versioned table. All pairs committed on both platforms. Total elapsed time was 72.4 ms on Windows and 134.4 ms on Ubuntu. The same-row conflict and foreign-key tests still rejected stale writes.

One online migration per platform processed 100,000 rows in 196 batches of up to 512 keys. Elapsed time including a deliberate pause, a foreground update, resume and polling was 681.5 ms on Windows and 844.7 ms on Ubuntu. The worker preserved the foreground token. The atomic 10,000-row migration took 28.7 and 17.4 ms respectively. The workloads and durability boundaries differ.

Both platforms passed the .NET package suites and 66 selected Rust tests across the same 13 suites as preview 5. [Recovery and permission tests](../tests/atomic.rs) exercise cursor persistence across checkpoints, replay, cancellation and readmission, signed bounds, repeated secondary values and index maintenance.

## Preview 7 • composite ordering, unique updates and restart recovery

Windows and Ubuntu 24.04 under WSL on the same host used native release servers and .NET 10.0.16 with locally packed NuGet packages. These are sequential loopback runs after compilation. The table gives milliseconds per operation.

| EF operation | Windows p50 | Windows p95 | Ubuntu p50 | Ubuntu p95 |
|---|---:|---:|---:|---:|
| Filtered composite order, skip 18,000 and take 20 | 0.661 | 0.966 | 0.768 | 1.533 |
| Filtered secondary order, skip 70,000 and take 20 | 0.597 | 0.909 | 0.669 | 1.184 |
| Primary page after checkpoint, skip 90,000 | 0.520 | 0.801 | 0.594 | 0.738 |
| Guarded composite save | 1.609 | 2.149 | 3.346 | 4.237 |
| Update 100 rows | 1.873 | 2.813 | 4.518 | 6.091 |

[EfTests](../drivers/dotnet/EfTests/Program.cs) loads 100,000 rows, partitions scores into four segments by ID and verifies the plan and returned IDs. The composite query fixes one segment, bounds the score to [−40,000, 40,000) and orders by score and ID. Both filtered queries use five warmups and 30 timed reads. They have different selectivity and offsets. These samples do not measure a speedup over general sorting. During Windows compilation the Ubuntu composite page median was 0.978 ms. Ubuntu set-update p95 was higher than in preview 6. Repeat on dedicated hardware before sizing a deployment.

All 20 overlapping transaction pairs changing separate unique tuples committed in 81.7 ms on Windows and 166.5 ms on Ubuntu in total. The harness stages one update, commits the other session and then commits the first. A separate same-tuple race rejected the late commit on both systems. The 100,000-row online backfill with a deliberate pause and resume took 606.8 ms and 853.2 ms respectively. Another test killed the disposable server during a continuous backfill. After restart the job finished in 391 total batches with no unstamped rows.

Each platform passed 84 Rust unit tests, 68 integration tests in 13 selected suites and the client, ADO.NET and EF package suites. The separately invoked durable log smoke benchmark passed on each platform. For 200 small commits and 200 commits with 100 KiB bodies, respectively, Windows measured 1,227 and 978 commits/s and Ubuntu measured 431 and 365 commits/s. The Ubuntu log test overlapped Windows compilation.

## Preview 8 • mixed ordering, compact ranks and unique migrations

These loopback measurements use release servers on Windows and Ubuntu 24.04 under WSL on one host. Both use the same locally packed preview 8 .NET 10 driver and synthetic stores. Timings include client and protocol work.

### Indexed writes and storage

Run `dotnet EfTests/bin/Release/net10.0/EfTests.dll <server> --rank-bench` from the driver directory after building EfTests. Each run precomputes 100 batches of 1,000 rows, inserts them into an empty table with one (segment, score) index, checkpoints, then upserts the last 20,000 rows with changed scores. The measured insert and update times exclude checkpointing. Segment bytes include all table data, equality postings, ranks and metadata. They exclude WAL and temporary files.

The baseline server is b54138c. Each platform ran baseline, current, current, baseline, baseline, current. The table shows median elapsed milliseconds across three runs per binary.

| Platform | Workload | Baseline ms | Preview 8 ms | Time saved |
|---|---|---:|---:|---:|
| Windows | Insert 100k | 1393.0 | 1329.3 | 4.6% |
| Windows | Change 20k scores | 521.6 | 471.8 | 9.5% |
| Ubuntu | Insert 100k | 1602.0 | 1512.6 | 5.6% |
| Ubuntu | Change 20k scores | 411.6 | 394.4 | 4.2% |

Total checkpoint segment size fell from 22,306,605 to 18,418,236 bytes on both platforms, a 17.4% reduction for this dataset. New ranks use variable-width integer keys. The regular equality index remains. Existing directories retain the previous representation until rebuilt.

Ubuntu preview 8 update times were 390.3, 394.4 and 930.8 ms. The last trial was an unexplained spike that made the arithmetic mean slower than the baseline (399.1, 411.6 and 413.9 ms). These short runs establish the size change more reliably than the timing change.

### EF queries and schema changes

Each page query reads 20 rows from 100,000 after five warmups. The table reports 30 timed samples per query in milliseconds. The mixed query filters segment and score, orders by segment ascending, score descending and ID ascending, and skips 42,000 matches. The test compares IDs against an independent in-memory ordering. The equality-prefix query skips 18,000 matches. The different query shapes do not provide a direct speedup comparison.

| Query | Windows p50 | Windows p95 | Ubuntu p50 | Ubuntu p95 |
|---|---:|---:|---:|---:|
| Mixed directions | 0.795 | 1.322 | 1.008 | 1.673 |
| Equality prefix and score range | 0.623 | 1.033 | 0.794 | 1.093 |

The migration adds a two-column unique index and a single-column unique constraint to 10,000 rows. The harness first checks rollback on duplicate data and repairs one row. The subsequent successful migration took 26.9 ms on Windows and 20.1 ms on Ubuntu, including ledger replay. Unique validation is synchronous.

Both platforms passed 84 library tests, 103 tests across 19 selected Rust integration suites, the separately invoked durable log benchmark and the client, ADO.NET and EF Core suites. To test upgrades, append the new executable path after `--rank-bench` when running the previous server. The harness opens the older checkpoint with the new binary, replays the indexed updates, writes a new score and checks mixed ordering.

## Preview 9 • rank conversion and unique constraint jobs

Release builds ran sequentially over loopback on Windows and Ubuntu 24.04 under WSL on one host. The EF harness used .NET 10.0.16 and local preview 9 NuGet packages. These are elapsed milliseconds for individual operations. They include requests and job polling. Repeat on deployment hardware before using them to plan maintenance.

| Workload | Windows ms | Ubuntu ms |
|---|---:|---:|
| Checkpoint converting one legacy composite rank | 144.9 | 156.4 |
| Checkpoint with an already compact rank | 123.6 | 100.4 |
| Validate an existing composite index, 100k rows | 35.4 | 29.1 |
| Install a new unique index, 100k rows and 20 foreground updates | 235.9 | 197.8 |
| Forward migration removing three unique constraints | 3.7 | 5.3 |

### Checkpoint workload

Run `dotnet EfTests/bin/Release/net10.0/EfTests.dll <previous-server> --rank-bench <new-server>` from the built driver directory. The old server at b54138c loads 100,000 rows, checkpoints and changes 20,000 scores. The new server replays the WAL, updates one more score and checkpoints. The test checks the conversion counter and mixed-order page before and after another restart. For the control, use the new server for both paths.

The converting checkpoint wrote 2,710,632 index bytes and the compact control wrote 1,134,815. These figures count newly written index pages across the store. A converting checkpoint rewrites the full legacy directory once. The control can reuse clean pages. Old files remain until readers and recovery retention permit reclamation.

### Constraint workload

The [EF harness](../drivers/dotnet/EfTests/Program.cs) checks a composite index without enforcing it, introduces a duplicate, confirms the failed installation, repairs the row and starts a fresh installation with reversed columns to require a new index. A second connection issues 20 updates before polling for completion. The install timing includes those writes and the final poll. It does not measure individual write latency. The removal timing includes migration history replay and removes a unique index, a named UNIQUE and an inline UNIQUE. Subsequent duplicate inserts and index inspection verify removal.

Each platform passed 86 Rust library tests, 104 tests across 19 selected Rust integration suites, the separate durable log smoke benchmark and the .NET client, ADO.NET and EF Core suites. The Rust tests include deterministic writes on both sides of a checkpoint cut, duplicate detection during publication, foreign-key dependencies and backing-index ownership.

## Constraint removal and validation during writes

Preview 10 ran against native release servers on Windows and Ubuntu 24.04 under WSL, sequentially on one host with .NET 10.0.16. Timings are single loopback observations in milliseconds, including migration history replay or job polling where applicable.

| Operation | Windows | Ubuntu |
|---|---:|---:|
| Migration dropping one named foreign key and one CHECK | 4.2 | 8.2 |
| Validate existing composite index, 100k rows | 33.4 | 27.5 |
| Build unique index, 100k rows and 20 sequential updates | 201.1 | 208.8 |
| Build unique index, 100k rows and four concurrent writers | 241.4 | 225.8 |

The [EF harness](../drivers/dotnet/EfTests/Program.cs) limits change retention to 64 events. Each writer sends eight 256-row upserts to its own range, revisiting 1,024 distinct rows across four sessions. All 8,192 updates had completed by the first poll reporting success on each platform. Neither run needed a foreground conflict retry. The harness verifies a final score per writer, rejection of a duplicate involving an updated key and enforcement of a subsequent online CHECK. Polling cannot establish the exact overlap with the scan. These short bursts do not establish sustained throughput or a speedup over preview 9.

Both platforms passed 87 Rust library tests and 105 tests in 19 selected integration suites, plus the separate durable log smoke benchmark and the .NET client, ADO.NET, webhook and EF Core suites. The deterministic Rust test interleaves 17,000 distinct writes between validation and publication, including an invalid row outside the retained suffix. Another test checks that a changed disk root and expired history together still force a conflict.

## Online foreign key validation under sustained writes

The [preview 11 EF harness](../drivers/dotnet/EfTests/Program.cs) ran sequentially against local release servers on Windows and Ubuntu 24.04 under WSL with .NET 10.0.16. Each store has 1,000 parents, 100,000 children and a 64-event retention limit. Four clients repeatedly upsert batches of 64 rows for 20 seconds. One changes parent payloads and three change child references. The first ten seconds use separate row ranges. During the second ten seconds each child batch also writes the same contested row.

| One run per platform | Windows | Ubuntu |
|---|---:|---:|
| Snapshot validation during writes | 206.3 ms | 181.6 ms |
| Online installation including child index | 237.2 ms | 220.1 ms |
| Parent / child updates during installation window | 3,328 / 9,984 | 1,664 / 4,992 |
| Additional reconciliation passes | 4 | 4 |
| Total parent / child updates | 225,728 / 677,120 | 143,168 / 429,568 |
| Batch latency p50 / p95 / p99 | 5.41 / 8.64 / 10.78 ms | 8.45 / 12.56 / 14.34 ms |
| Separate ranges, rows / p99 | 473,216 / 11.14 ms | 294,208 / 14.34 ms |
| Shared child row, rows / p99 | 429,632 / 10.36 ms | 278,528 / 14.48 ms |
| Foreground CONFLICT retries | 0 | 0 |

Counts include repeated updates. Job timings include submission and polling. The installation window ends at observed completion. Both phases include all four clients, and only the first includes schema work. The harness verifies a failed install with an orphan, final values for each writer and enforcement before and after restart. Separate Rust tests interleave parent deletion, replacement and composite key changes with child moves. These results cover a small active set on one host.

An earlier Windows attempt returned CONFLICT after 565.9 ms when the event suffix expired repeatedly. The engine now preflights a bounded snapshot comparison after four retries. A separate Windows removal migration took 89.6 ms in the recorded run, an unexplained spike compared with preview 10.

Both platforms passed 88 library tests, 106 tests in 19 selected Rust integration suites, the durable log smoke benchmark and all three .NET package suites. One Ubuntu checkpoint interruption test reported a locked directory during the initial parallel run. The complete serial run and three subsequent parallel library runs passed. The cause remains unconfirmed.

## Preview 12 lock investigation, migration replay and 60-second load

Windows and Ubuntu 24.04 under WSL used native release servers on the same host. Both passed 89 Rust library tests, 106 tests in 19 selected integration suites, the separate durable log smoke benchmark and the .NET 10.0.16 package suites.

### Linux reopen

Running the release library test binary with default parallelism 20 times per revision produced five directory lock failures at 4e03831 (four checkpoint interruption cases and one mixed group case) and zero with explicit Linux unlock. A duplicate descriptor can keep the open file description locked after the store closes its own handle. This can happen during concurrent process creation. The regression test holds a duplicate past teardown with and without a WAL switch and checks exclusion while the real owner is alive. The precise descriptor lifetime during the original failure was not traced.

### Windows migration latency

Run `dotnet EfTests/bin/Release/net10.0/EfTests.dll <server> --migration-bench` for the focused probe. Use a server with direct WAL counters. Each series excludes five warmups and measures 100 samples. Replay calls MigrateAsync against nine applied steps. The separate native probe adds a foreign key and CHECK to a one-row child table before timing removal of both in one ledger commit. The harness checks the direct commit count and samples append and sync counters outside the timed interval.

In the first Windows pair, using the same updated server and disposable stores, preview 11 took 2.290 ms median and 3.137 ms p95 to replay nine migrations. Preview 12 measured 0.422 ms and 0.592 ms respectively. The provider verifies exact ledger matches locally after one history read. Changed definitions still reach native validation and the integration test checks MIGRATION_MISMATCH. The one-off EF removal in that pair took 3.9 and 1.9 ms respectively.

The earlier 89.6 ms removal did not recur in the observed timings. In a repeat a 12.765 ms native removal spent 0.015 ms in WAL append and 0.860 ms in sync, with no client generation-zero collection recorded. The rest includes scheduling, transport and engine work outside these counters. The cause of the earlier spike remains unknown.

### Full suite observations

| Measurement | Windows | Ubuntu |
|---|---:|---:|
| Nine-step replay p50 / p95, ms | 0.412 / 0.579 | 0.777 / 1.167 |
| Native removal p50 / p95 / p99, ms | 1.123 / 1.475 / 1.593 | 3.554 / 4.332 / 4.954 |
| Slowest native removal / its sync, ms | 10.770 / 0.930 | 5.380 / 2.794 |
| Online FK validation / installation, ms | 216.9 / 234.8 | 188.5 / 227.2 |
| Parent / child updates in 60.01 s | 649,536 / 1,948,096 | 376,960 / 1,130,944 |
| Separate ranges / shared-row phase updates | 1,346,880 / 1,250,752 | 781,184 / 726,720 |
| Batch p50 / p95 / p99, ms | 5.88 / 7.62 / 8.78 | 10.00 / 13.41 / 15.11 |
| Foreground conflict retries | 0 | 0 |

The [harness](../drivers/dotnet/EfTests/Program.cs) keeps the preview 11 four-client workload and 64-row batches. Each phase now lasts 30 seconds. It checks orphan rejection during the shared-row phase, after writers finish and after restart. Counts include repeated updates to a small working set. These are single runs and do not establish production tail latency.

## Preview 13 request timing and sustained writes

### Windows latency investigation

Run `dotnet EfTests/bin/Release/net10.0/EfTests.dll <server> --migration-bench` against the updated server. The harness excludes five warmups, measures 100 history replays and times 500 native ledger commits that each drop a foreign key and CHECK. It reports the three slowest removals. Each sample checks that exactly one direct WAL commit occurred. See [client and server timing boundaries](../drivers/dotnet/README.md#measuring-native-commands).

In four fresh Windows runs (2,000 measured drops), run p99 ranged from 1.589 to 1.714 ms. One exceeded 10 ms. Of its 11.319 ms, 9.736 ms elapsed after receipt of the body, including JSON parsing and completion of the driver call. The server ran for 1.116 ms, including 0.889 ms in WAL sync. There was no recorded generation-zero collection during that request. A separate 6.749 ms sample spent 5.468 ms in client preparation and coincided with a collection.

For comparison, four more runs with `DOTNET_TieredCompilation=0` only in the probe process had p99 between 1.512 and 1.906 ms. The longest took 9.692 ms, including 9.315 ms in sync. These measurements show different sources of delay. They do not establish that tiering caused any spike or explain the historical 89.6 ms observation. The runtime defaults and durable sync policy remain unchanged.

### Reproducing the load test

The full [EF harness](../drivers/dotnet/EfTests/Program.cs) defaulted to 120 seconds in preview.13. Set `PULSE_EF_LOAD_SECONDS` to an integer from 15 through 1800 to vary the duration. Pass `--load-bench` after the server path for an isolated load run without the other integration tests. One client updates parents and three update child references in 64-row batches. For the second half all child writers compete for one common row per batch. Only the full suite checks restart recovery. A grouped frame can contain many rows. Preparation includes application and events, so the component times overlap.

### Ubuntu server comparison

Using the same preview 13 client and fresh isolated stores on Ubuntu 24.04 under WSL, the previous server at 1a06c44 and the new server ran in A, B, B, A order. Each run targeted 45 seconds. Both versions use the same WAL sync policy. The new server reuses the encoded primary key during upsert, skips redundant unscoped lookups, avoids cloning ordinary values for blob handling and combines frame length and payload into one TLS write. The typed client also avoids a second serialization of bulk requests, a change shared by both arms of this comparison.

| Server | Updates | Seconds | Batch p99, ms |
|---|---:|---:|---:|
| Previous | 1,453,952 | 45.01 | 11.54 |
| Updated | 1,475,776 | 45.00 | 11.59 |
| Updated | 1,517,376 | 45.01 | 10.58 |
| Previous | 1,431,936 | 45.01 | 25.42 |

Combined rates were 32,058 and 33,254 updates/s respectively, a 3.7% gain in this sample. There were no foreground conflict retries. Two runs per version on one host do not establish a general improvement in tail latency.

### Full suite, two minutes

The .NET 10.0.16 suites ran sequentially against local release servers. These stores had already run migration, ranking, backfill and other tests. The standalone comparison above starts from an empty store.

| Metric | Windows | Ubuntu under WSL |
|---|---:|---:|
| Total row updates | 6,033,280 | 3,110,336 |
| Updates/s | 50,277 | 25,917 |
| Batch p50 / p95 / p99, ms | 4.91 / 6.66 / 7.99 | 9.31 / 13.47 / 25.77 |
| First / second half p99, ms | 7.24 / 8.58 | 33.97 / 14.96 |
| Grouped frames / flushes | 94,270 / 23,572 | 48,599 / 12,150 |
| Group preparation / sync, seconds | 87.30 / 21.65 | 72.15 / 36.32 |
| FK installation, ms | 233.5 | 364.6 |
| Native FK and CHECK removal p99, ms | 1.866 | 4.312 |
| Foreground conflict retries | 0 | 0 |

The Ubuntu first-half p99 and FK install time are higher than in the previous 60-second run. The counters do not isolate a cause. Both operating systems passed 89 Rust library tests, 118 tests in 20 selected integration suites, the separate durable log smoke benchmark and the .NET client, ADO.NET, webhook and EF Core tests including restart recovery.

## Preview.14 durable inserts and 180-second contention

The .NET 10.0.16 packages ran against release builds on Windows and Ubuntu 24.04 under WSL. Run the full suites as described in the [driver guide](../drivers/dotnet/README.md). For an isolated run, use `dotnet run -c Release --project EfTests -- /path/to/pulsedb --load-bench` from `drivers/dotnet` after packing. The default is now 180 seconds. Set `PULSE_EF_LOAD_SECONDS` to 15–1800 and `PULSE_EF_BATCH_ROWS` to 2–64. Four disjoint ranges then fit the online validator's 256-key budget.

### How many syncs does an EF insert need?

Four independent contexts each call SaveChangesAsync 100 times, adding one product with an application-supplied key per call. The same pool runs Always first, then WhenNeeded, so the second pass benefits from warm connections. Timings include tracking and pool overhead in the total and only SaveChangesAsync in the percentiles. The harness checks the row count, explicit rollback and the selected commit path. Actual group size depends on arrival timing.

| Platform and mode | Elapsed ms | Save p99 ms | Direct commits | Group frames | Group flushes |
|---|---:|---:|---:|---:|---:|
| Windows Always | 412.4 | 4.86 | 400 | 0 | 0 |
| Windows WhenNeeded | 192.0 | 2.34 | 0 | 400 | 200 |
| Ubuntu Always | 991.0 | 13.99 | 400 | 0 | 0 |
| Ubuntu WhenNeeded | 486.4 | 6.27 | 0 | 400 | 200 |

### Client processing

Approximate process-wide managed bytes per operation from GC.GetTotalAllocatedBytes, 30 warmups then 500 reads. The Windows comparison ran the same instrumented read loops with preview.13 and preview.14. Other process activity affects these counts. Avoid inferring wall-time improvements from them.

| Read | Windows .13 | Windows .14 | Ubuntu .14 |
|---|---:|---:|---:|
| Typed get | 2,330 | 2,006 | 2,008 |
| SQL | 1,984 | 1,656 | 1,656 |
| Prepared | 2,143 | 1,863 | 1,864 |
| ADO.NET reader | 4,329 | 4,009 | 4,014 |

### Sustained load

The EF harness installs a foreign key online while four native client writers upsert 64 rows per request. Child writers also contend on one row during the second half. These are batch latencies. The full suites check orphan rejection, sampled writer state and crash recovery. Early Windows work overlapped the preceding Ubuntu trial. The final Ubuntu run was separate.

| Metric | Windows | Ubuntu under WSL |
|---|---:|---:|
| Row updates | 8,517,376 | 4,843,264 |
| Updates/s | 47,319 | 26,906 |
| Batch p50 / p95 / p99 ms | 5.22 / 7.06 / 10.05 | 9.16 / 12.89 / 15.42 |
| First / second half p99 ms | 8.32 / 16.94 | 16.08 / 14.97 |
| Frames / grouped flushes | 133,084 / 33,279 | 75,676 / 18,920 |
| Group preparation / sync seconds | 127.61 / 34.91 | 111.16 / 50.77 |
| Preparation / sync samples over 8 ms | 42 / 239 | 2,162 / 16 |
| Foreign key installation ms | 239.6 | 193.9 |
| Native FK and CHECK removal p99 ms | 1.977 | 3.987 |
| Conflict retries | 0 | 0 |

Windows p99 exceeded the previous 120-second run's 7.99 ms and throughput fell from 50,277 updates/s. The histograms count preparation and sync separately. They do not correlate individual requests with slow flushes.

Ubuntu p99 fell from 25.77 ms in the earlier 120-second sample. Preparation exceeded 8 ms more frequently than WAL sync in the 180-second Ubuntu run. The same was true in an earlier, partially overlapping run with an intermediate client (3,176 vs 43). On Windows sync crossed that threshold more often. These counts do not measure scheduling or network delays.

### Matched Linux comparison

Fresh stores, identical preview.14 client, 64 rows per batch and 45 seconds each in the order shown. All four completed with zero conflict retries.

| Engine | Updates/s | Batch p95 / p99 ms | Mean preparation / sync per flush ms |
|---|---:|---:|---:|
| f5dacec | 29,082 | 11.57 / 32.42 | 4.52 / 3.42 |
| Current | 34,704 | 9.57 / 11.10 | 4.06 / 2.53 |
| Current | 34,385 | 9.75 / 11.77 | 4.09 / 2.55 |
| f5dacec | 32,481 | 10.53 / 12.35 | 4.44 / 2.60 |

Combined throughput rose 12.2%. The first control had a much slower mean sync, so the apparent gain is sensitive to storage variance. Even against the faster control both new runs had lower p99 and less preparation time per flush. Two trials per engine on WSL cannot establish a production latency bound.

### WAL experiments

On WSL storage, two passes of 500 timed 48 KiB appends per method after 20 warmups produced p99 values of 4.21 / 4.17 ms with fsync, 4.45 / 4.89 with fdatasync and 4.64 / 4.14 with O_DSYNC, reversing method order for the second pass. Reserving 32 MiB with KEEP_SIZE ahead of fsync measured 3.70 / 3.75 ms versus 3.79 / 2.81 without reservation. The engine retains sync_all before publication. Direct commits reuse the same bounded encoding buffer as groups.

The release WAL smoke test (200 commits per size, run during builds) measured small / 100 KiB p99 of 1.674 / 1.748 ms on Windows and 3.792 / 5.288 ms on Ubuntu. Each platform passed 91 library tests, 118 tests in 20 selected integration suites, the separate WAL smoke benchmark and the .NET client, webhook, ADO.NET and EF Core suites.

## Preview.15 grouped updates and mixed reads

.NET 10.0.16, local release servers, Windows on NVMe and Ubuntu 24.04 via WSL. Both platforms passed 92 Rust library tests, 118 tests in 20 selected integration suites, the separate durable WAL smoke test, the client, ADO.NET, webhook and EF Core suites and crash recovery. The smoke benchmark measured small / 100 KiB WAL commit p99 of 1.617 / 1.778 ms on Windows and 2.536 / 4.592 ms on Ubuntu.

### Tracked updates

Four contexts each changed 100 distinct existing products, one SaveChangesAsync per update, with a nullable original-value token. Both modes used warmed connections and ran in the order shown. Elapsed time includes tracking and clearing. The latency column measures SaveChangesAsync alone.

| Platform | Transaction behavior | Elapsed ms | Save p99 ms | Direct commits | Group frames / syncs |
|---|---|---:|---:|---:|---:|
| Windows | Always | 375.1 | 4.19 | 400 | 0 / 0 |
| Windows | WhenNeeded | 205.3 | 2.45 | 0 | 400 / 200 |
| Ubuntu | Always | 888.3 | 9.54 | 400 | 0 / 0 |
| Ubuntu | WhenNeeded | 463.1 | 5.45 | 0 | 400 / 200 |

Each grouped update still waits for durable publication. This sample halved the number of WAL syncs. Sharing varies with arrival timing. The suite also checked stored values, rejection of a stale original value and rollback inside an explicit transaction. Updates needing a generated row version still use the transaction path.

### Four-minute mixed workload

Run the [EF harness](../drivers/dotnet/README.md) with its defaults. Two independent EF contexts continuously read an incrementing parent stamp and a child reference using untracked primary-key queries. Four native writers upsert 64 rows per request while the harness validates and installs a foreign key online. Child writers share one hot key for the second half. Reader checks cover nondecreasing stamps and parent ID bounds. Reader percentiles are upper bounds in 0.1 ms buckets capped at 1 s. The harness also checks rejected orphan writes and sampled final writer values.

| Metric | Windows | Ubuntu under WSL |
|---|---:|---:|
| Row updates | 10,409,216 | 6,306,112 |
| Updates/s | 43,372 | 26,274 |
| EF reads | 1,749,442 | 1,020,259 |
| Reads/s | 7,289 | 4,251 |
| Read p50 / p95 / p99 ms | 0.3 / 0.4 / 0.5 | 0.5 / 0.7 / 1.2 |
| Write batch p50 / p95 / p99 ms | 5.90 / 7.04 / 7.93 | 9.15 / 13.76 / 20.63 |
| Frames / flushes | 162,644 / 40,664 | 98,533 / 24,843 |
| Preparation / application / sync seconds | 181.35 / 97.31 / 40.08 | 140.91 / 69.21 / 75.95 |
| Groups over 8 ms in preparation / append / sync | 44 / 0 / 3 | 2,369 / 2 / 211 |
| FK install ms | 248.4 | 215.8 |
| Write conflict retries | 0 | 0 |

Application time is included in preparation. The two full suites ran sequentially. Windows compilation and a separate disk probe overlapped part of the Ubuntu run. The previous 180-second workload had no EF readers, so its p99 values are not a controlled baseline.

### Windows stalls

The new append histogram separates WAL writes from flushes. One grouped append exceeded 1 ms and none exceeded 2 ms on Windows. The previous run saw 239 syncs over 8 ms. The smaller count here does not establish a fix for intermittent storage stalls. In 500 separate native FK and CHECK removals, p99 was 1.589 ms. The slowest request took 15.110 ms with 13.470 ms in the client decode interval, no observed GC and 1.117 ms in WAL sync. The timer includes any scheduling delays.

A separate Windows FileStream probe wrote 48 KiB and called Flush(true) per sample, with 40 warmups and 2,000 measurements per pass in normal, write-through, write-through, normal order. NVMe temporary-volume p99 values were 1.71, 2.53, 1.70 and 1.93 ms. The SATA HDD workspace during competing build activity measured 241.55, 367.44, 216.46 and 343.43 ms. These are storage probes with different background activity. Write-through showed no consistent advantage. The engine retains sync_all before publication.

### Matched Linux comparison

Four 45-second runs in order, new stores, the same preview.15 harness with two readers and four writers, using `--load-bench`. The updated engine reuses the validated row during application, avoids a boxed iterator for primary-key foreign key checks and uses the existing JSON spelling for numeric keys. Recovery and rebasing still fetch rows in their own snapshot.

| Engine | Updates/s | Read p99 ms | Write p99 ms | Preparation µs/row | Application µs/row | Sync ms/flush |
|---|---:|---:|---:|---:|---:|---:|
| c32d15c | 28,063 | 1.0 | 35.89 | 16.33 | 8.06 | 4.08 |
| Current | 31,039 | 1.0 | 12.30 | 16.17 | 7.96 | 3.25 |
| Current | 31,962 | 1.1 | 12.08 | 16.40 | 8.12 | 2.96 |
| c32d15c | 32,820 | 1.0 | 11.54 | 16.24 | 8.10 | 2.83 |

The combined update rate was 3.5% higher on the current engine. Preparation per row was essentially flat and application time per row decreased about 0.5%. Mean sync latency declined across all four runs and the fastest trial used the previous engine. These samples do not demonstrate a repeatable Linux speedup.

## Preview.16 versioned SaveChanges and response timing

Release builds on Windows and Ubuntu 24.04 under WSL, .NET 10.0.16. Both passed 93 library tests and 119 tests across 20 selected integration suites, plus the WAL smoke benchmark, client, ADO.NET, signed webhook and EF Core suites including recovery. The small / 100 KiB direct WAL p99 samples were 2.297 / 2.351 ms on Windows and 5.245 / 4.408 ms on Ubuntu during concurrent build activity.

### Tracked versioned writes

The [test harness](../drivers/dotnet/EfTests/Program.cs) saves the same 64 composite-key rows 25 times per mode, checking that every version advances after every save. Always goes first and performs each UPDATE separately in one explicit transaction. WhenNeeded sends one atomic request with 64 guarded updates. Both paths use one committed WAL frame per save. Timing includes EF change detection and generated value propagation. No warmup samples were discarded.

| 64-row SaveChangesAsync | Windows p50 / p95 ms | Ubuntu p50 / p95 ms |
|---|---:|---:|
| Always | 23.51 / 30.48 | 39.25 / 44.65 |
| WhenNeeded | 5.91 / 6.86 | 7.05 / 9.07 |

In a separate four-context test, 200 individual generated-version updates shared 122 syncs on Windows and 115 on Ubuntu. Each client checked its final version against a fresh untracked query. The harness rejected a stale token on the last row of a batch, identified the conflicting entry and verified the first row had not changed. It also checked identity propagation, 65-entry saves and local fallback for an oversized frame. See [eligibility and transaction behavior](../drivers/dotnet/README.md).

### Response processing

The driver now parses an owned JSON element and returns its result subtree. The decode timer separates parsing, envelope validation and completion, including cleanup and async scheduling. The measurements are elapsed times. A pause in one interval cannot be attributed solely to CPU work in that interval.

| 500 measured native FK and CHECK drops | Windows | Ubuntu |
|---|---:|---:|
| Command p99 / maximum ms | 1.706 / 1.802 | 4.117 / 5.950 |
| Decode p99 / maximum ms | 0.043 / 0.056 | 0.045 / 0.079 |
| Parse / validation / completion at decode maximum ms | 0.045 / 0.004 / 0.007 | 0.017 / 0.003 / 0.059 |

Four additional Windows `--migration-bench` runs of 500 drops each used `DOTNET_TieredCompilation` values 1, 0, 0, 1. Maximum decode intervals were 0.045, 0.646, 0.050 and 0.051 ms. The largest included 0.641 ms in parsing. The previous 13.47 ms outlier did not recur. These samples do not isolate its cause. No runtime configuration change is required.

### Sustained mixed load

Same default 240-second [workload](../drivers/dotnet/README.md) with two EF readers and four native 64-row upsert writers. Windows compilation overlapped part of the Ubuntu run. The two full integration suites ran sequentially.

| Metric | Windows | Ubuntu |
|---|---:|---:|
| Row updates / EF reads | 10,089,408 / 1,797,880 | 6,922,752 / 1,014,490 |
| Updated rows/s | 42,037 | 28,844 |
| Read p99 ms | 0.5 | 1.2 |
| Write batch p50 / p95 / p99 ms | 5.98 / 7.40 / 9.38 | 8.51 / 11.85 / 14.36 |
| Group syncs over 8 ms / total | 224 / 39,420 | 39 / 27,189 |
| Write conflict retries | 0 | 0 |

Windows write p99 rose from 7.93 ms in preview.15, with more syncs above 8 ms. Ubuntu write p99 fell from 20.63 ms. These workloads use native bulk writes and do not measure SaveChanges throughput.

### Matched Linux engine tests

The engine now calculates compact JSON size directly for simple records, falls back to the serializer for escaped or nested content, and reserves the secondary membership key length before concatenation. The same preview.16 harness ran against both servers on fresh stores. Each of the first four trials ran `--rank-bench` followed by `--load-bench` with `PULSE_EF_LOAD_SECONDS=45`. Application is included in preparation. These two modes use existing operations supported by both servers.

| Engine | Load 100k indexed rows ms | Update 20k ms | Mixed updates/s | Preparation µs/row | Application µs/row | Batch p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| 65f1948 | 1367.4 | 321.2 | 32,215 | 16.09 | 7.89 | 11.54 |
| Current | 1257.1 | 298.9 | 32,609 | 16.04 | 7.87 | 11.31 |
| Current | 2051.5 | 287.8 | 31,640 | 16.40 | 8.05 | 12.88 |
| 65f1948 | 1247.9 | 295.2 | 32,987 | 16.02 | 7.94 | 11.46 |

Two further rounds repeated the same engine order for the index benchmark alone because the 2051.5 ms load was unusual. Each pair below gives load and update times in ms.

| Round | Previous | Current | Current | Previous |
|---|---:|---:|---:|---:|
| 2 | 1230.2 / 269.4 | 1092.2 / 274.5 | 1146.1 / 338.9 | 1129.3 / 284.3 |
| 3 | 1148.1 / 268.9 | 1093.5 / 270.5 | 1098.0 / 271.7 | 1113.0 / 273.1 |

Across six trials per engine, median indexed load fell from 1189.15 to 1122.05 ms and median indexed update rose from 278.70 to 281.15 ms. All segment sizes were 18,418,236 bytes. Combined mixed throughput fell 1.5% and row application time rose 0.5%. These samples show no consistent row application or index update speedup.

## Preview.17 generated keys, guarded deletes and automatic rotation

Windows and Ubuntu 24.04 under WSL used the .NET 10.0.16 runtime with local Rust release servers. Both passed 93 library tests, 120 tests in 20 selected integration suites, the separate WAL smoke benchmark, the native .NET client, ADO.NET, webhook and EF Core tests including crash recovery. Small / 100 KiB direct WAL p99 samples were 1.714 / 1.817 ms on Windows and 4.682 / 5.472 ms on Ubuntu during concurrent builds.

### Related inserts and deletes

The [EF harness](../drivers/dotnet/EfTests/Program.cs) saves two new parents and 62 children with generated keys in one call. Children alternate between the two parents. Each mode runs ten times, Always first, using a fresh graph for each save. The checks cover returned keys, in-memory relationships, a database aggregate after clearing tracking and a single committed frame per save. The comparison includes connection and runtime warmup effects. Ubuntu timings come from a separate migration benchmark repeat after the rotation run.

| Median SaveChangesAsync | Windows | Ubuntu |
|---|---:|---:|
| Always, separate statements in one transaction | 22.75 ms | 32.28 ms |
| WhenNeeded, one atomic command | 7.54 ms | 7.17 ms |

The suite also attempts a 64-row composite-key delete with a stale final version. It checks the failing entry and verifies all 64 rows remain. A subsequent save with refreshed tokens removes all 64 in one frame. Native tests exercise invalid references, type mismatch, rollback and identity receipt replay after reopen.

### Four-minute mixed workload with rotation

After packing, run `dotnet run -c Release --project EfTests -- /path/to/pulsedb --rotation-bench` from `drivers/dotnet`. Each disposable server uses a 64 MiB automatic WAL threshold with generation reclamation. Two EF readers and four native 64-row upsert writers run during online FK installation. The child writers contend on one common key in the second half. Each server shuts down without a final manual checkpoint. On reopen the harness compares a parent stamp and shared child reference with the pre-shutdown samples and checks FK enforcement. This is a sampled clean restart check. The separate integration suite used a 30-second load interval and tested a forced interruption during version backfill.

| Metric | Windows | Ubuntu |
|---|---:|---:|
| Updated rows / EF reads | 14,109,056 / 1,822,849 | 9,280,960 / 1,034,532 |
| Updated rows/s | 58,785 | 38,669 |
| Write batch p50 / p95 / p99 ms | 4.24 / 5.14 / 6.00 | 6.40 / 8.57 / 10.26 |
| EF read p99 ms | 0.5 | 1.0 |
| Automatic rotations / retired generations | 30 / 28 | 20 / 18 |
| Reported bytes removed | 1,755,810,520 | 1,156,815,114 |
| Rotation errors / reclamation errors / conflict retries | 0 / 0 / 0 | 0 / 0 / 0 |

The isolated rotation workload starts on an empty store. Earlier full-suite workloads included prior test data and different checkpoint histories. The Windows build overlapped part of the Ubuntu run. In the separate 30-second integration runs batch p99 was 7.60 ms on Windows and 42.89 ms on Ubuntu during competing build activity. Windows migration response decoding reached 4.104 ms, including 4.088 ms in the parse interval.

### Numeric secondary index mutation

The engine borrows numeric key text while preparing index changes. Run `--index-bench` to load 100,000 rows, checkpoint, update 20,000 scores and check the new and old index lookups. The apply counter measures server row application during updates. No allocator counters were collected. Windows recorded 993.1 ms for load and 319.4 ms for updates, including 70.2 ms of application time.

Ubuntu used the same preview.17 harness for both servers. Each cell gives load / update / application time in ms. Each trial used a fresh store.

| Round | 5a849d5 | Current | Current | 5a849d5 |
|---|---|---|---|---|
| 1 | 1213.5 / 289.1 / 46.8 | 1181.2 / 291.0 / 47.7 | 1247.1 / 274.9 / 46.2 | 1256.3 / 259.9 / 44.0 |
| 2 | 1159.4 / 261.0 / 45.4 | 1176.6 / 262.3 / 43.8 | 1194.0 / 270.3 / 45.2 | 1283.6 / 271.0 / 46.3 |
| 3 | 1247.6 / 261.2 / 45.3 | 1220.9 / 264.2 / 44.5 | 1165.0 / 262.2 / 44.6 | 1151.8 / 269.0 / 45.6 |

Median load fell from 1230.55 to 1187.60 ms. Median application fell from 45.5 to 44.9 ms, while overall update time increased from 265.10 to 267.25 ms. The measured changes are small relative to run-to-run variation.

## Preview.18 transactional bulk writes

Windows x64 and Ubuntu 24.04 x64 under WSL on the same host, .NET 10.0.16, release builds, local TLS and disposable stores. Run EfTests with the server path and `--migration-bench` to reproduce the focused comparison. Each cell reports the median of seven calls in milliseconds. Each call processes 192 detached rows with generated integer IDs and binary versions. Timing includes EF tracking and cleanup. The updates increment each row's quantity. Both paths use one transaction. Always sends individual SQL statements. WhenNeeded sends three groups of 64 mutations. Each run measured Always first.

| Platform and run | Insert Always | Insert WhenNeeded | Update Always | Update WhenNeeded |
|---|---:|---:|---:|---:|
| Windows full suite | 58.46 | 15.03 | 68.90 | 16.24 |
| Ubuntu full suite | 107.81 | 11.56 | 106.33 | 12.63 |
| Windows focused repeat | 55.46 | 14.22 | 59.76 | 14.08 |
| Ubuntu focused repeat | 85.45 | 11.52 | 86.79 | 11.59 |

The full suites overlapped Windows compilation. Focused repeats ran sequentially after compilation. The fixed order and short samples limit extrapolation to production workloads. The baseline uses the same package and server with a different transaction setting.

The separate 30-second mixed test used four native upsert writers and two EF readers. Windows recorded 1,246,208 written rows, 204,462 reads and 8.87 ms write batch p99. Ubuntu recorded 846,976 written rows, 122,042 reads and 13.95 ms write batch p99. Both reported zero conflicts. These counts measure the existing mixed workload, independent of the EF bulk API.

On each OS the 93 Rust unit tests and 121 integration tests in the selected 20 suites passed. The separate WAL smoke benchmark recorded small/full p95 of 885/1084 µs on Windows and 2649/4436 µs on Ubuntu. Client, ADO.NET, webhook and EF suites passed, including 100k-row restart recovery. New cases cover a generated identity flowing through a two-column parent key, a duplicate insert and a stale update in the third group, caller rollback and oversized groups.

## Preview.19 streaming writes and savepoints

Both platforms used release builds, .NET 10.0.16, local TLS and disposable stores on one host. Ubuntu 24.04 ran under WSL. Run EfTests with the server path and `--migration-bench` for the focused comparison. The first runs overlapped compilation and other work. The repeats ran sequentially after compilation.

| Platform | Stream 4,097 inserts | Tracked 192 updates | Native 192 updates | Tracked B/row | Native B/row |
|---|---:|---:|---:|---:|---:|
| Windows initial | 406.76 ms | 19.61 ms | 11.64 ms | 6,188 | 1,956 |
| Ubuntu initial | 333.97 ms | 11.86 ms | 10.26 ms | 5,859 | 1,955 |
| Windows repeat | 212.47 ms | 18.04 ms | 9.46 ms | 6,184 | 1,957 |
| Ubuntu repeat | 281.37 ms | 12.98 ms | 9.06 ms | 5,808 | 1,955 |

Each stream timing covers one pass through an async producer with generated IDs and binary versions. Each full group of 64 had to return its values before the producer advanced. A separate 1,089-row retention probe in both repeats found zero live objects among 16 weak references to sampled older rows after forced collection. This checks retention of input objects. It does not measure peak process memory. The suite also checked splitting wide escaped text by encoded byte size.

Updates alternated between BulkUpdateAsync and BulkUpdateNativeAsync for eight samples each. Medians include BEGIN, automatic savepoint, three groups and COMMIT. Allocation estimates divide process-wide managed allocations by rows processed. Native updates bypassed tracking and reduced allocations by 68% on Windows and 66% on Ubuntu in the repeats.

The separate 30-second mixed test had no write conflicts. Initial batch p99 reached 11.79 ms on Windows and 92.28 ms on Ubuntu. Ubuntu grouped single inserts reached 515.99 ms p99. In the isolated Ubuntu repeat mixed p99 was 14.95 ms and grouped single insert p99 was 6.83 ms. Windows constraint removal peaked at 79.76 ms initially (79.16 ms in sync) and 2.51 ms in the repeat. Background contention varied and the cause of the outliers remains unconfirmed.

Each OS passed 93 Rust unit tests, 122 integration tests across 20 suites and the separate WAL smoke benchmark. Small/full WAL sync benchmark p95 was 923/1,137 µs on Windows and 5,228/7,191 µs on Ubuntu. Both .NET suites passed, including nested rollback, recovery after failed SaveChanges, cancellation between groups, stale native updates and crash recovery.

## Preview.20 prepared reads, grouped filters and imports

.NET 10.0.16 release builds on Windows x64 and Ubuntu 24.04 x64 under WSL used disposable stores and local TLS. Run EfTests with the release server path and `--migration-bench` for the focused benchmark. The full suite also interrupts a real server with a pending import and restarts it.

| Run | Compiled p50 / p95 µs | Ordinary LINQ p50 / p95 µs | UPSERT insert ms | UPSERT update ms |
|---|---:|---:|---:|---:|
| Windows full | 257.0 / 353.1 | 373.7 / 513.5 | 89.70 | 33.73 |
| Ubuntu full | 455.3 / 630.5 | 551.8 / 847.7 | 122.01 | 37.67 |
| Ubuntu focused repeat | 401.3 / 513.5 | 483.6 / 667.1 | 86.20 | 32.48 |

Each lookup reads one quantity by composite key on a single pooled session. Twenty warmup pairs precede 200 measured pairs. The compiled delegate ran first in each pair. Both variants shared the same native plan, with 439 hits and one miss per run. These figures compare EF execution paths with native preparation enabled on both. The Ubuntu full run overlapped Windows compilation. The repeat ran in isolation.

Each UPSERT timing covers one pass of 2,048 rows in four autocommit batches. The first pass includes cold setup and inserts every row. The second updates all quantities. This is a functional throughput sample. It cannot isolate insert cost from warmup.

The recovery suite failed the checkpoint callback after a commit, rejected changed confirmed and pending input, then verified replay preserved the stored version. A separate insert-only run lost confirmation after 64 rows, restarted the server and completed all 67 without duplicating writes. The client retained the checkpoint in memory for the server restart. Applications must persist it for client crash recovery.

Both systems passed 93 Rust unit tests, 123 integration tests across 20 suites, the separate WAL smoke benchmark and both .NET suites. Ubuntu initially reported MaintenanceBusy in a parallel lock fixture. The serial rerun passed. After explicitly unlocking the fixture file, the parallel protocol suite passed three consecutive Ubuntu runs and a Windows rerun. WAL small/full p95 measured 1,140/4,804 µs on Windows and 3,311/4,275 µs on Ubuntu. In the separate 30-second mixed test, Windows and Ubuntu recorded zero write conflicts and write batch p99 of 8.37 and 13.12 ms respectively.

## Preview.21 sets and database-managed imports

Release builds on Windows x64 and Ubuntu 24.04 x64 under WSL used .NET 10.0.16, local TLS and disposable stores on one host. Run EfTests with the server path and `--migration-bench` for the focused comparison. Full runs overlapped compilation. Focused repeats ran sequentially after compilation.

| Run | Ordinary UPSERT update | Managed update | Completed replay | Set queries |
|---|---:|---:|---:|---:|
| Windows full | 30.34 ms | 187.22 ms | 20.84 ms | 38.04 ms |
| Ubuntu full | 41.52 ms | 83.54 ms | 20.52 ms | 62.79 ms |
| Windows focused | 27.96 ms | 49.72 ms | 10.22 ms | 31.83 ms |
| Ubuntu focused | 31.72 ms | 61.86 ms | 7.79 ms | 34.73 ms |

Each update timing covers one pass of 2,048 composite-key rows in four batches. Ordinary UPSERT changed quantities. Managed UPSERT rewrote these rows and committed progress with each group. Timings include digest construction, transaction control and the guarded checkpoint write. Focused managed updates cost 1.78× the ordinary time on Windows and 1.95× on Ubuntu. The fixed order and single samples limit comparisons. Completed replay reads the ledger and verifies the entire input without rewriting the rows.

Set timing is the median of five passes. Each pass counts rows through two nested membership subqueries, projects a single distinct value over 2,048 rows and materializes an ordered union of two overlapping projections with 2,048 distinct keys. Additional correctness checks cover set counts, duplicate-preserving Concat, pagination, population variance and standard deviation, boolean aggregates and permissions on both branches.

The separate 30-second mixed test had zero write conflicts and write batch p99 of 9.60 ms on Windows and 24.61 ms on Ubuntu. Windows compiled lookup p95 dropped from 2,883.7 µs during the full run to 222.7 µs in isolation. Ubuntu measured 819.1 and 548.6 µs. The timing differences do not establish the cause.

Both platforms passed 93 Rust unit tests, 124 integration tests in 20 selected suites, the separate WAL smoke benchmark and the .NET client and EF suites. Small/full WAL p95 was 915/1,055 µs on Windows and 2,833/3,358 µs on Ubuntu. Recovery tests stopped a source after 64 rows, killed the disposable server, and resumed to 67 rows from the database checkpoint. A stale writer lost its guarded checkpoint update and its staged row rolled back. Duplicate inserts and modified prefixes also failed without advancing progress.

## Preview.22 — external set operations and seekable imports

Release builds on Windows x64 and Ubuntu 24.04 x64 under WSL, .NET 10.0.16. Medians in milliseconds across three separate EfTests `--migration-bench` processes per platform, one platform at a time. Each process used a disposable local database.

| Workload | Windows | Ubuntu |
|---|---:|---:|
| Ordinary 2,048-row UPSERT update | 29.74 | 31.75 |
| Database-managed update | 54.06 | 48.28 |
| Completed replay with prefix verification | 10.98 | 8.58 |
| Seekable update | 39.75 | 37.01 |
| Completed seekable retry | 2.03 | 2.11 |
| Previous 2,048-row query mix, median of five | 36.08 | 25.92 |
| Five queries over 12,000 rows | 439.48 | 255.39 |

Each managed update uses four batches of 512 composite-key rows. After the ledger lookup each batch now needs one command in place of BEGIN, bulk write, guarded progress write and COMMIT. The previous single focused managed update samples were 49.72 ms on Windows and 61.86 ms on Ubuntu. The new Windows median was slower and the Ubuntu median faster. The seekable update always ran after the replay-mode update, so warmup may affect that comparison. Completed seekable retries took about 81% less time on Windows and 75% less on Ubuntu. They trust a stable version and do not read the source.

The five larger queries count a self-union, intersection and difference with a half-range, full membership and grouped distinct IDs. The 2,048-row mix took longer on Windows and less time on Ubuntu than the previous 31.83/34.73 ms samples. The new engine can spill both inputs beyond the old branch limit. Results remain bounded.

Both platforms passed 93 Rust unit tests, 125 integration tests across 20 selected suites, the separate WAL smoke benchmark and the .NET client, ADO.NET and EF Core suites. The latter checked membership at 65,536 keys and rejection at 65,537, source length and version mismatches, rollback on stale ledger updates and seek to row offset 64 after server restart. Concurrent full runs shared the machine with other build/test work. The 30-second load had zero write conflicts and batch p99 of 16.40 ms on Windows and 38.51 ms on Ubuntu. Small/full WAL p95 was 1,509/1,827 µs and 5,059/6,030 µs respectively.

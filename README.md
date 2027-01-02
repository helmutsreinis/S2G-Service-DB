# ![PulseDB](docs/pulsedb-banner.svg)

<p align="center">
  <a href="https://github.com/helmutsreinis/S2G-Service-DB/actions/workflows/verification.yml"><img alt="Release checks on main" src="https://github.com/helmutsreinis/S2G-Service-DB/actions/workflows/verification.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/helmutsreinis/S2G-Service-DB/releases/tag/studio-v0.4.0"><img alt="Studio 0.4.0 for Windows x64" src="https://img.shields.io/badge/Studio-0.4.0%20%C2%B7%20Windows%20x64-087f72"></a>
  <a href="rust-toolchain.toml"><img alt="Rust 1.100.1" src="https://img.shields.io/badge/Rust-1.100.1-a84f23?logo=rust"></a>
  <a href="docs/pc17.md"><img alt="Checkpoint format PC18" src="https://img.shields.io/badge/Checkpoint-PC18-285e95"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/helmutsreinis/S2G-Service-DB/releases/download/studio-v0.4.0/PulseDB-Studio-win-x64.zip">Download signed Studio for Windows x64</a></strong> ·
  <a href="docs/studio.md#install-the-signed-windows-release">Verify the download</a> ·
  <a href="https://github.com/helmutsreinis/S2G-Service-DB/releases/tag/studio-v0.4.0">Release notes</a>
</p>

**PulseDB** stores relational data and JSON documents in one directory. Embed the engine in a Rust application, connect a .NET or Node.js backend over TLS, or open a store in **PulseDB Studio** on Windows.

[Studio tour](#studio-tour) · [PostgreSQL comparison](#pulsedb-vs-postgresql) · [Architecture](#architecture) · [Hosting options](#hosting-options) · [Build](#build-and-package) · [API reference](docs/operations.md)

> [!IMPORTANT]
> PulseDB is a development prototype. Use synthetic data on an isolated machine. Store files contain plaintext records and password hashes. Keep the HTTP listener private. See [implementation status](IMPLEMENTATION_STATUS.md) and [operating limits](docs/architecture.md).

## Studio tour

**New in Studio 0.4.0** · [MCP Orbit](docs/studio.md#watch-mcp-calls-in-orbit) lets an administrator follow one MCP login in a separate window. See which tables a query joins, where matches are missing and how the result changes between calls. Start `PulseDB Studio.exe` with `--orbit-demo` to compare two queries on a temporary retail sample.

[![Orbit showing a seven-table query with missing payment and address matches](docs/studio/orbit-seven.png)](docs/studio.md#watch-mcp-calls-in-orbit)

Select **Tutorials** or the **?** beside a Studio tool for a [guided walkthrough](docs/studio.md#guided-tutorials). The fourteen guides include 101 steps and 61 expandable explanations. Use the retail sample to practice joins, search for records or create a stored procedure.

Choose [Save as View](docs/studio.md#save-a-query-as-a-view) in SQL Editor or Query Builder to save a SELECT as a live, read-only [native SQL view](docs/operations.md#native-sql-views). Expand **Views** in the navigator to query it again. Upgrade all readers and make a backup before saving the first view.

[Integration builder](docs/studio.md#integration-builder) generates EF Core 10 models and C# or Node.js examples from a table, selected cells or a visual query. The [Azure Functions workflow](docs/studio.md#create-a-function-app-or-publish-one-query) can provision a new app and add queries individually to compatible apps.

[![PulseDB Studio in light mode with the database navigator, SQL editor, orders grid and object inspector](docs/studio/orders-light.png)](docs/studio.md)

The browser screenshots show the server version in the toolbar. The Windows app shows the Studio version.

**Try an order investigation.** Extract the whole ZIP, launch **PulseDB Studio.exe** and choose **Open retail sample**. Set an admin password, sign in and open `retail.orders`. Right-click order **11** and choose **View referencing rows**. The sample has two order items and one payment. Choose **Open filtered** to see just those items, then use **Back** to return to the order.

| Explore the schema | Inspect a single record |
| --- | --- |
| [![Incoming and outgoing foreign keys for orders](docs/studio/table-dependencies.png)](docs/studio/table-dependencies.png) | [![Counts and filtered navigation for order 11](docs/studio/row-references.png)](docs/studio/row-references.png) |
| [Right-click a table](docs/studio.md#explore-table-dependencies) to follow parent and child tables, inspect cascade rules or focus the ER diagram. | [Right-click a row](docs/studio.md#find-rows-that-reference-a-record) to count records by referencing table. Studio follows declared keys visible to your account. |

| Task | What Studio offers |
| --- | --- |
| [Write and tune SQL](docs/studio.md#design-and-explain-a-query) | Build a query visually, inspect a graphical execution plan and compare results across runs. |
| [Edit and export data](docs/studio.md#explore-and-edit-rows) | Edit cells, commit or roll back changes, preview cascade deletes and copy ranges as JSON, CSV, XML, HTML or SQL. |
| [Debug a business process](docs/studio.md#trace-related-changes) | Capture a baseline, follow related changes in time order and compare saved runs. Studio flags gaps when it cannot reconstruct intermediate values. |
| [Investigate a slowdown](docs/studio.md#investigate-a-slow-query) | Inspect live sessions and blockers, cancel queries, disconnect users and [keep alerts running in the Windows tray](docs/studio.md#keep-alerts-running-on-windows). |
| [Move data](docs/studio.md#import-postgresql) | Inspect a PostgreSQL source and import into a new or existing database with per-table progress and verification. Requires Node.js 22+. |
| [Rehearse a deployment](docs/studio.md#migration-manager) | Review migration history, discover EF Core 10 migrations, simulate on a copy and approve execution for an offline local store. |

[Full illustrated guide](docs/studio.md) · [Desktop and browser differences](#pulsedb-studio) · [Keyboard shortcuts](docs/studio.md#keyboard-shortcuts)

## PulseDB vs PostgreSQL

### Join reads and updates · January 2027

An **unreleased PulseDB development build** had lower median latency than PostgreSQL 16.16 on **41 of 41 join reads** and lower p95 latency on **40 of 41**. PostgreSQL had the lower p95 on the indexed join with 8,193 children. We divided PostgreSQL’s median by PulseDB’s for each query. The geometric mean of those ratios was **3.81×**. Excluding a cross join that counts a million pairs, it was **3.48×**.

[![Median latency on C: for 41 joins and eight update workloads with full flushes or write-through. PulseDB led both update-and-read sequences. PostgreSQL led standalone write-through updates.](docs/join-comparison.svg)](benchmarks/postgresql-joins.md)

| Selected read | PulseDB median | PostgreSQL median |
| --- | ---: | ---: |
| APPLY with one prefiltered parent | 0.305 ms | 0.315 ms |
| Indexed join, 123 parents and 8,193 children | 0.312 ms | 0.371 ms |
| Wide text hash join, 245 × 4,096 rows | 0.386 ms | 1.566 ms |
| Grouped COUNT, 200 parents | 0.821 ms | 3.706 ms |
| APPLY, 4,000 qualifying hits from 10,000 parents | 0.492 ms | 12.909 ms |
| Seven linked joins, 10,000 parents | 19.148 ms | 20.946 ms |

**Committed updates depend on the drive and the write policy.** With both databases on C: using full flushes, the UPDATE took 3.076 ms on PulseDB and 3.101 ms on PostgreSQL. With write-through, PostgreSQL led at 0.549 ms against 0.615 ms. PulseDB completed the **UPDATE plus two reads** faster in all eight cases under both settings.

PulseDB defaults to a full flush. Write-through is optional in the development build and was the PostgreSQL default on this Windows machine. Hardware caches can affect protection against power loss. The [separate D: HDD results](benchmarks/postgresql-joins.md#hdd-results) show how much storage matters.

One client used loopback TLS on Windows with synthetic, resident data. The main C: comparison used 120 rounds per case after six warmups. The chart and update figures use geometric means of case medians. [See every query, p95 and test method](benchmarks/postgresql-joins.md) or [download the timings and SQL](benchmarks/postgresql-joins.csv).

### S2G workflows with EF Core 10

PulseDB delivered higher median throughput in **11 of 15** workloads in the separate [S2G comparison](benchmarks/automation-compiled.md). It loaded a full editor graph at about twice PostgreSQL’s rate. PostgreSQL handled **230.7 personal workflow lists/s** versus **186.7** on PulseDB. Each list materialized 50 workflows and 200 nodes with EF tracking.

![S2G Windows TLS results showing p95 latency for three reads and throughput for three durable write workloads](docs/automation-comparison.svg)

#### Windows TLS results

The table shows medians across four runs after warmup. Throughput counts completed operations per second. The p95 is the time by which 95% of requests finished within a run. Lower latency and higher throughput are better.

| Workload | PulseDB ops/s | PostgreSQL ops/s | PulseDB p95 ms | PostgreSQL p95 ms |
|---|---:|---:|---:|---:|
| Execution lookup | 2,418.8 | 1,965.9 | 0.52 | 0.67 |
| Full editor graph | 867.2 | 432.7 | 1.48 | 2.90 |
| Personal workflow list | 186.7 | 230.7 | 6.87 | 5.22 |
| Group counts and totals | 2,404.7 | 1,198.6 | 0.56 | 1.09 |
| Lease renewal | 305.7 | 274.3 | 3.88 | 4.24 |
| Tracked save | 274.3 | 238.6 | 4.17 | 4.96 |
| Four counter writers | 915.0 | 597.2 | 5.80 | 5.89 |
| Four concurrent lease renewals | 1,109.6 | 755.3 | 4.37 | 5.55 |

**Tail latency matters.** Four counter writers had similar p95 results, but PulseDB took **13.44 ms** at p99 compared with **6.87 ms** on PostgreSQL. The [full table](benchmarks/automation-compiled.md#all-15-workloads) includes all 15 workloads and percentiles.

**Cold workflow lists.** With a prepared query, server GC and tiering disabled, PulseDB cleared 7 ms p95 in seven of eight runs. Across 320 loads per database the pooled p95 was **7.08 ms** on PulseDB and **6.11 ms** on PostgreSQL. These measurements include the first 40 queries per run after model setup and seeding. Preparation is charged to the first request. The [startup comparison](benchmarks/automation-compiled.md#cold-confirmation-with-the-prepared-query) shows the additional first-request cost and the ReadyToRun trade-off.

**Scope.** Both clients used .NET 10, EF Core 10, fresh contexts for tracked lists, synthetic S2G data and loopback TLS on Windows NTFS. PulseDB used adaptive durable group commit. PostgreSQL 16.16 used `fsync_writethrough` with fsync, synchronous commit and full-page writes enabled. The harness links selected application code. It excludes the web UI, Studio rendering, cloud services and wide-area network time.

### Other workloads and platforms

- [Linux writes on WSL2 ext4](benchmarks/automation-linux-writes.md) used PostgreSQL’s default `fdatasync`. PulseDB reached 566.4 concurrent lease renewals/s versus 704.5 on PostgreSQL in the standard run. No workload consistently reached 90%. These results use virtual storage and a different build.
- [Windows WAL settings](benchmarks/automation-tail.md) show how changing PostgreSQL’s sync method affected earlier comparisons. The results cannot establish equivalent hardware power-loss protection.
- [Ecommerce and background checkpoints](benchmarks/checkpoint-reads.md) cover .NET and Node.js under contention. Seventeen of 18 PulseDB checkpoints finished within two seconds. Node payment lookup p95 was 0.479 ms with eight workers and 1.272 ms on a single event loop in the pipeline runs.

[All measurements](benchmarks/README.md) · [Raw standard trials](benchmarks/automation-compiled.jsonl) · [Cold timings](benchmarks/automation-compiled-cold.jsonl) · [Confirmation timings](benchmarks/automation-compiled-confirm.jsonl) · [Reproduce the comparison](drivers/dotnet/Automation/README.md#compiled-query-and-runtime-options)

## Architecture

Choose **server mode** when several clients need the same data. Choose **embedded mode** when one Rust application owns the store. Only one process can open a store directory at a time.

[![PulseDB architecture. A backend uses native TLS. Remote Studio reaches local HTTP through an HTTPS proxy. A Rust application can instead embed PulseDB and open the store directly.](docs/hosting-architecture.svg)](docs/hosting-architecture.svg)

**Application traffic** goes through your backend. Authorize the request there, bind query parameters and keep database credentials out of the browser. The backend connects to the native TLS listener on the same host and pins the server certificate.

**Administrative traffic** uses the local HTTP listener. For remote Studio access, restrict the HTTPS proxy to authorized administrators and [allow only the required routes](docs/studio.md#configure-a-remote-endpoint). Both PulseDB listeners bind to `127.0.0.1`. The ports in the diagram match the example below.

| Integration | Starting point |
| --- | --- |
| .NET 10 | [Typed client, ADO.NET and EF Core](drivers/dotnet/README.md) |
| Node.js and Next.js | [TLS driver and transactions](drivers/node/README.md) |
| Rust | [Embedded example](examples/embedded.rs) · [Pipelined TLS client](examples/pipeline_tls.rs) |
| Website | [Backend example](examples/website.mjs) · [Request and authorization flow](docs/operations.md#connecting-a-website) |

## Hosting options

Studio includes [Deploy over SSH](docs/studio.md#deploy-over-ssh) for new Linux systemd and Windows services. Both listeners stay on loopback. Studio gives you an SSH tunnel command after the service passes its health check.

| Where you want to run PulseDB | How to start | How clients connect |
| --- | --- | --- |
| Windows desktop | Open **Create database** or **Local folder** in [Studio](docs/studio.md#connect). | Studio manages the bundled server. For an already open store, select **Running server**. |
| In a Rust application | Run `cargo run --locked --no-default-features --example embedded`. | The [embedded example](examples/embedded.rs) opens the store in the application process. |
| Linux or Windows server | [Build the native package](#build-and-package) and run one server per store. The server needs no .NET runtime. | Use the native TLS port from [Rust](src/net.rs), [Node.js](drivers/node/README.md) or [.NET 10 and EF Core](drivers/dotnet/README.md). |
| Remote Studio administration | Put an access-controlled HTTPS reverse proxy on the server host. Set `PULSE_STUDIO_ORIGIN` before starting PulseDB and follow the [route allowlist](docs/studio.md#configure-a-remote-endpoint). | Enter the HTTPS root URL in Studio. Keep both database listeners on loopback. |
| Isolated container experiment | Review the [unverified Compose recipe](docs/operations.md#container-recipe). | The example uses a named volume and disables networking. Run the CLI inside the container. |

### Start a local server on Linux

From the repository root, after [building](#build-and-package), run this Bash example with a **new** store on a local disk. Choose a unique password of 12–256 bytes. The sample uses fixed loopback ports so clients can reconnect.

```bash
(
  set -e
  umask 077
  store="$HOME/pulsedb-retail"
  server=./target/package/pulsedb
  export PULSE_USER=admin
  read -rsp 'Admin password: ' PULSE_PASSWORD
  echo
  export PULSE_PASSWORD
  "$server" init "$store"
  "$server" seed "$store"    # Optional sample data
  unset PULSE_PASSWORD
  exec "$server" serve "$store" 7580 8080
)
```

| Endpoint | Use |
| --- | --- |
| `127.0.0.1:7580` | Native TLS clients. Pin the store's `server.der`. The default identity changes at restart. See [stable certificate configuration](docs/operations.md#listeners-and-login). |
| `http://127.0.0.1:8080` | Studio, browser console and local HTTP API. Check readiness with `curl --fail http://127.0.0.1:8080/health`. |

On subsequent starts, run **only** `./target/package/pulsedb serve "$HOME/pulsedb-retail" 7580 8080`. To require ext4, use `sh scripts/serve-ext4.sh ./target/package/pulsedb "$HOME/pulsedb-retail" 7580 8080` instead. For Windows commands and automatically assigned ports, see [Run the console](#run-the-console).

[Back up and restore](docs/studio.md#back-up-and-restore) · [Graceful shutdown](docs/operations.md#graceful-shutdown) · [Connect a website](docs/operations.md#connecting-a-website) · [Deployment rehearsal](docs/deployment-migrations.md)

## Engine and operating notes

See [compound joins and predicate pushdown](docs/optimizer.md#compound-joins-and-predicate-pushdown), [online row rewrites](docs/migrations.md#online-row-rewrites), [durable job recovery](docs/migrations.md#resuming-a-job-after-restart) and [rewrite measurements](benchmarks/rewrite.md).

See [multi-table plans, partitioned hash joins and index-assisted ordering](docs/optimizer.md#multi-table-plans), [query statistics, compound filters and background index builds](docs/optimizer.md) and [snapshot streaming and parallel TLS reads](docs/streaming.md).

The [compatibility and recovery guide](docs/pc17.md) covers the PC18 view catalog, frozen PC01–PC17 formats, historical readers, the opt-in Linux ext4 launcher, reproducible cache-loss and guest restart tests, and automated checks. See [PC17 verification results and limitations](benchmarks/pc17-stability.md).

If startup reports an invalid WAL header, preserve the entire directory. The [offline recovery guide](docs/pc17.md#offline-recovery-of-a-zero-filled-wal-suffix) explains how to preview a verified prefix with `pulsedb recover SOURCE` and recover into a new directory. Zeroed bytes may have replaced committed writes.

On Windows, PulseDB now checks directory flushes and requests write-through moves. Grant the service account write access to the store directory. If write diagnostics report `halted`, reopen the store and reconcile outstanding operations before retrying. See [publication and recovery](docs/architecture.md#publication-and-directory-durability) and [storage measurements](benchmarks/publication.md).

[PostgreSQL tooling](tools/postgresql/README.md) can inspect a source, scan visible rows or migrate and verify a relational snapshot in a new PulseDB database. See also [cost-based access paths](docs/operations.md#access-path-selection), [read batches](docs/operations.md#same-table-read-batches) and [engine measurements](benchmarks/access-paths.md).

[Indexed IN queries](docs/operations.md#query-and-command-surface) support bounded membership lists. See the [standalone engine comparison](benchmarks/membership.md), [checked integer adjustments](docs/operations.md#integer-adjustments) and [Pickup Shop acceptance suite](examples/shop/README.md).

Try [Forma, the responsive storefront](examples/storefront/README.md) with `node examples/storefront/demo.mjs target/release/pulsedb.exe` after building on Windows. Omit `.exe` on Linux. It launches a disposable store with separate catalog and cashier accounts. Place a demo pickup order to exercise [transactional checkout](benchmarks/checkout.md) with simulated payments.

For a website backend, see [connecting a website](docs/operations.md#connecting-a-website) for the native Rust client, [Node.js TLS driver](drivers/node/README.md), [optional .NET 10 client, ADO.NET, EF Core provider and C# webhook receiver](drivers/dotnet/README.md) and a read-only HTTP example.

### Webhook editor

Open **Webhooks** to choose an approved URL, method, authentication profile, headers, query parameters, source events, grouped filters, projected fields, JSON template and retry policy. **Delivery** sets parallelism, order by hook, key or transaction, and optional batching by count, encoded bytes or time. **Delivery limits** manages shared destination rates, bursts, circuit breakers and queue capacity. It shows live usage, client pool counts and receiver health. Matching writes fail atomically with `OUTBOX_FULL` if the store cannot queue all their events. Preview a real row locally, then confirm a test request. **Deliveries** shows attempt timing, status, suspended work and replayable dead letters. See the [market walkthrough and server policy](docs/webhooks.md), [signature contract](docs/operations.md#local-signed-webhook), [worker benchmarks](benchmarks/workers.md) and [TCP connection measurements](benchmarks/traffic.md).

External routes are disabled until an operator provisions exact HTTPS destinations and server-side credentials. Profiles support HMAC, Bearer, Basic, API key, OAuth client credentials, mutual TLS and OAuth with a client certificate. Only the opt-in loopback fixture permits HTTP. The editor requires a human administrator session. Back up before saving your first managed hook. Before enabling ordered delivery or saving delivery limits, upgrade every reader and keep a backup. These features require at least PC08.

### Tenant access and auditing

Use **Users → Access and tenant policies** to preview exact table rights, assign a tenant and limit columns. **Activity** filters redacted audit records by account, tenant, action or outcome. The [security guide](docs/security.md) covers enrollment, expiring grants, scoped service keys, revocation and the [group commit measurements](benchmarks/audit.md). **Writes** shows audit usage and lets administrators set count and byte limits. New stores keep up to 100,000 entries and 32 MiB. Existing stores keep their prior settings. Back up first. Enrolling a table permanently binds its tenant field. Protected rows require a [tenant-bound webhook](docs/webhooks.md#tenant-bound-destinations) approved for the exact tenant and service account.

### Restricted procedures and session controls

Use [restricted stored procedures](docs/operations.md#restricted-stored-procedures) to combine parameterized inserts, primary-key updates and a final point read in one transaction. In the console, **Procedures** lists steps and grants. **Prepare call** opens the editor. Callers need an execution grant and the corresponding table rights. Agent sessions cannot call procedures. User-defined functions and arbitrary scripts remain unsupported.

[Login limits](docs/operations.md#login-limits-and-revocation) apply across sessions of the same store. An administrator can run `ALTER USER editor REVOKE SESSIONS` to invalidate an account’s existing sessions.

### Writing and scheduling work across stores

Use [atomic batches](docs/operations.md#atomic-batches) to check prices, reserve inventory by composite key and record a purchase in one request. See [Forma benchmark results](benchmarks/atomic.md). The [Monitor tab](docs/security.md#restricted-monitoring) exposes store-wide counters to designated observers. Upgrade readers before granting this access.

Use [independent writes in one request](docs/operations.md#independent-writes-in-one-request) to share a WAL sync across ready commands. Check each outcome. For an atomic insert, use `INSERT ... VALUES (...), (...)` or `insert_many`. SQL supports bound parameters and built-in aggregates.

See [UPSERT, ON CONFLICT, prepared statements and bulk loading](docs/ingest.md) for SQL, Rust and protocol examples. Compact batches accept up to 8,192 rows within frame and transaction limits. [Local measurements](benchmarks/ingest.md) compare batch sizes and repeated indexed reads.

Use [transactional schema changes](docs/migrations.md#validated-changes-in-a-transaction) to validate existing rows, [snapshot streams and the Rust TLS pool](docs/streaming.md) for large reads, and [EXPLAIN ANALYZE](docs/operations.md#filters-and-execution-measurements) to compare a plan with actual execution.

For [automatic pipeline sizing](docs/operations.md#automatic-pipeline-sizing), pass a `WritePipeline` and your ready commands to `write_ready` on an embedded session or TLS client. Check all outcomes and advance by the returned length. The [sustained-load report](benchmarks/auto.md) compares adaptive batches and fixed caps with concurrent reads and repeated checkpoints.

Stores configured with a shared maintenance directory queue checkpoints and cleanup in registration order. [Adaptive blob batches](docs/operations.md#adaptive-blob-batches) can adjust how many names to inspect next using the time spent on the preceding page. Fixed batches remain the default.

In the [earlier three-store trials](benchmarks/fair.md), the largest lead dropped from twelve maintenance passes to one. With evenly spaced arrivals at 500 updates/s, the previous serial build delivered 249 updates/s, the updated serial build delivered 206 and the opt-in pipeline delivered 497. Across [10,800 updates](benchmarks/fair.md#longer-write-trace), the updated build delivered 248–258 updates/s serially and 499.7–499.9 with pipelining. Adaptive cleanup shortened the longest paced call at the cost of more total cleanup time.

### Blob writes and maintenance

PulseDB syncs newly staged payload files individually and their directory once per transaction or commit group before WAL append. During cleanup, the collector can skip files touched by writers and keep processing unrelated names. A bounded journal lets it merge additions into the current directory window. See [directory synchronization](docs/operations.md#directory-synchronization-and-blob-commits) for durability assumptions and counters.

In [earlier paired trials](benchmarks/flow.md), median cleanup time fell 43% at four names per page. A larger workload with 32,768 additional empty files and 64 concurrent or interleaved blob inserts needed seven directory walks, down from 38. Both workloads verified all live values after reopening. The longest four-name run was slower than the baseline.

### Incremental verification and maintenance

When a blob sweep spans several pages, PulseDB can reuse verified log prefixes and the next sorted filenames. It checks new frames through the captured commit boundary before deletion. Continue with the returned `blobs.next_after` value as `after_blob`. Start without a cursor for a fresh scan. See [cleanup and memory limits](docs/operations.md#reuse-verified-blob-references).

Across five paired trials the median time for 17 WAL-heavy pages fell from 234 to 139 ms. A separate 65-page sweep visited the directory once and took 309 ms at the median, down from 474 ms. Two runs of each workload were slower than their baselines. Both versions use the same durable formats.

To try adaptive scheduling, set `PULSE_MAINTENANCE_TARGET_MS=5` before starting the server. Checkpoint staging and verification then pause briefly under local write pressure. The setting is optional and disabled by default. Review [the benchmark results](benchmarks/flow.md#sustained-overload) before choosing a policy. The target is a feedback signal and cannot guarantee a deadline.

The [new scheduler](benchmarks/flow.md#sustained-overload) caps requested pauses under sustained load. At 500 scheduled updates/s across three stores, combining pacing and shared admission cut median maintenance time from 3.79 to 2.06 seconds compared with the earlier combined policy. Scheduled p99 fell 32%. With pacing alone, maintenance finished 29% sooner while scheduled p99 rose 2.8%. Neither configuration kept up with the offered rate.

### Stores sharing a disk

To let several servers take turns checkpointing and cleaning up, set `PULSE_MAINTENANCE_DIR` to the same existing private directory for all participating stores. This is optional. Monitor waits and timeouts in **Writes → Shared disk maintenance**. See [setup and retry behavior](docs/operations.md#coordinate-maintenance-across-stores).

In [five paired trials](benchmarks/refs.md), 12 blob batches took 313 ms at the median, down from 827 ms. Scheduled foreground p99 rose from 8.11 to 10.15 ms. Index lookups on long common prefixes took 11% less time. Summaries are memory-only. Opening an existing store needs no migration.

### Storage limits and checkpoint cleanup

Set `PULSE_TEMP_BYTES` to cap active row spills and index runs per store. Set `PULSE_METADATA_BYTES` to cap accounted overlay keys and page directories. Both are optional. The **Writes** panel shows live use, peaks and refused allocations. Leave room for the next checkpoint and for readers holding old versions. These controls cover only part of process memory and disk usage.

Administrators can preview [online checkpoint cleanup](docs/operations.md#online-checkpoint-cleanup) in **Writes** or send `{"op":"reclaim"}` in the CLI. Applying cleanup is a separate action. The engine keeps two recovery generations, their dependencies and files pinned by readers. **Include unused blobs** adds external payloads to the check. **Pace checks** targets 128 MiB/s and limits new retirements to eight. Both choices are off by default. See the [operator guide](docs/operations.md#remove-unused-external-values) before deleting files.

In [scheduled read and update trials](benchmarks/sweep.md), median cleanup time fell from 146.17 to 59.40 ms. A separate workload cut accounted directory memory for repetitive wide keys by 79% with a 7% increase in index build time. The checkpoint and recovery cache formats remain compatible with the previous release.

### Index creation and recovery

PulseDB admits two active sorts per store. They can reuse memory between waiting requests and release consumed portions of temporary files during a merge. A large committed index keeps its verified final run until the next checkpoint. A missing or damaged run at startup triggers a rebuild from the logged definition. The WAL and checkpoint formats remain unchanged.

With 32,768 varied uppercase keys, a page dictionary and single-column scans reduced median build time from 117 to 106 ms and peak temporary space from 9.26 to 7.24 MiB. Eight overlapping requests used 24% less peak temporary space. Sampled resident memory rose slightly. See the [measurements, limitations and commands](benchmarks/limits.md) and the [earlier run format comparison](benchmarks/runs.md).

Keep free space in the store and the OS temporary directory. The [operating guide](docs/operations.md#row-memory-and-temporary-space) explains the counters on **Writes**, the reserved cache names and when to checkpoint.

### Indexed reads

PulseDB can return fields directly from a secondary index and use a primary or secondary index for equality joins. Use `EXPLAIN SELECT` to see `covering` and `join_access`. In [the indexed-read trials](benchmarks/lookups.md), 4,096 ID lookups took 30 ms at the median, down from 199 ms. Lookups that also fetched a row column took 108 ms, down from 209 ms.

### Checkpoints and memory

Rows and secondary indexes share a bounded page cache. In the [earlier Linux index experiment](benchmarks/indexes.md), PulseDB built, reopened and verified a 139.7 MiB unique index with a 128 MiB process address-space limit. In a separate workload, checkpoints after 64 adjacent updates wrote 297,420 bytes instead of 40,784,451 bytes at the median. These results predate the current lookup optimizations. The [earlier row experiment](benchmarks/paging.md) used a 1.01 GiB checkpoint.

The server supports [automatic checkpoint rotation and disk reclamation](docs/operations.md#automatic-maintenance) and [external audit export](docs/security.md#external-audit-export). Both are opt-in. The console reports their status under **Writes**. Use `pulsedb export-audit STORE ARCHIVE_DIRECTORY` offline to archive retained decisions without enabling a continuous stream.

Open **Writes** to create a checkpoint and inspect page reuse, index size in entries, cache use, scratch space, snapshots and history limits. Recent row bodies can spill. The directory, pending keys, merge buffers and retained metadata still require memory. Set [history limits](docs/operations.md#history-limits-and-safe-retries) only after upgrading retry clients. [Operating limits](docs/operations.md#row-memory-and-temporary-space) explain import and temporary storage budgets.

**Format upgrade** — This preview reads PC01 through PC18. Stores with views use [PC18 checkpoints](docs/pc17.md#pc18-view-catalog) and require the new view WAL edit. Starting a background index build, ALTER or validation writes a durable job frame and enables PC15 checkpoints. Upgrade all readers and back up the store first. [Checks, enums, generators and cascading updates](docs/migrations.md#row-rules-and-generated-values) require PC14. Composite primary and unique keys, partial uniqueness, alternate-key references and post-load foreign key binding require PC13. [Schema migrations](docs/migrations.md), named indexes, column defaults and schema edits require PC12. Continuous audit export requires PC11. New stores, audit budgets and tenant webhooks require at least PC10. Upgrade every reader before activating a new format on an older database. In stores without these features, security policies require the Policy WAL record and PC09 checkpoints. Without a security policy, checkpoints, backups and compacted copies use PC08 after saving a delivery policy or enabling ordering. Otherwise they use PC07 after saving an explicit webhook concurrency limit, batching, OAuth or mTLS, PC06 for other managed webhooks, PC05 for procedures without managed hooks and PC04 otherwise. Upgrade every reader and keep a verified backup before saving the first managed hook or procedure. Earlier binaries reject the corresponding WAL changes and manifests. Never remove individual files from a live store.

### Write performance

The [durable write experiments](benchmarks/writes.md) compare earlier releases before and after the introduction of shared snapshots. To inspect your own server, open **Writes** in the administrator console. It separates queue delay, row and index work, log encoding and file synchronization. [Operations](docs/operations.md) covers group settings, durable change consumers, online checkpoints and offline compaction. Run `pulsedb-bench 10000 150 8 100 256 32 0 0 0 500 1` from the package with the appropriate path prefix to [measure latency at 500 scheduled writes/s during a checkpoint](benchmarks/writes.md#scheduled-arrivals).

## Fastest demo

Use a native Rust build environment with a C compiler and linker. On Windows x64 install the Visual Studio C++ build tools and Windows SDK. On Linux x86-64 install a C toolchain, libc development files and CA certificates. Use rustup with the pinned Rust 1.100.1 toolchain. Cargo fetches dependencies on the first run.

From the project root in Windows Command Prompt run

```bat
scripts\demo.cmd
```

On Linux run

```sh
cargo test --locked --test protocol -- --nocapture
```

The test creates disposable stores, chooses free loopback ports and runs the real server, CLI, native client, both MCP transports and a signed HTTP receiver. It checks access decisions, an independently approved nine-row deletion, rollback, recovery after process termination and retry after a failed delivery. No credentials or browser setup are needed. The receiver lives in [tests/protocol.rs](tests/protocol.rs) and exits with the test. For a server-free Rust example run `cargo run --locked --no-default-features --example embedded`.

## Build and package

Install Node.js 22 and npm 10 or 11 for the browser build. The dependency versions and integrity hashes are pinned in [package-lock.json](ui/management/package-lock.json). The release scripts install those exact packages, type-check TypeScript, bundle React, check formatting, lint, test, compile the assets into the native server and rerun the protocol tests against the copied package. Use Cargo's default target directory.

| Platform | Command in the repository root |
| --- | --- |
| Windows cmd.exe | `scripts\release.cmd` |
| Linux | `sh scripts/release.sh` |

Copy `target/package` to an empty directory on the same OS and architecture. The three executables run without Node.js, npm, Rust or a .NET runtime. The benchmark executable starts the sibling server. The console is available only when compiled with the `ui` feature. Run the independent browser check with installed Chrome using `node ui/management/smoke.mjs target/package/pulsedb.exe` on Windows or omit the .exe suffix on Linux. For Edge set `BROWSER_CHANNEL=msedge`.

For individual checks, use these commands. On Windows run `call scripts\dev.cmd` first if using the optional workspace-local Rust installation.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
cargo test --locked --no-default-features
npm --prefix ui/management ci --ignore-scripts --no-audit --no-fund
npm --prefix ui/management run build
cargo build --locked --workspace --release --features ui --bins
cargo test --locked --workspace --features ui
```

## PulseDB Studio

[Open the illustrated Studio guide](docs/studio.md) for connections, PostgreSQL transfer, query diagnostics, approvals and recovery.

### Windows desktop

Select **Query**, **Data flow**, **Access** or **Operations** to reveal the tools in that group. Use **Ctrl+K** to jump directly to a tool or table. The desktop toolbar switches all workspaces between light and dark mode. The browser uses its own sun and moon control.

Use the bell to [configure Studio alerts](docs/studio.md#configure-alerts) for slow requests, blockers, idle transactions, sync latency, queued writers, WAL size and pending webhooks. Enable [Tray alerts](docs/studio.md#keep-alerts-running-on-windows) to keep Studio running after the window closes. Under **Operations → Monitor**, click a chart to pin a sample across all six charts or export the visible history to CSV.

Windows sign-in can remember a profile's password in Windows Credential Manager. In the results grid, drag across cells, Ctrl-click individual values or click row numbers. [Advanced Copy](docs/studio.md#copy-selected-rows) supports JSON, CSV, XML, HTML with query details and more. [Copy as SQL](docs/studio.md#copy-as-sql) generates INSERT or primary-key UPDATE statements for a single table.

Right-click a customer or another keyed result row and choose [Trace related changes](docs/studio.md#trace-related-changes). Studio takes a local snapshot of the row and its dependent records, then tracks committed changes across tables. Wait for **Ready**, run your workflow and expand the timeline to compare observed values. Missing intermediate values are flagged.

Use **Traces** to [save reusable tasks and run several traces at once](docs/studio.md#save-and-run-trace-tasks). Stop two runs and [compare executions](docs/studio.md#compare-executions) by event order, net changes, baseline or final state. Captured values stay in memory unless you explicitly save or export a run.

Extract **PulseDB-Studio-win-x64.zip** and double-click **PulseDB Studio.exe**. Keep the bundled `pulsedb.exe` beside it. Studio runs in its own WPF window with a native connection manager, independent workspaces and an embedded WebView2 editor. The package includes .NET and the editor assets. Windows needs the Microsoft Edge WebView2 Runtime.

* **Open retail sample** opens the local demo or offers to initialize it under `%LOCALAPPDATA%\PulseDB\Studio\demo.db`. Choose an admin password, then sign in as `admin`. **Create database** also supports an empty database in a new folder.
* **Local folder** starts a private server for an existing store. The sign-in form opens during recovery. [Startup diagnostics](docs/studio.md#local-workspace-startup) shows replay progress, elapsed time and a breakdown of the server startup. Automatic checkpoints default to 128 MiB of log writes per local profile. Enter `0` for manual checkpoints. Studio stops its managed server on disconnect or exit. For stores requiring custom settings such as audit export or webhooks, configure and start the server separately.
* **Running server** accepts a local HTTP port or a root HTTPS URL such as `https://db.example.org:8443`. Leave the port override empty for URLs. Public connections require a trusted certificate. Configure the standalone server with `PULSE_STUDIO_ORIGIN=https://db.example.org:8443` (exact origin, no trailing slash, omit default port 443). Use a TLS reverse proxy on the server host, preserve the original Host including any nondefault port and Origin, and forward only /health, /login, /api and /export to the loopback HTTP listener. Restrict access at the proxy. This does not open a public listener or expose MCP. **Test connection** checks readiness before login. Disconnecting leaves that server running. The server only needs the management API.
* **Local folder → Offline tools** runs the bundled integrity checker with the source admin password. Disconnect the store first. Back up, restore and compact each create a separate timestamped folder and check it before reporting success. Choose a private destination. To restore, select the backup as your source and open the new verified folder as a separate connection.
* **[Migration Manager](docs/studio.md#migration-manager)** is available under Connections → Local folder for a disconnected store. Review ledger history, [discover EF Core 10 migrations](docs/studio.md#discover-ef-core-10-migrations) or load a native plan, simulate pending SQL on an isolated copy and approve a verified backup and execution.
* **Import PostgreSQL** is available in the Windows toolbar for a managed local workspace. Use **Create database** to initialize a fresh store or **Local folder** for an existing store. The wizard needs Node.js 22+ on PATH. Enter the fields individually or paste a masked `postgresql://` or `postgres://` URL or semicolon-separated Npgsql string and select **Fill connection fields**. Review the parsed host, port, database and login. Required SCRAM channel binding is preserved. Other driver settings are ignored. Supply a local PEM trust file separately if needed. Inspect the source using a read-only login and a trusted TLS certificate, review the proposed table names, primary keys and type conversions, then choose a new database or add new tables to an existing one. **Import and verify** scans rows during the copy and shows the current table, rows per second, readback counts and an estimated time remaining for each phase. Catalog inspection and import use separate snapshots. Check access grants, take a backup and pause writers. Batches commit independently. See [transfer details and unsupported features](tools/postgresql/README.md).
* **Server addresses** appear in the Windows status bar. Click **HTTP** to copy the Studio endpoint or **Native TLS** to copy the driver endpoint for a managed store. These ports are allocated at startup and can change on restart. In the Running server form, click a managed server to fill its current HTTP port. Login requires the password set when the store was created.
* Save, filter, duplicate or remove named profiles in **Connections**. Double-click to open one. Profiles in `%LOCALAPPDATA%\PulseDB\Studio\connections.json` contain connection metadata, including usernames and folder paths. Passwords and session tokens are excluded. Each workspace signs in separately. Removing a profile keeps the database.
* Use Ctrl+N for a new connection, Ctrl+1 for Connections, Ctrl+Tab to cycle workspaces and Ctrl+W to disconnect. Save SQL files and commit or discard drafts before closing a workspace.

Build with `pwsh -File .\scripts\build-studio.ps1 -Test` on Windows x64 with the Rust build prerequisites, Node/npm and a .NET 10 or later SDK. This publishes `target\PulseDB-Studio\PulseDB Studio.exe` and the portable zip under `target`. The optional test runs the app offscreen with disposable stores and profiles.

### Browser interface

Build the server with `--features ui` for the optional browser interface. The flash icon and version identify the local build. Its SQL editor, icons and styles ship inside the binary and work offline.

On Windows, after the release build, run `pwsh -File .\scripts\studio.ps1` from the repository root. The first launch asks you to choose a demo admin password and seeds a sample store under `%LOCALAPPDATA%\PulseDB\Studio\demo.db`. Later launches reuse it. Supply `-Store <directory>` to open an existing local store instead. Only one server can own a store. If it is already running, open its printed HTTP address. Use `-NoBrowser` to print the address without opening the browser.

### Workspace tools

Use **Query → [Search data](docs/studio.md#search-data)** (Ctrl+Shift+F) to find values across readable tables and nested JSON, then open a match by primary key. In the SQL editor, choose **[Preview impact](docs/studio.md#preview-sql-impact)** to review an UPDATE or DELETE and its related rows on a private snapshot. Both tools require a matching server build.

In an editable grid, **[Generate data](docs/studio.md#data-generator)** previews up to 64 synthetic rows with column rules and visible foreign keys. If another session changes your rows, **[Resolve conflicts](docs/studio.md#smart-conflict-resolution)** compares the original, draft and database values. Both workflows leave the final commit to you.

* **Users → New operator** creates a non-admin login without table grants. Use the existing grant controls to assign only the required access. **Effective access** compares the server-reported read, insert, update and delete rights of two logins. **Differences only** hides identical permissions. Tenant rules, column restrictions, expiry and account state still apply.
* **Compare** pins a result to the SQL tab and checks the original SELECT and parameters against it. Choose manual checks or watch every 3, 10 or 30 seconds. **Use latest** establishes a new baseline. Leaving Compare stops the watch. The baseline stays in memory until removed or the SQL tab closes. Results must come from one qualified table with its complete primary key, fit on a single page, and contain at most 1,000 rows and 1 MiB. Changes mean membership or values in this result changed. A row outside the filter or LIMIT can disappear without being deleted.
* **Sessions** lists currently valid logins, transport, selected database, running requests, idle time and open transactions. Select a row to inspect every active request on that login and its most recent SQL preview. **Live sessions** docks this view beside the editor, including during a query. Filter by user, database, SQL or state and sample every 1–10 seconds. Short requests can finish between samples. **Recent activity** keeps the last 60 samples in memory. Filter long-running requests by duration or sort idle transactions by age. **Capture diagnostics** freezes a JSON report of the filtered sessions and recent global counts. It includes usernames and database names and omits SQL text. **Waiting** and **Blocking** show group commit coordination and serialized migrations. Follow a link to inspect the other session and request. Group members may share one sync. This is not a row-lock graph. **Kill query** cooperatively cancels a specific request and discards its transaction if cancellation wins. **Disconnect session** invalidates that login and requests cancellation of its controllable work. Sealed writes finish. A client can log in again. Both actions require a separate human administrator session.
* The read-only `{"op":"sessions"}` command requires a non-agent administrator and an updated server. The aggregate monitoring grant alone does not grant access. Session IDs are local to the open store. HTTP logins remain until logout, expiry or revocation, even if a client disconnects unexpectedly. A session can have multiple concurrent read requests. The report is capped at 512 logins. Polling uses the existing access-audit rules on protected stores.
* SQL previews are limited to 512 bytes and cover parsed reads, DML, calls and prepared executions. String and numeric literals, booleans, nulls and bind variables appear as `?`. Other operations can show just their command name. SQL previews stay in memory and disappear when the session is released. **Activity** remains the separate audit view.
* **Follow foreign key** opens a referenced row in a new parameterized SQL tab. Right-click a linked cell or use Shift+F10. Continue following keys or choose **Back** to return to the original page and filter. Try `retail.orderitems.orderid` → `retail.orders.customerid` → `retail.customers`. This works for table browsing and simple unaliased selections from one qualified table. Composite references require every source column. Finish staged edits before following a key. Studio skips ambiguous results and blocks null, missing or unsafe keys.
* **Monitor** charts server-wide WAL frames/s, flushes/s, mean disk sync milliseconds per flush, queued writers, WAL size and pending webhooks. It requires monitoring access. Choose 1–10 second polling and up to five minutes of in-memory history. Hover to inspect samples, pause or clear chart history. Rates use elapsed time and counter deltas. A dash indicates missing data, including intervals with no syncs. Leaving Monitor ends the sampling session.
* **Database Navigator** groups readable tables by database. Select a table to browse data and inspect its keys, types, constraints and foreign references. The **+** button opens a database and table designer. Review its generated SQL in a tab before running it. A new empty database appears in the tree once it has a readable table.
* **SQL Editor** supports multiple tabs, local SQL files, completion (Ctrl+Space), find and replace (Ctrl+F), JSON parameters, Explain and cancellation. Ctrl+Enter runs the selection or the whole editor as one statement. Use Alt+N for another tab. The object inspector can draft parameterized INSERT, UPDATE and DELETE statements. Supply the intended parameter values before execution.
* **Results** supports page-local filtering, sorting, cell inspection and JSON view. CSV exports the visible rows on the current page with spreadsheet formula protection. **Export table** streams all accessible rows as NDJSON independently of editor filters. Use Chrome or Edge for direct file streaming.
* **Editable grids** appear when you browse a table with a primary key or run a direct `SELECT * FROM database.table` with an optional numeric LIMIT. Double-click a value or press F2, then Enter to stage it or Escape to cancel. Existing keys and generated fields are read-only. Add rows, stage deletions and undo individual rows from the grid. **Rollback** discards the local draft. **Commit** shows a review before sending one atomic batch of up to 64 rows. A stale guard rejects the whole batch. Finish or discard the draft before paging, running another query or changing tabs. Grid commits require the SQL session to be outside an explicit transaction.
* **Concurrency checks** use the database row version if present. Otherwise, Studio compares the original visible fields, including nulls. On tables wider than the 32-field guard limit, updates check the edited fields and deletes require a row version. Studio refuses unsafe numeric keys. If a reply is lost, retry the same operation while its receipt is retained or reload and verify the data. A local rollback cannot undo a commit that reached the server.
* **ER Diagram** shows readable tables and declared foreign keys within the selected database. Drag table headers, pan the canvas, zoom, fit or arrange. Select an edge or a reference in the sidebar to highlight its columns. **Related only** isolates a table and its immediate neighbors. Choose **View data** or **Build query** to continue from a selected table. Moving a card only changes the diagram.
* **Query Builder** generates a SELECT from up to eight tables. It suggests single-column foreign key joins and lets you choose INNER or LEFT joins and their endpoints. Choose projections, aliases, aggregates, filters, sort order, limit and offset. Nonaggregate columns are grouped automatically when an aggregate is selected. Filter values are sent separately as bound parameters. Review the SQL, open it in a new tab, run it or inspect its plan.
* **Execution plans** visualize the access method, joins, grouping and ordering available from PulseDB's EXPLAIN response. Select a step to inspect its properties or open the raw JSON. **Analyze query** executes the SELECT using the original parameters. Output counts and available timing measurements come from EXPLAIN ANALYZE. Costs are estimates, and timing is for the whole query.
* **Session scope** is shared across SQL tabs in one workspace, including transactions. Cancelling discards the current transaction. The last 100 statements and unsaved tabs live in memory until reload, disconnect or sign-out. Saving a SQL file saves the text only. Keep credentials out of SQL literals.

### Review a cascade delete

1. Sign in as an operator with access to the affected tables. Right-click a result cell on a row with a complete primary key and choose **Preview cascade delete**. Review the root, affected tables and individual rows. Each effect is marked **Delete** or **Set null**. Table selection and filtering only change the display. They never narrow the operation.
2. Select **Request approval**. This stores a plan without storing the preview's row images. The request expires after five minutes. A different administrator must approve it. On a store with a single administrator, use a separate operator to request the plan.
3. In the administrator workspace, open **Approvals → Review rows**. Check the full preview and select **Approve reviewed plan**. Approval alone never deletes the data.
4. As the original requester, reopen the row menu or **Approvals**. Review the plan again, select **Execute approved plan**, type `DELETE` and confirm. The engine rechecks the affected data, schema and requester permissions and consumes the plan once. Recheck the plan status and data if a reply is lost. Refresh any other open results.

The Studio review requires autocommit. The server requires full read and delete access to all deleted rows and full read and update access to rows whose keys are cleared. Restrictive references can block deletion. Studio refuses incomplete previews over 500 affected rows or 2 MiB of row details. This approval workflow is separate from direct SQL and existing grid edits. It adds no new permissions or storage format.

Run `node ui/management/studio-smoke.mjs target/release/pulsedb.exe` to test the workspace with a temporary store. The adjacent `admin-smoke.mjs` exercises result comparison, operator creation, permission differences, independent approval and execution on a disposable database. The `smoke.mjs`, `paging-smoke.mjs` and `webhook-smoke.mjs` checks use the same argument. Omit the .exe suffix on Linux.

## Run the console

Choose a **new** directory on a local disk and a unique password of 12–256 bytes. Use an account with private access to the directory. Provide `PULSE_PASSWORD` through your shell or secret manager. Do not pass passwords as command arguments. Initialization refuses an existing directory. Seeding is a one-time transaction. Rerun only the serve command on subsequent starts.

In Windows Command Prompt with `PULSE_PASSWORD` already set, run

```bat
cd target\package
set "PULSE_USER=admin"
set "STORE=retail-%RANDOM%-%RANDOM%.db"
pulsedb init "%STORE%" && pulsedb seed "%STORE%" && pulsedb serve "%STORE%"
```

In Linux Bash run

```bash
cd target/package
umask 077
export PULSE_USER=admin
read -rsp 'Admin password ' PULSE_PASSWORD && echo
export PULSE_PASSWORD
export STORE="$(mktemp -d)/retail.db"
./pulsedb init "$STORE" && ./pulsedb seed "$STORE" && ./pulsedb serve "$STORE"
```

Keep the directory path for later. The server prints a JSON line with `native` and `http` addresses. Open `http://` followed by the printed HTTP address. Sign in as `admin`. Choose **products** in the explorer or run a query with Ctrl+Enter. The server itself requires no bootstrap password at startup. Clear the variable from unnecessary processes.

Open a second terminal in the package directory, supply the same `PULSE_USER`, `PULSE_PASSWORD` and `STORE`, then use the printed native address. In cmd.exe use

```bat
set /p NATIVE=Native address from startup line
pulsedb-cli "%NATIVE%" "%STORE%\server.der" "SELECT * FROM Retail.Products"
pulsedb-cli "%NATIVE%" "%STORE%\server.der"
```

In Bash use

```bash
read -rp 'Native address from startup line ' NATIVE
./pulsedb-cli "$NATIVE" "$STORE/server.der" "SELECT * FROM Retail.Products"
./pulsedb-cli "$NATIVE" "$STORE/server.der"
```

The CLI takes one SQL statement or JSON command per line. Type `.quit` to exit. Try these against the seeded store.

```sql
USE Retail
SHOW TABLES
SELECT c.Name, SUM(o.Total) AS Revenue FROM Customers c JOIN Orders o ON c.Id = o.CustomerId WHERE o.Status = 'Completed' GROUP BY c.Name ORDER BY Revenue DESC
EXPLAIN DELETE FROM Customers WHERE Id = 1
```

The total is 39.99. The preview reports nine dependent and root records combined. No rows are removed by EXPLAIN. For JSON parameters paste this into the CLI after selecting Retail.

```json
{"op":"sql","sql":"SELECT Id, Name FROM Customers WHERE Metadata.address.country = @country","params":{"country":"LV"}}
```

Use **Cancel statement** in the SQL workspace or set a [statement deadline](docs/operations.md#statement-cancellation) through the API. Cancellation discards any active transaction. A commit that has crossed its cancellation boundary continues to completion. The [transaction benchmarks](benchmarks/transactions.md) compare independent inserts and conflicting keys across concurrent sessions.

Stop the server with Ctrl+C or SIGTERM on Unix. [Graceful shutdown](docs/operations.md#graceful-shutdown) stops admission, drains accepted commands and active webhook attempts, and checks the final WAL flush. Open private transactions are discarded. Wait for exit. Check the directory offline with `pulsedb check PATH`, then use `pulsedb serve PATH` to reopen it. Each start generates a new public certificate file and chooses new ports by default. Never copy a live directory as a backup.

### Explore a larger synthetic store

The [market example](examples/market.mjs) creates **6,001 records in 13 tables and collections** across `market` and `fulfillment`. This is a separate demo. Start with a new store using the steps above and omit the `seed` command. Run `init` once and then `serve`. From a second terminal in the package directory, supply the same private `PULSE_PASSWORD` and use the numeric HTTP port from that server.

Windows Command Prompt

```bat
set /p PULSE_HTTP_PORT=Demo HTTP port
node examples\market.mjs
```

Linux Bash

```bash
read -rp 'Demo HTTP port ' PULSE_HTTP_PORT
PULSE_HTTP_PORT="$PULSE_HTTP_PORT" node examples/market.mjs
```

Use Node 22 on the same host. The generator checks for an empty table list, inserts the linked data in one transaction, creates indexes and procedures and checkpoints the store. A failure during post-import setup can leave an initialized store. Use a fresh directory for another import. On subsequent starts just run `serve` on the existing directory.

Open the console and run this query to see orders with their customers and nested delivery details.

```sql
SELECT o.id AS order_id, c.name AS customer, c.city AS city, o.status AS status, o.total AS eur, o.placed AS placed, o.channel AS channel, o.delivery AS delivery
FROM market.orders o JOIN market.customers c ON o.customerid = c.id
ORDER BY order_id DESC LIMIT 100
```

For the next page, append `OFFSET 100` after `LIMIT 100`. Use a unique order for repeatable pages and a snapshot transaction if the data can change. Offset accepts nonnegative integers and is separate from cursor streaming. To check for matches without counting all rows, use `SELECT HAS_ROWS(*) AS found FROM market.orders WHERE id = @id`. A standalone ungrouped HAS_ROWS stops at the first visible matching row.

Expand **JSON** to see parcel tracking and the delivery window. In **Procedures**, select **Prepare call** for one of the three admin-only examples. Replace the parameters in Query with the matching JSON below, then select **Run SQL**.

| Procedure | Parameters | Result |
| --- | --- | --- |
| `market.find_order` | `{"orderid":12480}` | Order total, status and delivery details |
| `market.customer_profile` | `{"customerid":60}` | Customer name, city and nested profile for order 12480 |
| `fulfillment.job_status` | `{"job":480}` | Order reference, job state and workflow context |

You can also follow order 12480 through the sample with one command at a time.

```sql
CALL market.find_order(12480)
CALL market.customer_profile(60)
SELECT * FROM market.items WHERE orderid=12480
SELECT content FROM market.receipts WHERE id=12480
CALL fulfillment.job_status(480)
SELECT * FROM fulfillment.steps WHERE jobid=480
```

## Further checks

* [Release verification](docs/verification.md) records the platform checks, test counts and known gaps.
* [Operations and APIs](docs/operations.md) covers permissions, CLI commands, MCP, the receiver, recovery, Docker and troubleshooting.
* [Design and on-disk format](docs/architecture.md) covers isolation, authorization, relationships and crash boundaries.
* [Measurements](benchmarks/README.md) lists the original workloads and raw results. [Write benchmarks](benchmarks/writes.md) cover the updated coordinator. Run `target/package/pulsedb-bench 10000 200 4 5 256` for the four-client smoke run. Use backslashes on Windows.
* Run `cargo test --locked --test invariants`, `cargo test --locked --lib patch_restart` and `cargo test --locked --test protocol retry_survives_restart` for focused checks. Only test-created stores are deliberately damaged or terminated.

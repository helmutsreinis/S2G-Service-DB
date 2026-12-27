# S2G automation comparison

Start with the [latest Windows comparison](../../../benchmarks/automation-compiled.md) for all 15 cases and the [WSL2 write comparison](../../../benchmarks/automation-linux-writes.md) for Linux. To reproduce the Windows server profile, use the [compiled query options](#compiled-query-and-runtime-options) with `BENCH_PROFILE=1`, `BENCH_ADAPTIVE=1` and `BENCH_WAL_SYNC=fsync_writethrough`. Run the cold mode in separate fresh processes.

This optional .NET 10 console project links selected source files from a local S2G-Pulse-Web checkout. It starts PulseDB and PostgreSQL on loopback with fresh data directories and per-run credentials. The program accepts only the PulseDB executable and PostgreSQL bin directory. It never loads web configuration, resolves saved connections or starts a workflow listener.

Use a development account, a .NET SDK able to build net10.0, the .NET 10 runtime, a release PulseDB binary and TLS-enabled PostgreSQL 16 binaries including initdb and pg_ctl. The default S2G checkout is a sibling of the PulseDB directory. Override `S2GWeb` with the absolute path to the S2GPulseWeb.Web project directory if needed. The comparison uses the .NET driver projects in this tree. The local NuGet feed directory must exist. These examples use PowerShell in the repository root.

Both servers require TLS. The PulseDB driver pins the server certificate. [PgFixture](PgFixture.cs) generates a fresh CA and server certificate for 127.0.0.1 in the temporary fixture. Npgsql uses VerifyFull with that CA, without changing system trust. PostgreSQL accepts only the fixture user over loopback via a hostssl rule. The harness checks pg_stat_ssl, fsync and synchronous_commit before and after the PostgreSQL workload, outside the timed samples.

```powershell
$env:DATABASE_URL = $null
New-Item -ItemType Directory -Force drivers/dotnet/artifacts | Out-Null
cargo build --locked --release --bin pulsedb
$project = "drivers/dotnet/Automation"
dotnet restore $project --source https://api.nuget.org/v3/index.json
dotnet build $project --no-restore -c Release
$env:PULSE_BENCH_FIRST = "pulse"
dotnet drivers/dotnet/Automation/bin/Release/net10.0/Automation.dll target/release/pulsedb.exe "C:/Program Files/PostgreSQL/16/bin"
```

Omit `PULSE_BENCH_FIRST` to run PostgreSQL first. Repeat in fresh processes and alternate the order. The harness enables PulseDB adaptive group commit by default. Set `$env:BENCH_ADAPTIVE = "0"` for the server default. Both modes sync before acknowledgment. The program prints a JSON `SAMPLE` per timed operation, `WRITES` for PulseDB counter deltas measured outside the timer and `SQL` for direct dialect matches. All nine dialect checks and both editor graph paths must pass. Failures cause a nonzero exit.

To reproduce the [TLS comparison](../../../benchmarks/automation-tls.md), run the executable six times after building, in this order.

```powershell
foreach ($i in 0..5) {
    $env:BENCH_ADAPTIVE = if ($i -in 0, 5) { "0" } else { "1" }
    $env:PULSE_BENCH_FIRST = if ($i % 2 -eq 0) { "pg" } else { "pulse" }
    dotnet drivers/dotnet/Automation/bin/Release/net10.0/Automation.dll target/release/pulsedb.exe "C:/Program Files/PostgreSQL/16/bin"
    if ($LASTEXITCODE) { throw "Trial $i failed" }
}
```

## WAL durability comparison

The [tracked save and tail latency comparison](../../../benchmarks/automation-tail.md) uses the same five write cases. Each `SAVE` record splits the 100 timed tracked updates into context creation, lookup including materialization and tracking, property edits and `SaveChangesAsync` including automatic change detection. Stage times exclude context disposal. End-to-end `SAMPLE` times include it. Stage percentiles describe different observations and cannot be summed. Use the same instrumented `Automation.dll` with both driver builds.

The [group commit and driver comparison](../../../benchmarks/automation-groups.md) uses this same write-only workload. To repeat the paired controls, keep the previous server and its entire managed output directory separately. Use the previous driver with the previous server and the updated driver with the updated server. Leave `linux-wal-reserve` disabled on both builds. The updated harness captures apply, event, encode, publication and wait counters outside the measured interval.

The [write comparison](../../../benchmarks/automation-wal.md) uses the same service, seed and five write cases on Windows/NTFS and Linux/ext4. Use a fresh shell and set `BENCH_WRITES_ONLY=1` and `BENCH_ADAPTIVE=1`. On Linux set `TMPDIR` to an existing private ext4 directory and confirm it with `findmnt -T "$TMPDIR"`. Run as an ordinary user. Each invocation starts new private stores under the temporary directory.

`BENCH_WAL_SYNC=default` leaves PostgreSQL's method unset. The other accepted values are `fsync_writethrough`, `fdatasync` and `fsync`, subject to platform support. The harness executes `SHOW wal_sync_method;` before and after the main workload and rejects an unexpected setting or a change between checks. It also checks encrypted connections, fsync, synchronous_commit and full_page_writes. The `WAL` lines record the effective method. Only the disposable PostgreSQL server receives the override. Default PulseDB builds use `sync_all` on the primary WAL.

Run the executable twice per pair in the following order. The override is `fsync_writethrough` on Windows and `fsync` for the extra Linux control.

| Pair | PULSE_BENCH_FIRST | First BENCH_WAL_SYNC | Second BENCH_WAL_SYNC |
|---|---|---|---|
| 1 | pulse | default | override |
| 2 | pg | override | default |
| 3 | pulse | override | default |
| 4 | pg | default | override |

This mode skips the timed reads and query builder, retains correctness checks and automatically includes the two independent lease cases. Unset `BENCH_WRITES_ONLY` and `BENCH_WAL_SYNC` to restore the usual full workload and platform default.

For a separate tail latency check, set `BENCH_LONG_WRITES=1` with the write-only settings. This raises tracked saves from 100 to 1,000 and both four-writer cases from 240 to 2,400. The single-writer lease cases keep their original counts. The harness verifies all counters and both ownership fences. Unset `BENCH_LONG_WRITES` for standard comparisons.

The [Linux indexed-write comparison](../../../benchmarks/automation-linux-writes.md) uses the standard and longer workloads plus a separate pool startup control. Set `BENCH_WARM_POOL=1` only for that control and leave `BENCH_LONG_WRITES` unset. Immediately before counter warm-up, the harness holds four open EF connections concurrently and returns all four to each provider's pool. The `POOL` record includes the elapsed time for this step. No mutations are issued during pool setup. This option is off by default.

Each four-writer `LANES` record shows the first timed operation on each lane and the p99 of subsequent operations. The ordinary `SAMPLE` figures still include the first operations. Each PulseDB `SYNC` record gives the number of flushes in disjoint latency buckets with upper bounds of 1, 2, 4, 8, 16, 32 and 64 ms, followed by overflow. The histogram must sum to the measured flush count. A single flush may serve multiple operations.

For the [reserved WAL experiment](../../../benchmarks/automation-wal-space.md), build the Linux server with `cargo build --locked --release --bin pulsedb --features linux-wal-reserve`. Keep the same .NET harness and PostgreSQL settings. The feature changes only the Linux primary WAL path. It reserves zero-initialized blocks beyond EOF and uses fdatasync for appends. Use a separate target directory for an unmodified control binary or copy it before rebuilding.

## Optional performance probes

Set `$env:BENCH_PROFILE = "1"` before the loop for the [optimization run](../../../benchmarks/automation-perf.md). This adds two experiments after both standard workloads complete. Leave it unset for the original 13 cases.

* Four separate lease keys are renewed first by one caller and then by four concurrent callers with one key per caller. Each phase has 12 warm-ups and 240 timed calls per database. All calls use the linked S2G lease service. Owner and fence readbacks must match all renewals, including warm-ups.
* PulseDB runs EXPLAIN ANALYZE for a count, a grouped count with sum and an indexed left join with all mapped columns. Each query has five warm-ups followed by 40 samples of the server's elapsed_us field. These probes exclude client work and use independently written queries to measure the relevant engine operations.

See the [tracked workflow comparison](../../../benchmarks/automation-relations.md) for paired release results, allocation measurements and the effect of running each provider first.

## Cold workflow comparison

The [key conversion and tracking benchmark](../../../benchmarks/automation-keys.md) includes a separate mode for the first 40 tracked personal workflow loads after seeding. Both providers use the same query and synthetic data. Each call creates and disposes a context. With the default LINQ path the first call includes query compilation. Database initialization, seeding, opening the initial pooled connection and model initialization have already occurred. No warmup loads are discarded.

Use the same TLS, durability and fixture arguments as the regular run. Set `BENCH_COLD_PERSONAL=1` for the diagnostic process only. Alternate `PULSE_BENCH_FIRST=pulse` and `PULSE_BENCH_FIRST=pg` across fresh processes. This mode skips other workloads. It emits one `COLD` JSON record per provider including all timings, the first load, nearest-rank percentiles and process-wide allocated bytes. The allocation counter includes framework and background allocations. It is not retained memory. Clear `BENCH_COLD_PERSONAL` before running the standard 15 workloads.

## Compiled query and runtime options

[The compiled query comparison](../../../benchmarks/automation-compiled.md) uses the same linked models and workload. `BENCH_QUERY_MODE` selects the personal list path for **both** providers.

| Value | Behavior |
|---|---|
| `linq` (default) | Ordinary tracked Include and ToListAsync. |
| `compiled` | Create the EF compiled delegate ahead of time. The first call compiles the executor. |
| `prepared` | Invoke the compiled delegate once without enumerating. EF constructs the materializer during initialization. No list is loaded before timing. |

The opt-in `WorkflowServer` build property enables server garbage collection and disables tiered compilation for the benchmark executable. JIT compilation then spends more time optimizing code on first use. Both providers share the same process settings. The default executable and the driver packages retain their usual settings.

After the restore above, build two separate outputs in PowerShell.

```powershell
dotnet publish drivers/dotnet/Automation -c Release --no-restore -o .run/automation-default
dotnet publish drivers/dotnet/Automation -c Release --no-restore -p:WorkflowServer=true -o .run/automation-server
```

The optional Windows ReadyToRun profile adds native code for eligible methods at publish time. It requires the runtime-specific restore and compiler pack. EF still constructs the query executor at runtime.

```powershell
dotnet publish drivers/dotnet/Automation -c Release -r win-x64 --self-contained false -p:WorkflowServer=true -p:PublishReadyToRun=true -o .run/automation-ready
```

Use the same server executable and PostgreSQL bin directory for each run. Use the environment flags in the [reproduction instructions](../../../benchmarks/automation-checkpoint.md#reproduction) and remove any process overrides of .NET tiering or GC. Use `linq` for the default output and `prepared` for the server output. Swap these two modes for controls that isolate the runtime from the query change. The `HOST` line reports the observed GC mode and the runtime configuration for tiering.

`INIT` includes the database setup, fixture inserts and count checks for that provider. `PREPARE` is separate. In cold mode, `first_ms` measures the first load and `samples` contains all 40 timings. `inclusive_first_ms`, `inclusive_p95_ms` and `inclusive_per_second` charge preparation to the first request. Neither set includes fixture setup. GC pause time and allocation deltas are process-wide.

## Scope

* [ApplicationDbContext](ApplicationDbContext.cs) maps six workflow tables with a reduced model. S2G's lease service, workflow and execution records, nodes, links and canvas assets are linked from source. Identity, organizations and the full application context stay outside the test. The SQL Server editor DTOs are represented by [minimal local types](EditorTypes.cs).
* [FixtureQueryNode](FixtureQueryNode.cs) connects the real query builder to the real PostgreSQL query service or a pooled PulseDB ADO.NET connection. Both branches verify the signed structured payload through S2G's applier and use its parameter coercion and output shaping. The PulseDB adapter passes the generated fixture SQL unchanged, including simple lowercase quoted identifiers and explicit backslash LIKE escapes. Use explicit aliases for joined columns. There is no general PostgreSQL translator or arbitrary SQL input.
* [Workload](Workload.cs) exercises claims, renewals, fencing, rollback, cleanup, SQL dialect samples, query shapes taken from WorkflowService and WorkflowExecutionService, and concurrent counters. The multi-query graph loader uses tracking in a fresh context and one stable snapshot.
* S2G itself uses EF Core 9. This project compiles the linked sources against EF Core 10. It does not install a provider into the web app, register a production node or run the entire scheduler. See the [measurements and compatibility limits](../../../benchmarks/automation-upgrade.md).

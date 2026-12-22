# S2G automation comparison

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

For the [reserved WAL experiment](../../../benchmarks/automation-wal-space.md), build the Linux server with `cargo build --locked --release --bin pulsedb --features linux-wal-reserve`. Keep the same .NET harness and PostgreSQL settings. The feature changes only the Linux primary WAL path. It reserves zero-initialized blocks beyond EOF and uses fdatasync for appends. Use a separate target directory for an unmodified control binary or copy it before rebuilding.

## Optional performance probes

Set `$env:BENCH_PROFILE = "1"` before the loop for the [optimization run](../../../benchmarks/automation-perf.md). This adds two experiments after both standard workloads complete. Leave it unset for the original 13 cases.

* Four separate lease keys are renewed first by one caller and then by four concurrent callers with one key per caller. Each phase has 12 warm-ups and 240 timed calls per database. All calls use the linked S2G lease service. Owner and fence readbacks must match all renewals, including warm-ups.
* PulseDB runs EXPLAIN ANALYZE for a count, a grouped count with sum and an indexed left join with all mapped columns. Each query has five warm-ups followed by 40 samples of the server's elapsed_us field. These probes exclude client work and use independently written queries to measure the relevant engine operations.

## Scope

* [ApplicationDbContext](ApplicationDbContext.cs) maps six workflow tables with a reduced model. S2G's lease service, workflow and execution records, nodes, links and canvas assets are linked from source. Identity, organizations and the full application context stay outside the test. The SQL Server editor DTOs are represented by [minimal local types](EditorTypes.cs).
* [FixtureQueryNode](FixtureQueryNode.cs) connects the real query builder to the real PostgreSQL query service or a pooled PulseDB ADO.NET connection. Both branches verify the signed structured payload through S2G's applier and use its parameter coercion and output shaping. The PulseDB adapter passes the generated fixture SQL unchanged, including simple lowercase quoted identifiers and explicit backslash LIKE escapes. Use explicit aliases for joined columns. There is no general PostgreSQL translator or arbitrary SQL input.
* [Workload](Workload.cs) exercises claims, renewals, fencing, rollback, cleanup, SQL dialect samples, query shapes taken from WorkflowService and WorkflowExecutionService, and concurrent counters. The multi-query graph loader uses tracking in a fresh context and one stable snapshot.
* S2G itself uses EF Core 9. This project compiles the linked sources against EF Core 10. It does not install a provider into the web app, register a production node or run the entire scheduler. See the [measurements and compatibility limits](../../../benchmarks/automation-upgrade.md).

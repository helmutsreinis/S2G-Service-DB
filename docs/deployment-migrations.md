# Deploying schema changes with PulseDB

**Run one migration job per store before rolling out application instances.** Give that job a dedicated administrator session. Keep checkout, workers and web servers on their normal restricted accounts. Preserve the old application's read and write paths until you have explicitly closed its rollback window.

A database upgrade has three separate decisions. The **application version** determines the SQL a client sends. The **migration version** identifies the sequence of schema changes in one store. The **checkpoint format** determines which PulseDB binaries can read that store. Migration 4 does not mean PC04. See the [PC17 contract](pc17.md) before changing server binaries. This exercise changes application schema using existing engine features.

## Run the rehearsal

In the portable Studio package, open PowerShell in the extracted folder and run `node tests/deployment-migrations.mjs .\pulsedb.exe`. The EF example and source links refer to the full repository.

From the repository root with Node.js 22+ and a release server, run the command below. Supply the executable path only. On Unix omit the .exe suffix. If needed, build the binary with `cargo build --locked --release --bin pulsedb`.

```powershell
node tests/deployment-migrations.mjs target/release/pulsedb.exe
if ($LASTEXITCODE -ne 0) { throw "Migration rehearsal failed" }
```

The [test](../tests/deployment-migrations.mjs) creates a fresh temporary store with random credentials. The [server helper](../tests/webhook-server.mjs) checks the loopback address and manages the child process. The test accepts no store, network endpoint, or application connection string. It kills its own test server once after a successful migration. It deletes its temporary store and both copies on exit. The [release workflow](../.github/workflows/verification.yml) runs it against the release server on Windows and Linux. For a real release, also exercise the exact release migrations and both real application versions against an isolated, representative copy.

### What changes in the rehearsal

| Gate | Ledger | State and evidence | Decision |
| --- | --- | --- | --- |
| Baseline | 1 | Orders 1 and 2 have duplicate reference A. Order 1 has legacy note “keep”. Offline backup passes integrity check. | Preserve this copy. |
| Expand | 2 | Two administrator sessions submit the same version. One reports applied and one reports already applied. Existing order 1 gets standard delivery. | Old clients can remain active. |
| Mixed versions | 2 | The old SQL inserts order 3 without specifying delivery. The default supplies standard. The new SQL sets order 1 to express. Old code updates its note without losing express delivery. | A code-only rollback still works for these queries. |
| Validation fails | 2 | Duplicate A fails a dry run. The test intentionally submits the real version 3 anyway. Statement two fails, the new reviewed column is absent and history stays at 2. | Stop rollout. Do not ignore the failure. |
| Repair | 3 | After restart, replay of version 2 is a no-op. The fixture changes order 2's reference to B. Validation succeeds, then the unchanged version 3 publishes. A duplicate insert is rejected. | Allow new code to rely on uniqueness. |
| Process death | 3 | After the successful reply, the test kills the server before its explicit checkpoint. Reopen checks the repair, enforcement and ledger. Identical replay returns false. | Recovery passes for this boundary. |
| Contract | 4 | Drop legacy_note. The old SELECT now returns INVALID. The new SELECT still reads express. A checkpoint, offline check, reopen and replay of all four versions succeed. | Earlier code can no longer run unchanged. |
| Restore drill | 1 on a separate copy | Old SQL works. Order 1 again says “keep”. Order 3 is missing. Reapplying version 2 produces standard delivery, not the later express selection. The upgraded store still has three rows. | The backup can recover the baseline only. |

The rehearsal also checks DENIED for the application trying to migrate, INVALID for a data update inside a migration, and MIGRATION_MISMATCH for both a version gap and a whitespace-only change to applied SQL. Two simulated clients use a restricted checkout login. They represent two SQL contracts, not separately deployed web services. The test interleaves their operations and races two deployers. It does not simulate physical power loss or a multi-node failover.

## How to ship the change

### 1. Prepare an immutable release

- Inventory every store and every dependent application, worker, report, scheduled job, integration and rollback binary. Record the expected store identity, current ledger head, target head and minimum supported app version. A logical database name alone cannot identify the store.
- Choose one ordered migration series per store. The ledger spans all logical databases in the directory. Separate services need coordinated version allocation or separate stores. Never let unrelated contexts each claim version 1.
- Review generated statements against the pinned server and provider. Include exact migration inputs and their versions in the release artifact. Preserve prior releases. Reformatting a SQL string, changing case within it or reordering statements changes the checksum.
- Mark every drop, rename, narrowing conversion, new required value and new constraint as a possible compatibility break. An added UNIQUE constraint can break old writes even if it leaves every column intact. Test the old writer with representative values.
- Define stop conditions before rollout. Include failed integrity checks, unexpected history or schema, failed business invariants, insufficient space, rising write latency, conflicts and recovery time exceeding your maintenance budget. Agree who can approve repair or restore.
- In CI, test both a clean install and a populated upgrade from each supported prior release. Include duplicates, nulls, maximum lengths, relationships, concurrent writes, large objects and the largest expected tables. Run the exact same artifact a second time and check for zero additional versions.

### 2. Establish the starting state

Use a dedicated authenticated administrator session. In Studio run these SQL statements separately. Save the results in the deployment record with the server build, application build, operator, time and backup identifier. Keep credentials and sensitive row contents out of logs.

```sql
SHOW DATABASES;
SHOW TABLES;
SHOW MIGRATIONS;
DESCRIBE TABLE shop.orders;
SELECT COUNT(*) AS n FROM shop.orders;
SELECT ref, COUNT(*) AS n FROM shop.orders GROUP BY ref;
```

Inspect the grouped counts for values above one. For large tables use the engine's full constraint validation instead of inferring uniqueness from a page of results. For the fixture, run the order queries only after version 1. Also inspect indexes with the native command `{"op":"indexes","table":"shop.orders"}`. Compare the expected key, types, nullability, constraints, defaults and indexes with the live definitions. Compare the entire ledger prefix, including names and checksums. A matching ledger alone cannot detect an administrator's later manual DDL.

**For imported PostgreSQL data**, inspect the mapped PulseDB names and actual schema first. The import manifest is separate from the migration ledger. Imported tables can exist with an empty ledger. A generated initial migration can collide with them. Rehearse a reviewed baseline on a copy. Guarded creation must match the existing definition. Never insert imaginary history or blindly skip a migration. Check mapped text and JSON fields, generated keys, missing triggers, grants and unsupported policies explicitly. A PostgreSQL migration history does not transfer into PulseDB's ledger.

### 3. Prove you can recover

For the conservative offline procedure, drain requests, background jobs and other writers. Stop the server cleanly and wait for exit. Use new empty destination paths. The following commands illustrate the same backup and recovery-copy sequence exercised by the test. Stop at any nonzero exit.

```powershell
$server = ".\target\release\pulsedb.exe"
function Invoke-PulseStoreCommand {
    & $server @args
    if ($LASTEXITCODE -ne 0) { throw "PulseDB store operation failed" }
}
Invoke-PulseStoreCommand check $store
Invoke-PulseStoreCommand backup $store $backup
Invoke-PulseStoreCommand check $backup
Invoke-PulseStoreCommand backup $backup $rehearsal
Invoke-PulseStoreCommand check $rehearsal
```

Set the three absolute paths before use. Protect the backup like the live data. Leave it untouched after verification. Inspect pending schema jobs before reopening any copy. Serving a restored store can resume eligible jobs automatically. Isolate outbound integrations, webhook delivery, audit export and scheduled processing before opening a clone. Verify a login and representative reads in isolation. Record elapsed backup and restore times. Never file-copy a running store. After restart discover the new listeners and securely refresh native certificate trust.

For a large system, reserve disk and memory for the old and new representations, temporary work, WAL growth, indexes, checkpoints and independent backups. Measure peak usage on a realistic clone. If continuous availability is required, plan the backup and deployment window separately. This offline rehearsal includes downtime.

### 4. Publish one version at a time

Submit a native command or authenticated API request through the release runner. This example matches version 2 of the rehearsal. It assumes the fixture's exact version 1. Do not send JSON to the SQL editor.

```json
{
  "op": "migrate",
  "version": 2,
  "name": "delivery",
  "statements": [
    "ALTER TABLE shop.orders ADD COLUMN delivery TEXT NOT NULL DEFAULT 'standard'",
    "CREATE INDEX by_delivery ON shop.orders(delivery)"
  ]
}
```

- The [engine](../src/ddl.rs) accepts consecutive versions 1 through 4096. Use a valid identifier as the name and fully qualify tables. Send 1–128 schema statements. The serialized statement array must fit within 1 MiB. Keep within transport limits too.
- The server publishes the schema changes and that version's ledger entry atomically. If a release contains five versions and the fifth fails, the first four can already be durable. Re-read history. Never assume that the release as a whole rolled back.
- Success includes `applied: true` and the migration record. Repeating the same version, normalized name and serialized statements returns `applied: false`. Check the expected schema in both cases. Record the version, name, checksum, commit sequence, elapsed wall time and success result. Distinguish preparation time from full deployment time.
- Run outside any user transaction. A ledger migration cannot include INSERT, UPDATE or DELETE data repairs. A deliberately destructive schema statement can still remove data. Review statements individually.
- Serialize the entire rollout through the deployment system using the store identity. Server serialization alone cannot coordinate traffic shifts, data repair, feature flags or old clients. Parallel identical submissions are a recovery property, not the rollout strategy.

### 5. Roll out compatible code

Deploy a small cohort first. Let version 1 keep issuing explicit column lists. The database supplies a default for delivery. Version 2 reads the new column and writes only the values it owns. The rehearsal verifies that an old update to legacy_note preserves express delivery. In your own app, exercise ORM saves, cached statements, serializers, inserts, retries and background workers. Avoid ordinal reads of SELECT * and inserts that depend on the full physical column order.

If changing representation, add the new column first. Ship code that can read the original during transition and maintain both representations atomically where required. Repair historical rows in small, restartable batches keyed by a stable primary key. Use version or original-value guards so a backfill cannot overwrite a newer write. Advance a durable cursor only after confirmed writes. Re-read after ambiguous replies, recheck missed rows and compare both representations before switching reads. Keep dual writes throughout the old-client rollback window.

For order 2, the test changes reference A to B because the fixture defines that as correct. In real data, require an approved mapping. An order reference may also exist in receipts, payment systems and external events. Never resolve a duplicate by deleting an arbitrary order.

### 6. Validate and enforce

A schema validation job reads a snapshot and leaves the ledger alone. Use one administrator identity for submission and polling. The test sends the first command and polls the second with the actual returned job number.

```json
{"op":"start_validation","sql":"ALTER TABLE shop.orders ADD CONSTRAINT uq_ref UNIQUE (ref)"}
```

```json
{"op":"schema_job","job":17}
```

Wait for a terminal state. Stop on failure or interruption. A successful dry run reserves no values. A concurrent writer can introduce another duplicate before enforcement. Keep the final migration authoritative. In the example the first attempt adds reviewed, then tries to enforce uniqueness. The duplicate invalidates both steps. After repair and revalidation the exact same version succeeds. Confirm actual enforcement with a safe test on a clone.

For large tables consider [online schema work](migrations.md#online-row-rewrites). An eligible standalone job runs separately from the migration ledger. Track its ID and expected final definition in deployment records. Check the current schema, job state, administrator, auto-resume policy and ledger before resubmission. Never assume completion records an EF migration. Avoid applying the same unguarded DDL again through EF. Use a documented reconciliation path for the exact operation, or choose the ledger path from the outset. Limit concurrent schema work and watch temporary storage, write latency, conflicts and checkpoint activity. Jobs can still conflict or briefly delay writers.

### 7. Close the rollback window deliberately

Keep the previous binary deployable while the schema remains compatible. Confirm all old app instances, workers, scheduled tasks, reports and delayed jobs have moved off legacy_note. Confirm the new path under real traffic, archive any required history, take a fresh verified backup and obtain approval for the destructive release. Only then submit version 4. It is intentionally a separate release decision.

The rehearsal's old query selects legacy_note by name. After the drop it returns INVALID for an unknown column on this server. Other schema operations can report COLUMN_NOT_FOUND. Verify the actual schema before diagnosing a generic error. The new query still succeeds. Once this boundary is crossed, rolling back just the app breaks the old query. Adding a replacement column later cannot recreate its historical contents.

## .NET 10 and EF Core

For an interactive offline release, [Studio discovery](studio.md#discover-ef-core-10-migrations) loads the compiled migration series, translates it through the same provider planner and compares the selected target to the store ledger. Choose either Studio or your deployment job to own a given rollout. If Studio applied the target, the same provider series should find those versions already applied. The [interoperability fixture](../drivers/dotnet/StudioDiscoveryTests/Program.cs) exercises both directions.

Use the [PulseDB provider](../drivers/dotnet/README.md#ef-core-10) with a dedicated migration executable in the release pipeline. Keep its credentials out of the web app. Use a fresh context with its connection initially closed. The code below assumes a configured, certificate-pinned administrator pool and the application's real migration assembly. Use an explicit target when the assembly already contains a future destructive migration.

```csharp
using Microsoft.EntityFrameworkCore;
using PulseDB.EntityFrameworkCore;

var options = new DbContextOptionsBuilder<OrdersContext>()
    .UsePulseDB(migrationPool).Options;
await using var db = new OrdersContext(options);
var before = (await db.Database.GetAppliedMigrationsAsync(ct)).ToArray();
// Target must exist in the application assembly. Let errors fail the job.
await db.Database.MigrateAsync("AddDelivery", ct);
var after = (await db.Database.GetAppliedMigrationsAsync(ct)).ToArray();
if (!after.SequenceEqual(approvedMigrationIdsThroughAddDelivery))
    throw new InvalidOperationException("Unexpected migration history");
```

The example is an integration pattern. The executable provider fixture uses its own migration names in [EfTests](../drivers/dotnet/EfTests/Program.cs). The [provider](../drivers/dotnet/PulseDB.EntityFrameworkCore/Ledger.cs) orders migration IDs, translates Up operations and uses the native store ledger. A target behind the applied head is rejected. Roll back application code without asking its older provider to migrate the store on startup.

Use EnsureCreated for disposable initialization when appropriate. For evolving schemas start with migrations and keep one lineage. Do not mix EnsureCreated with migrations on the same tables. Arbitrary SQL migration steps, automatic downgrade, script export and snapshot comparisons are unsupported. Translate PostgreSQL-specific migrations into supported PulseDB operations and test them on a separate store. The native example and EF fixture are independent series. Never point them at each other's store.

To repeat provider coverage, pack the three local packages using the [driver build instructions](../drivers/dotnet/README.md#build-and-install) and run from drivers/dotnet with a matching release executable.

```powershell
dotnet run -c Release --project EfTests -- ..\..\target\release\pulsedb.exe
```

## Release gates and recovery decisions

| Signal | Operator response | Resume when |
| --- | --- | --- |
| Store ahead of artifact, missing version or MIGRATION_MISMATCH | Stop. Compare the immutable release artifacts with SHOW MIGRATIONS and confirm the store identity. Do not edit history. | The expected lineage is known and the next release contains that exact prefix. |
| DENIED | Check the deployment identity and scope. Keep migration authority away from application accounts. | A dedicated authorized administrator session is available. |
| DUPLICATE_KEY, failed check or missing parent | Keep the prior app available if compatible. Identify offending records on a protected copy, approve the repair and run it separately. | Dry run passes, affected writers are compatible and the same migration is ready to retry. |
| CONFLICT | Re-read the ledger and schema. Retry the whole unchanged operation with bounded backoff. Reduce competing writes after repeated conflicts. | State matches the expected prefix, and retry budget remains. |
| Timeout, lost reply or process failure | Treat outcome as unknown. Reconnect, query history and compare the exact version, name and checksum. Inspect job state for background work. | Matching entry and verified schema mean continue. Absent entry and unchanged prefix allow identical replay. Divergence requires investigation. |
| Application regression during expansion | Disable new functionality and route traffic back to the tested old app. Keep the compatible expanded schema. | Old reads, writes and background processing succeed. |
| Regression after destructive changes | Stop affected writes. Prefer a new forward migration and restore missing values from an authoritative source. | Both data and application compatibility are verified. |
| Corrupt store or irreversible data loss | Preserve the failed store. Restore into a different directory, reconcile post-backup writes and verify business invariants before switching traffic. | Approved recovery point, current grants, reconciled events, successful checks and one active writer destination. |

### Deployment job outline

```text
Acquire exclusive deployment ownership for this store
Verify server build, connected store, approved backup and expected history prefix
For each version up to the approved release boundary
    Submit the exact migration or verify a matching recorded version
    On uncertain result, reconnect and reconcile before retry
    Verify history, schema and business checks
    Stop on a failed gate
Start the new cohort with normal application permissions
Observe old and new reads, writes and error rates
Promote or revert the application cohort
Record the result and release deployment ownership
Schedule removal of obsolete fields as a later release
```

Record timings for each gate independently. Include the longest database operation, time with writes paused, pending jobs, observed writer latency, error counts, rows repaired and verified, backup age, actual restore time and number of unreconciled writes. Do not equate an individual ALTER timing with downtime.

### Recovery acceptance checklist

1. Fence the original writer and keep the latest files for investigation. Stop consumers that could replay payments, messages or webhooks.
2. Select a verified recovery point. Obtain explicit acceptance of the possible data loss interval. Preserve an independent copy before any recovery attempt.
3. Check integrity offline, then open a recovery copy in isolation with a compatible binary. Inspect schema jobs, ledger, schema definitions, indexes, current permissions and credentials. Refresh trusted certificates after restart.
4. Compare authoritative order IDs, customer relationships, monetary totals, payment receipts and pending deliveries across the recovery interval. Account for updates and deletes as well as inserted rows. A matching row count alone proves very little.
5. Reconcile from a trusted source using idempotent application operations. Never replay a payment or notification simply because its local receipt is missing. Escalate unresolved discrepancies.
6. Verify old and new application contracts as appropriate, direct one cohort to the recovered store, verify it, then reopen remaining traffic. Keep the original fenced until recovery is signed off.

## Local verification record

Windows x64, local release executable, synthetic data only. The six [deployment rehearsal](../tests/deployment-migrations.mjs) gates above passed. The separate .NET run used .NET 10.0.16 and the locally built PulseDB.EntityFrameworkCore 0.1.0-preview.22 package. Selected observations from this single run follow.

| .NET operation | Observed time |
| --- | ---: |
| Validate uniqueness using an existing index on 100,000 rows | 34.9 ms |
| Install a new unique index on 100,000 rows with 20 writes | 243.8 ms |
| Online row-version backfill on 100,000 rows including pause and resume | 1,082.8 ms |

The full EF integration run passed, including targeted migration, duplicate repair, downgrade rejection, drift detection and recovery after killing a server during a 100,000-row backfill with a pending import. A separate mixed foreign-key workload in that run lasted 240.01 seconds with two readers and four writers. It reported 1,789,952 parent and 5,368,064 child row writes, zero reported write conflicts and 14.09 ms p99 batch latency. This is a workload measurement, not a four-minute migration or a guarantee of uninterrupted writes during every DDL operation.

These numbers are examples for sizing a rehearsal. Storage, row width, indexing, background load and deployment topology affect the result. The application experiment used synthetic orders. It did not migrate any configured source, run a live traffic cutover or certify a particular application's migrations. Test the actual release on the deployment filesystem before scheduling a maintenance window.

For implementation details see [schema operations](migrations.md), [server operations](operations.md), [format compatibility](pc17.md) and [concurrent rewrite measurements](../benchmarks/rewrite.md).

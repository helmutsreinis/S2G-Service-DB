# PulseDB for .NET 10

Three optional preview packages connect to the loopback Rust server. **PulseDB.Client** exposes async network operations and typed records. **PulseDB.Data** adds ADO.NET and brings in the client as a NuGet dependency. **PulseDB.EntityFrameworkCore** adds an EF Core 10 relational provider on top of Data. All three use the native Rust server and target `net10.0`.

The optional [automation comparison](Automation/README.md) runs selected S2G workflow code against disposable PostgreSQL 16 and PulseDB stores. See the [latest 15-workload TLS benchmark](../../benchmarks/automation-compiled.md), [Linux writes](../../benchmarks/automation-linux-writes.md) and [SQL compatibility checks](../../benchmarks/automation-upgrade.md#correctness-and-compatibility).

## Preparing a collection query

Use [PulseCompiledQuery.Prepare](PulseDB.EntityFrameworkCore/PulseCompiledQuery.cs) at application initialization for a frequent, parameterized EF query. EF compiles the query and its materializer for the supplied model when the delegate is invoked. Preparation constructs the async enumerable without requesting a row. It does not prepare a server statement or load an entity graph.

```csharp
using Microsoft.EntityFrameworkCore;
using PulseDB.EntityFrameworkCore;

// Keep the delegate with this model. Dispose the setup context.
Func<AppDb, string, IAsyncEnumerable<Workflow>> personal;
await using (var setup = await factory.CreateDbContextAsync(ct))
{
    personal = PulseCompiledQuery.Prepare(setup, "compile",
        (db, owner) => db.Workflows.Include(w => w.Nodes)
            .Where(w => w.OwnerId == owner && w.OrganizationId == null)
            .OrderByDescending(w => w.UpdatedAt));
}

// Use a separate live context per request. Pass the real owner on every call.
await using var requestDb = await factory.CreateDbContextAsync(ct);
var workflows = new List<Workflow>();
await foreach (var workflow in personal(requestDb, ownerId).WithCancellation(ct))
    workflows.Add(workflow);
```

Use a simple scalar argument and ordinary translatable LINQ. Keep request data out of closures. As with other EF compiled queries, create a separate delegate for each EF model and provider. Tracking, identity resolution, transactions and cancellation follow the executing context and query. The helper leaves application JIT and garbage collection settings unchanged. Test runtime settings at the executable level. See the [S2G measured trade-offs](../../benchmarks/automation-compiled.md).

## EF relationship materialization

Tracked queries with a single non-nullable GUID key can look up an entry in EF Core's existing typed identity map. A missing child of a left join remains absent. Composite keys and standalone identity resolution keep the general path. For EF's built-in GUID and double text converters, compact ADO.NET readers reuse parsed values while the reply marks a cell unchanged. Noncanonical GUID strings keep the normal CLR parser fallback. Custom value converters retain their own conversion expressions.

EF Core 10 can perform fixup both while changing state and in its subsequent query notification. PulseDB keeps the first pass. For simple snapshot relationships with a single GUID foreign key it checks whether the reference, snapshot and inverse collection are already consistent. Tracked event handlers, waiting dependents, ambiguous shapes or unlinked entities take the standard EF path. A fresh query still reads the database. Entity state belongs to the current context.

The provider uses EF Core 10 tracker interfaces for typed identity lookups and fixup. Recheck the [relationship regression tests](EfTests/KeyGraphs.cs) and [S2G comparison](../../benchmarks/automation-keys.md) when upgrading EF. Keep the Client, Data and EF packages from the same build.

## Wide results and EF includes

With an updated server and matching Client and Data packages, buffered ADO.NET readers (including EF queries) negotiate compact rows over native TLS. There is no model change or connection option to set. Direct `PulseClient.ExecuteAsync` and `ExecutePreparedAsync` calls continue to return ordinary JSON objects. Streaming, HTTP and the on-disk PC17 contract are unchanged. See the [S2G automation measurements](../../benchmarks/automation-graphs.md).

Both peers advertise `row_format` set to `reuse64` during login. Only an explicit reader request with that same field may receive a compact reply. The server can return ordinary rows for any request. This covers older servers, sparse documents, small results and projections with different field names. The driver validates the reply before returning a reader. A repeated scalar can share a previously decoded string, and mutable byte arrays are still materialized independently.

For a wide join with simple ordered aliases, PulseDB can keep rows in ordinal order through the sort. It still charges the original JSON object size against query limits, including escaped column names. A two-table index join streams the matched records to the projection. Outer joins preserve missing children, and order keys may be absent from the returned columns. Other plans can use the existing object path.

For replies of 4 KiB or more the ADO.NET reader owns a pooled response buffer independent of its connection. Dispose readers promptly with `using` or `await using`. Values returned to the application, including nested JSON, remain valid after disposal. EF continues to perform identity resolution, relationship fixup and change tracking according to the original query. The [tracked workflow benchmark](../../benchmarks/automation-relations.md) measures these costs with both drivers.

A compact success carries `row_columns` alongside `request` and `ok`. Names appear once in the same order as ordinary results. Each row in `ok` is an array starting with an unsigned 64-bit integer mask. A set bit reuses the cell at that zero-based ordinal from the previous row in the same reply. Other cells follow in order. The first mask must be zero. Columns from ordinal 64 onward are always included. A consumer needs exact integer handling for the mask. No values are shared between queries. Original query result limits apply before encoding, and the 4 MiB limit applies to the actual frame.

## Pipeline independent writes

Use the native PulseDB.Client pool or a rented client with the updated server. The call accepts 1–32 ready writes and returns results in submission order. A leased client must be outside a transaction.

```csharp
var results = await pool.WritePipelineAsync([
    PulseWrite.Sql("insert into shop.events(id,sku) values(@id,@sku)", new { id = 1, sku = 7 }),
    PulseWrite.Sql("update shop.stock set qty=qty+1 where id=@id", new { id = 8 }),
    PulseWrite.Atomic([
        new { op = "decrement", table = "shop.stock", id = 7, column = "qty", amount = 1 },
        new { op = "insert", table = "shop.orders", row = new { id = 42, sku = 7 } }
    ], operationId: "order-42")
]);
foreach (var result in results)
    Console.WriteLine(result.Succeeded ? result.Value.ToString() : result.Error);
```

Only the two steps inside the order are all-or-nothing. Check each outcome and the affected count on conditional writes. An uncertain reply may cover committed work. Reconcile before retrying and keep each operation ID tied to the same inputs. See [pipeline limits and recovery](../../docs/operations.md#independent-writes-in-one-request) and the [contention measurements](../../benchmarks/orders-tls.md).

## Build and install

From the repository root, build a release server with `cargo build --locked --release --bin pulsedb` or use an existing release binary. The optional projects use the .NET 10 target packs and the tests also need the ASP.NET Core 10 runtime. Under `drivers/dotnet`, run these commands.

```sh
dotnet pack PulseDB.Client -c Release -o artifacts
dotnet pack PulseDB.Data -c Release -o artifacts
dotnet run -c Release --project Tests -- ../../target/release/pulsedb
# Optional EF Core provider and its separate package consumer
dotnet pack PulseDB.EntityFrameworkCore -c Release -o artifacts
dotnet run -c Release --project EfTests -- ../../target/release/pulsedb
```

Append `.exe` on Windows. The test project references the Data package from the local feed in NuGet.Config and resolves Client transitively. Use a fresh NUGET_PACKAGES directory when rebuilding the same preview version to avoid a cached copy. The harness launches a disposable store, a local TLS test peer and a signed webhook receiver. It also measures sequential reads after warm-up.

On Linux, `bash test-linux.sh ../../target/release/pulsedb` runs the whole sequence with a temporary NuGet cache. Only the EF projects add nuget.org for EF Core Relational 10.0.15 and its dependencies. To use an offline mirror, set `PulseDependencyFeed` to an absolute directory of dependency packages.

From a consuming .NET 10 project, replace the path with the absolute artifacts directory containing the packages.

```sh
dotnet add package PulseDB.Data --version 0.1.0-preview.22 --source /path/to/drivers/dotnet/artifacts
```

For the typed API alone, substitute `PulseDB.Client`. Configure the local feed for subsequent restores. This preview is built locally.

## EF Core 10

For EF, enable the local artifacts feed alongside a source for Microsoft packages in the consuming project. Run `dotnet add package PulseDB.EntityFrameworkCore --version 0.1.0-preview.22`. Reuse an application-owned pool per identity. Each context gets its own connection and borrows a session as needed.

```csharp
using Microsoft.EntityFrameworkCore;
using PulseDB.Client;
using PulseDB.EntityFrameworkCore;

// options is a PulseOptions with the trusted server certificate.
using var pool = new PulsePool(options, 4);
var settings = new DbContextOptionsBuilder<Catalog>().UsePulseDB(pool).Options;
await using var db = new Catalog(settings);
await db.Database.EnsureCreatedAsync();
if (await db.Set<Item>().SingleOrDefaultAsync(p => p.Id == 42) == null)
{
    db.Add(new Item { Id = 42, Label = "Initial" });
    await db.SaveChangesAsync();
}
var row = await db.Set<Item>().SingleAsync(p => p.Id == 42);
row.Label = "Updated";
await db.SaveChangesAsync();
var recent = await db.Set<Item>().AsNoTracking()
    .OrderByDescending(p => p.Id).Take(20).ToListAsync();

sealed class Catalog(DbContextOptions<Catalog> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        model.Entity<Item>().ToTable("items", "demo");
        model.Entity<Item>().Property(p => p.Id).ValueGeneratedNever();
    }
}

sealed class Item
{
    public long Id { get; set; }
    public required string Label { get; set; }
}
```

The schema argument is the PulseDB database. Use simple ASCII identifiers. This example opts into explicit keys. Supported scalar mappings include int, long, bool, string and decimal within CLR precision.

### Schema management

Use `EnsureCreatedAsync()` for an application with a stable model. It creates missing databases, tables, primary keys, foreign keys and ordinary indexes in a transaction. It returns false for an identical schema. Inspect the DDL with `GenerateCreateScript()`. Use a migration to upgrade existing tables.

For evolving schemas, start a separate store with EF Migration classes and call `await db.Database.MigrateAsync()`. Use `EnsureSchema("demo")` and schema-qualified tables in the initial migration. The [example](EfTests/Program.cs) shows a targeted migration, pending and applied history, and replay. Each migration runs atomically through the native store-wide ledger. On replay the provider checks the version, name and DDL checksum against the append-only history returned by `SHOW MIGRATIONS`. Matching steps require no additional round trips. New steps, mismatches and encoding differences go to the server for authoritative validation. Use one migration series per store and run it with a schema administrator and closed context connection. Keep migrations separate from EnsureCreated on the same tables.

For an offline interactive deployment, see [Studio EF Core 10 discovery](../../docs/studio.md#discover-ef-core-10-migrations). The [discovery worker](StudioDiscovery/Program.cs) shares the provider's migration name and SQL generation logic. Run `dotnet run -c Release --project StudioDiscoveryTests -- /path/to/packaged-studio` from this directory to verify that Studio and EF recognize each other's ledger entries on a disposable store.

Supported operations include creating databases and tables with inline constraints, adding, renaming and dropping columns, ordinary index creation and removal, adding and removing UNIQUE, foreign key and CHECK constraints on populated tables, and dropping tables. Use supported CLR scalar types and specify precision and scale for decimal columns (default 18,2). Downgrades, arbitrary SQL steps, computed columns, script export and snapshot comparisons are unsupported. Unsupported operation types fail during planning.

For example, add a unique pair to an existing table in a migration's `Up` method.

```csharp
migration.AddUniqueConstraint(
    name: "uq_group_code", table: "badges",
    columns: new[] { "GroupId", "Code" }, schema: "inv");
```

A duplicate produces `DUPLICATE_KEY` and rolls back that migration, including any earlier operations in the same migration. Resolve the duplicate and retry the unchanged migration. See [migration behavior](../../docs/migrations.md#adding-unique-constraints).

For a forward removal, use the matching EF operation in a later migration.

```csharp
migration.DropUniqueConstraint("uq_group_code", "badges", schema: "inv");
```

A migration consisting of one unique addition can reconcile concurrent changes. Multi-step migrations remain atomic and can require a retry under contention. For work managed outside the migration ledger, use a closed administrator context and a durable job.

```csharp
var id = await db.Database.StartUniqueConstraintAsync(
    "inv", "badges", "uq_group_code", ["GroupId", "Code"], validateOnly: true);
var job = await db.Database.GetSchemaJobAsync(id);
while (job.State == "running")
{
    await Task.Delay(100);
    job = await db.Database.GetSchemaJobAsync(id);
}
if (job.State != "completed")
    throw new InvalidOperationException(job.Error ?? job.State);
```

Use `StartCheckConstraintAsync("sales", "lines", "ck_units", "units > 0", validateOnly: true)` for a CHECK job. Use the engine's supported expression grammar and trusted schema definitions. For ordinary forward migrations use `AddCheckConstraint`, `DropCheckConstraint`, `AddForeignKey` and `DropForeignKey`. Specify the principal column names. Ordinary migrations wait for foreign key validation. Removing a foreign key retains the child index. Inline foreign keys keep their historical SQL checksums. The provider resolves their names from earlier Up operations and removes the exact ordered child and parent columns. Ambiguous matches fail.

Use `StartForeignKeyAsync` for a background relationship check or installation. Supply the child and principal columns in matching order. Both schemas are required. The default delete and update actions are RESTRICT. The same actions as ordinary foreign key migrations are available through `onDelete` and `onUpdate`.

```csharp
var id = await db.Database.StartForeignKeyAsync(
    "sales", "lines", "fk_order", ["region", "order_id"],
    "sales", "orders", ["region", "id"], validateOnly: true);
var status = await db.Database.GetSchemaJobAsync(id);
while (status.State == "running")
{
    await Task.Delay(100);
    status = await db.Database.GetSchemaJobAsync(id);
}
if (status.State != "completed")
    throw new InvalidOperationException(status.Error ?? status.State);
```

The example checks one snapshot. Omit `validateOnly` to validate again and install the constraint as a single operation. Choose either a migration or a background installation for the same constraint. Use `CancelSchemaJobAsync(id)` for a cancellation request and poll again for the actual outcome. The engine can restart an eligible interrupted constraint job from a fresh scan. See [online validation and removal](../../docs/migrations.md#online-uniqueness-and-removal).

### Querying relationships

With the default `AutoTransactionBehavior.WhenNeeded`, eligible saves of up to 64 tracked inserts, updates and deletes share durable WAL syncs with concurrent writers. Multiple entries use one [atomic batch](../../docs/operations.md#atomic-batches). Single generated-identity inserts and guarded deletes use the same protocol. Other eligible single writes use SQL.

The provider orders parents before dependent inserts and children before parent deletes. The server binds generated integer keys to declared foreign keys, including through an intermediate composite primary key. After success, EF receives the generated keys and long or binary versions in command order. Updates and deletes check the original key and concurrency tokens. A failed guard rolls back the batch and identifies the stale entry in `DbUpdateConcurrencyException`.

Use the matching server for versioned batches. Larger saves use one transaction and consecutive groups of at most 64 commands. Each group can use identities from earlier groups. An existing transaction stays under caller control. Returned keys and versions remain provisional until commit. Discard or reload affected entities after a caller rollback. A failed guard in any group rolls back the save. Reconcile UNKNOWN before retrying.

`Always`, custom row-version converters, more than 32 concurrency tokens and unsupported dependencies use individual statements in a transaction. Cyclic graphs remain unsupported. A group that exceeds the local frame budget before transmission can fall back to individual statements. Each statement must fit a frame and the entire save must fit server transaction limits. The provider never retries a group after transmission.

### Bulk writes

Use a fresh PulseDB context and detached flat rows. Supply scalar foreign key values. Use ordinary SaveChanges for navigation graphs. The synchronous methods are `BulkInsert` and `BulkUpdate`.

```csharp
var items = Enumerable.Range(0, 192).Select(i => new Item { Qty = i }).ToArray();
await db.BulkInsertAsync(items, cancellationToken);
foreach (var item in items) item.Qty++;
await db.BulkUpdateAsync(items, cancellationToken);
```

Each call tracks the input in memory, performs one SaveChanges and clears the tracker. Calls reject a nonempty tracker. Generated identities and versions flow back to the objects. Updates write all mutable scalar fields and use supplied concurrency tokens as the original values. Keep those tokens unchanged from the read. These helpers require explicit properties and do not stream rows. For a single expression applied to a set, use ExecuteUpdate instead.

### Native UPSERT and recoverable imports

`await db.BulkUpsertAsync(rows, batchSize: 512)` accepts synchronous or asynchronous flat rows and returns Rows, Inserted, Updated and Skipped counts. Supply explicit primary keys, including every composite component. This sends compact column and value arrays to the Rust server. Each conflicting primary key updates mutable input columns unconditionally. Use BulkUpdateNativeAsync for optimistic concurrency. Generated row versions are omitted and must be reloaded. Use an empty context, scalar foreign keys, no related objects and full read, insert and update rights. Choose 1–8,192 rows per request. Encoded byte limits can split a batch earlier. Without an explicit transaction, each successful batch commits independently.

#### Database-managed progress

Provision the checkpoint table once per target database as a schema administrator. The application supplies a stable nonempty GUID for each import and reopens the same ordered input from the beginning on retry.

```csharp
await admin.EnsureImportCheckpointsAsync<Item>();
var progress = await db.ResumeBulkImportAsync(ReadSourceFromStart(), importId,
    upsert: true, batchSize: 512, cancellationToken: token);
var saved = await db.ReadImportCheckpointAsync<Item>(importId, token);
```

The provider creates `pulse_import_checkpoints` in the mapped database. Each batch commits data and the new progress row together. A stale writer fails the guarded update and its staged rows roll back. After an uncertain commit, reopen with the same ID. The provider verifies the previously committed prefix and skips its writes. Replay still reads that prefix. Keep the table, model, input order, import mode and batch size unchanged. Confirmed partial batches require the original input boundaries. Use a new ID for new data.

Starting with preview.22 the matching server handles each database-managed batch and its guarded progress update in one `import_batch` command. Upgrade the server first. Existing replay checkpoints remain readable.

For immutable sources with a stable row order, use a seekable reader. The callback receives the zero-based offset of the next row. A completed retry skips the callback entirely.

```csharp
var progress = await db.ResumeSeekableImportAsync<Item>(importId, snapshotVersion, totalRows,
    (offset, ct) => snapshot.ReadFromAsync(offset, ct), upsert: true, cancellationToken: token);
```

Use a version that identifies the exact content and ordering, such as an immutable object version. PulseDB trusts that version and cannot detect changes behind a reused version. It binds the checkpoint to the version, row count, table, column order, batch size and mode. Never switch recovery modes under one ID. A length mismatch rejects the final batch. Earlier confirmed batches remain durable. Use replay when you cannot guarantee immutability.

Use a dedicated import principal with read, insert and update rights on the ledger and the necessary target grants. The ledger contains counts and digests, shared by authorized principals in that database. A GUID is not an access control. Restrict direct edits and delete completed checkpoints only after the retry window closes. Use an empty context without an existing transaction. Each batch must fit the server's transaction budget.

#### Application-managed progress

For a replayable source use `ResumeBulkImportAsync` with a persisted checkpoint. It defaults to insert only. Set `upsert: true` for merges.

```csharp
var checkpoint = await LoadCheckpointAsync() ?? new PulseImportCheckpoint(Guid.NewGuid());
var result = await db.ResumeBulkImportAsync(ReadSourceFromStart(), checkpoint,
    SaveCheckpointDurablyAsync, upsert: true, batchSize: 512, cancellationToken: token);
```

The application supplies the source and checkpoint functions. Serialize the entire record atomically to trusted durable storage before completing the callback. Keep one writer per import. Bind the checkpoint to the same store, account, model, options and immutable ordered input. Use a new ID for a different import. Recovery requires autocommit. The provider re-enumerates confirmed rows to validate a running digest, skips their writes and retries a pending batch with its original operation ID and sequence. Progress contains counts, digests and receipt metadata. It contains no row payloads.

The callback runs before dispatch and after acknowledgement. If it fails, or the connection is lost, reopen with the last persisted checkpoint. Never manufacture a fresh sequence for an uncertain batch. A changed prefix or pending batch stops recovery. Receipt expiry or a mismatched receipt requires reconciliation against the destination. See [retention and retries](../../docs/operations.md#history-limits-and-safe-retries).

### Streaming writes and partial rollback

Preview.21 requires the matching server. `BulkInsertStreamAsync` consumes an `IAsyncEnumerable<T>`. `BulkUpdateNativeAsync` accepts either an asynchronous or synchronous sequence. Both bypass the EF change tracker and SaveChanges interceptors. Use an empty context, distinct flat entities, scalar foreign keys and writable generated properties. Native updates send all mutable scalar fields and compare supplied tokens. Supply a complete primary key. A stale input raises DbUpdateConcurrencyException with its zero-based position.

```csharp
// Each batch commits independently.
long imported = await db.BulkInsertStreamAsync(source, batchSize: 64, cancellationToken: token);

// Use an explicit transaction for all-or-nothing updates.
await using var tx = await db.Database.BeginTransactionAsync(token);
await tx.CreateSavepointAsync("before_prices", token);
await db.BulkUpdateNativeAsync(prices, cancellationToken: token);
if (!acceptPrices)
    await tx.RollbackToSavepointAsync("before_prices", token);
await tx.ReleaseSavepointAsync("before_prices", token);
await tx.CommitAsync(token);
```

The provider buffers 1–64 rows per request (default 64) with a 4 MiB encoded command budget less 1 KiB for framing, plus the current input row and serialization scratch space. A single oversized row fails. Do not retain all source objects or share this context with the producer. Without BEGIN, previously acknowledged batches remain committed if enumeration, cancellation or another batch fails. Reconcile uncertain outcomes before replaying. An explicit transaction retains server-side changes up to the normal transaction limits. Generated values are populated after each reply. Reload or discard those objects after any rollback.

Inside a caller transaction, EF uses an automatic savepoint per SaveChanges or native streaming call unless `Database.AutoSavepointsEnabled` is false. On a recoverable failure, earlier work survives and the transaction may continue. Clear or correct failed entries before saving again. ADO.NET exposes Save, Rollback(name) and Release with async variants. See [savepoint semantics](../../docs/operations.md#savepoints) for limits and error handling.

The full EF test suite now includes a four-minute mixed workload with four native upsert writers and two EF readers. Set `PULSE_EF_LOAD_SECONDS` (15–1800), `PULSE_EF_BATCH_ROWS` (2–64) and `PULSE_EF_READERS` (0–8) to vary the load. Zero readers gives a write-only comparison. After packing, use `dotnet run -c Release --project EfTests -- /path/to/pulsedb --load-bench` from this directory for just the load test. Use `--rotation-bench` for the same workload with a 64 MiB automatic WAL threshold, generation reclamation and a restart check. Allow enough writes to trigger at least one rotation. Use `--index-bench` to load 100,000 rows and change 20,000 numeric secondary index keys.

Configure relationships using `HasOne(c => c.Parent).WithMany(p => p.Children).HasForeignKey(c => c.ParentId)`. SaveChanges orders parent inserts before child inserts and reverses the order for deletes. Cyclic writes that require deferred constraints are unsupported.

```csharp
var parents = await db.Set<Parent>().AsNoTracking()
    .Include(p => p.Children).OrderBy(p => p.Id).Take(20).ToListAsync();
```

The provider translates inner and left equality joins, reference and collection Include, column projections, simple comparisons, ordering by projected columns, Count, First, Single and Take(1–10000). For a limited collection Include, use a single-column primary key and order by that key. First and Single with a direct primary-key equality and no offset can filter the joined parent directly while keeping every child. Other limited collection queries select up to 65,536 parent keys in a subquery before joining their children. Larger matching key sets fail. Unbounded reads and expanded graphs reject 10,000 or more result rows before materialization. The byte budget still applies. Use the typed client's snapshot stream for large reads.

The S2G editor query uses one level of nested collection Includes. EF can represent this as a left join to a derived table. The provider flattens a chain of left equality joins when the outer join targets the first table in the chain and the projected columns map unambiguously. Filtering, grouping, ordering or paging inside that derived table is unsupported. Multiple collections can multiply the rows sent over the wire even when EF materializes one entity per key.

Use the matching Rust server for ordered Skip and Any. For example, `db.Set<Item>().OrderBy(x => x.Id).Skip(100).Take(20)` runs OFFSET on the server. Always supply a stable, unique ordering. Limited collection queries apply Skip before joining. For eligible Skip queries ordered by a projected integer primary key or a non-null indexed integer on a table with an integer primary key, the server uses a sparse rank index starting at 4,096 rows. EXPLAIN reports `persistent_rank` or `secondary_rank`. Equality and range predicates on the ordering column can use the same directory. Check for `rank_filtered` in EXPLAIN. For example, `ratings.Where(x => x.Score >= -40000 && x.Score < 40000).OrderBy(x => x.Score).Skip(70000).Take(20)` can skip the first 70,000 matches. A single non-unique sort column leaves the order of ties unspecified. It counts signed key widths in groups of up to 512 lexical keys and visits the groups overlapping the page. The directory is saved in checkpoints. Existing large stores gain it at the next checkpoint. Without a directory the engine uses a bounded key scan. Other shapes retain the existing scan, index or spill paths. Use a snapshot stream for sequential traversal. `await db.Set<Item>().AnyAsync(x => x.Id == 42)` uses HAS_ROWS(*) and stops scanning at the first qualifying row. Apply Any directly to a table or filtered set.

For multi-column pages declare `HasIndex(x => new { x.Segment, x.Score })` on required integer properties with an integer primary key. Use a unique tie breaker.

```csharp
var page = await ratings.Where(x => x.Segment == 2 && x.Score >= -40000 && x.Score < 40000)
    .OrderBy(x => x.Score).ThenBy(x => x.Id).Skip(18000).Take(20).ToListAsync();
```

Look for `composite_rank` and `rank_filtered` in EXPLAIN. An equality filter can fix a leading sort component. Each projected component can use its own direction. For example, `ratings.OrderBy(x => x.Segment).ThenByDescending(x => x.Score).ThenBy(x => x.Id).Skip(42000).Take(20)` uses the same rank directory. Non-unique index declarations may include `.IsDescending(false, true)`. The query determines traversal direction. See [operations](../../docs/operations.md) for storage costs and fallback conditions.

On a new table, an ordinary unfiltered `HasIndex(x => new { x.GroupId, x.Code }).IsUnique()` becomes a table UNIQUE constraint. For a populated table use a forward migration with either `AddUniqueConstraint` or `CreateIndex` with `unique: true`. Both install a server-enforced table constraint. Use `DropUniqueConstraint` for a named constraint or `DropIndex` for a unique index declared earlier in the same migration series. The provider tracks inline declarations by column list so the original migration SQL and checksums stay unchanged. Filtered or direction-specific unique indexes remain unsupported. Concurrent updates of distinct rows can change unique values independently. If both transactions claim the same value, the later commit can return CONFLICT. Discard the failed context and reload before deciding whether to retry.

Tracked inserts, modified columns and deletes use parameterized commands in one snapshot transaction per SaveChanges, or join the context's explicit transaction. If automatic recovery is unavailable, roll back any explicit transaction and discard the context. Inspect the inner PulseException on DbUpdateException and reconcile uncertain commits before retrying. The [EF integration harness](EfTests/Program.cs) includes a complete disposable server example.

### Identities and concurrency

Use the matching server for preview.22. Single int and long primary keys generated on add become native identity columns with EnsureCreated. Leave the key at its CLR default to obtain a generated value. SaveChanges propagates the returned key before inserting dependent rows. Use `ValueGeneratedNever()` for application-assigned keys. In a hand-written migration use `t.Column<long>(nullable: false).Annotation("PulseDB:Identity", true)`. Existing tables need matching DDL.

Configure an application-managed version with `model.Entity<Stock>().Property(p => p.Version).IsConcurrencyToken()`. On tracked updates and deletes the provider matches the original values and the primary key. Increment the token in every writer that changes the row. A stale match raises DbUpdateConcurrencyException. Use a fresh context to reload and resolve conflicts. Both single and composite keys support original-value checks, including nullable tokens.

For database-managed versions, configure a non-null `long` or required eight-byte `byte[]` property.

```csharp
model.Entity<StockLine>().ToTable("lines", "inv").HasKey(x => new { x.Site, x.Code });
model.Entity<StockLine>().Property(x => x.Version).IsRowVersion();
```

EnsureCreated maps this to `BIGINT GENERATED ALWAYS AS ROWVERSION`. For a create-table migration use `t.Column<long>(rowVersion: true, nullable: false)`. Use one version column per table. To upgrade a populated table, add a forward migration.

```csharp
migration.AddColumn<long>("version", "lines", schema: "inv",
    rowVersion: true, nullable: false);
```

The server assigns a distinct version to every existing row in the same schema transaction. Allow room for the rewritten rows and checkpoint after large migrations. Reload existing tracked entities after changing the schema. The server advances a table-local counter on inserts and updates, including set writes. SaveChanges refreshes the generated value from the write response. Binary versions use big-endian encoding. Keep versions opaque and discard uncommitted values on rollback. A versioned save can commit across writes to unrelated tables. Independent updates to different rows of the same versioned table can also commit when key, unique, generation and relationship dependencies are unchanged. Reservations can leave gaps and commit out of order. Always compare tokens for equality. A changed foreign-key dependency, schema, permission or physical snapshot may also require a retry.

For a large table, use the separate online schema job API with an administrator and a closed context connection. This runs outside the EF migration ledger.

```csharp
var id = await db.Database.StartVersionBackfillAsync("inv", "lines", "version",
    batchSize: 256, maxBatches: 1);
var job = await db.Database.GetSchemaJobAsync(id);
while (job.State == "running")
{
    await Task.Delay(100);
    job = await db.Database.GetSchemaJobAsync(id);
}
if (job.State == "interrupted")
    await db.Database.ResumeSchemaJobAsync(id);
```

Omit `maxBatches` to run continuously and allow automatic recovery on server startup. `AutoResume` reports the saved recovery policy for pending work. A bounded run stays paused across restarts. `ResumeSchemaJobAsync` switches it to continuous execution. Save the job ID and poll after resuming until the state is `completed`. The column is visible immediately. Pending rows have token zero and foreground updates assign positive tokens. Backfill can invalidate a previously read zero, so reload stale entities. See [job recovery and cancellation](../../docs/operations.md#online-version-backfills).

Only increment a version in application code when using an application-managed token.

```csharp
var item = await db.Set<Stock>().SingleAsync(p => p.Id == id);
item.Qty = quantity;
item.Version++;
await db.SaveChangesAsync();
```

### Query caching and subqueries

EF caches parameterized query shapes. The provider checks Take on every execution and requests native prepared statements for generated SELECTs of up to 8,192 UTF-16 code units. Each physical session retains at most 16 SQL templates across leases. A full cache evicts the earliest inserted template first. Values and results are bound separately on each call. Reuse an EF compiled delegate for hot queries against one model.

Tracked single-row updates can reuse two sets of modified columns per EF entity type. The provider caches only SQL and mapping metadata. It binds the original primary key and converted current values on each call. This optimization covers flat entities with a single key, at most 64 non-key properties, no concurrency tokens and no generated columns other than an optional identity key. It requires the default `WhenNeeded` behavior outside a transaction. Other writes retain their existing handling of concurrency, savepoints and batch ordering.

The .NET client requests `prepare_sets` during login. Servers that confirm support allow EF to prepare generated updates and deletes within the same length and cache limits. Each execution rebinds parameters and checks the current predicates and permissions. An older server that omits the capability receives ordinary SQL for these writes. This choice happens before sending a mutation. It never retries a failed write. ADO.NET users can request the same behavior with `PulseCommand.PrepareSetOnExecute`.

```csharp
var lookup = EF.CompileAsyncQuery((Store db, long id) =>
    db.Set<Item>().AsNoTracking().Where(p => p.Id == id).Select(p => p.Qty).Single());
int quantity = await lookup(context, 42);
var active = await context.Set<Parent>().Where(p => p.Children.Any()).ToListAsync();
var ids = context.Set<Child>().Where(c => c.Id > 5).Select(c => c.ParentId);
var matching = await context.Set<Parent>().Where(p => ids.Contains(p.Id)).ToListAsync();
```

Use one correlated Any or negated Any with a compatible indexed inner equality, or one positive Contains subquery projecting a single column. Membership supports three nested subqueries with one subquery per level. Each inner result is limited to 65,536 rows and 8 MiB subject to the configured result ceiling. Paginated membership and negated Contains subqueries remain unsupported.

### Sets and grouped statistics

```csharp
var keys = db.Set<Item>().Select(x => x.CategoryId);
var distinct = await keys.Distinct().CountAsync();
var combined = await keys.Union(otherKeys).OrderBy(x => x).Take(100).ToListAsync();
var stats = await db.Set<Item>().GroupBy(x => x.CategoryId)
    .Select(g => new { g.Key, Variance = EF.Functions.PopulationVariance(g.Select(x => x.Qty)),
        Spread = EF.Functions.PopulationStandardDeviation(g.Select(x => x.Qty)) })
    .ToListAsync();
```

Use Distinct on mapped columns. Union removes duplicate rows and Concat preserves them. Project matching columns before combining two simple table queries. Order or page the combined result. Intersect returns rows in both inputs and Except returns rows unique to the left input. Set operations can spill to temporary disk. For grouped distinct counts use `rows.GroupBy(x => x.Site).Select(g => new { g.Key, N = g.Select(x => x.Id).Distinct().Count() })`. Select one aggregate with optional group keys. Native COUNT(DISTINCT column) excludes nulls. The ordinary result guard still applies. Use Count or LongCount directly on an unpaged distinct or set projection. For boolean group columns use `EF.Functions.BoolAnd` and `EF.Functions.BoolOr`. Population statistics use double precision.

### Aggregates and set writes

Mapped columns support Count, LongCount, Sum, Average, Min and Max, including projections grouped by mapped columns. Sum returns zero on empty input. Use Where after GroupBy to compare grouped columns or aggregates with constants and parameters, including aggregates absent from the projection. Up to 16 comparisons joined with AND are supported. Distinct aggregates and arbitrary computed aggregate arguments remain unsupported.

```csharp
var totals = await db.Set<Stock>().GroupBy(x => x.BinId).Where(g => g.Count() >= 2)
    .Select(g => new { g.Key, Total = g.Sum(x => x.Qty) }).ToListAsync();
var changed = await db.Set<Stock>().Where(x => x.Id == id && x.Version == expected)
    .ExecuteUpdateAsync(set => set.SetProperty(x => x.Qty, quantity)
        .SetProperty(x => x.Version, x => x.Version + 1));
if (changed == 0) throw new DbUpdateConcurrencyException();
```

ExecuteUpdate and ExecuteDelete run immediately, bypass change tracking and return the matched root count. Include any concurrency guard explicitly, and reload tracked data after writes. Without a filter they target all visible rows. Each statement targets a single table with a scalar or composite key and at most 1,024 matches. Excess matches abort the statement. Assign constants or parameters, or add an integer to the same non-null integer column. Key updates, joins, ordering, paging and subqueries are unsupported for set mutations. Normal grants, tenant filters, foreign keys, delete approvals and transaction budgets apply.

## Typed client

Read the native port from the startup JSON. Provision a trusted copy of the server's public DER file before connecting. The server generates a fresh certificate at startup unless a stable certificate is configured. Recreate pools after rotating the pin. Do not fetch a replacement pin from an unverified endpoint or log credentials.

The example assumes an authorized account and an existing demo.products row. It updates only the price. Previewing a delete does not delete the product.

```csharp
using PulseDB.Client;

var options = new PulseOptions(
    int.Parse(Environment.GetEnvironmentVariable("PULSE_PORT")!),
    Environment.GetEnvironmentVariable("PULSE_USER")!,
    Environment.GetEnvironmentVariable("PULSE_PASSWORD")!,
    await File.ReadAllBytesAsync("server.der"));

using var pool = new PulsePool(options, size: 4);
await using (var db = await pool.RentAsync())
{
    Product? product = await db.GetAsync<Product>("demo.products", 42);
    if (product is null) return;
    await db.UpdateAsync("demo.products", 42, new { price = 19.99m });
    var preview = await db.PreviewDeleteAsync("demo.products", 42);
    Console.WriteLine(preview.Deleted);
    var matches = await db.QueryAsync<Product>(
        "select id,label,price from demo.products where id=@id", new { id = 42 });
}

await foreach (var row in pool.StreamAsync<Product>(
    "select id,label,price from demo.products order by id", pageSize: 128))
    Console.WriteLine(row.Id);

record Product(long Id, string Label, decimal Price);
```

Use one pool per identity. Each lease allows one operation at a time. The pool supports 1–128 sessions, up to 128 waiting callers and a configurable acquisition and I/O timeout (15 seconds by default). StreamAsync leases its own snapshot and requests each page on demand. Page sizes are 1–1,000. Disposing the enumerator releases the snapshot. Avoid holding the last available lease while requesting another.

For a timed command, `PulseExchangeTiming.Decode` covers the interval from receipt of the body through completion. Its `Parse`, `Validate` and `Completion` fields measure owned JSON parsing, envelope checks, and subsequent cleanup and asynchronous completion. These wall-clock durations include thread scheduling. Returned elements retain the owned response envelope.

The client encodes each request directly into a session buffer, checks reserved commands before sending and clears the frame after use. Buffers above 64 KiB are discarded. Returned JSON values remain valid after the next exchange.

Use `BeginAsync`, `CommitAsync` and `RollbackAsync` on the same lease. Use qualified table names. SQL transaction control and USE are reserved. A transaction error normally closes the session to prevent accidental autocommit. A locally rejected oversized frame leaves it usable. When PulseException.RollbackRequired is true, use the native rollback_to command or roll back the whole transaction. Disposing an unfinished transaction discards its socket. `ExecutePreparedAsync` maintains up to 16 prepared statements per physical session. `CommandAsync` accepts structured native commands and returns a JsonElement. `BulkInsertAsync` accepts ordered column names and row arrays. Supply a stable operation ID for supported autocommit writes such as UpdateAsync or BulkInsertAsync when you need receipt-based reconciliation.

### Measuring native commands

`TimedCommandAsync` returns the normal result with a per-call `PulseExchangeTiming`. It applies the same command restrictions, timeout and unknown-outcome handling as `CommandAsync`. No listener or shared timing state is required.

```csharp
var (result, elapsed) = await client.TimedCommandAsync(new { op = "write_stats" });
Console.WriteLine($"Wait for header {elapsed.HeaderWait.TotalMilliseconds:F3} ms");
```

`Encode` includes local checks and serialization. `Write` covers the TLS write. `HeaderWait` spans the wait for the four-byte reply length, including server work. `BodyRead` measures reading the remaining frame. `Decode` includes JSON validation and completion of the driver call.

For an administrator's native `migrate` command, set `timings = true` to request `timing_ns` on successful responses. `queue` includes waiting for the server worker and session lock, `run` covers execution, and `resume` ends when the async dispatcher resumes. The server intervals overlap the client wait and WAL times are part of execution. Do not sum overlapping durations. Ordinary EF migrations do not request these fields.

## ADO.NET

The following example uses the same pool. For an unpooled connection pass PulseOptions instead. Factory-based applications can register `DbProviderFactories.RegisterFactory("PulseDB.Data", PulseFactory.Instance)`. A connection string accepts Port, User, Password, Certificate (DER file path) and optional Timeout in seconds. Use a DbConnectionStringBuilder to quote values and keep the result private.

```csharp
using System.Data.Common;
using PulseDB.Data;

await using DbConnection connection = new PulseConnection(pool);
await connection.OpenAsync();
await using var tx = await connection.BeginTransactionAsync();
using var cmd = connection.CreateCommand();
cmd.Transaction = tx;
cmd.CommandText = "select price from demo.products where id=@id";
cmd.Parameters.Add(new PulseParameter("id", 42));
await cmd.PrepareAsync();
await using (var reader = await cmd.ExecuteReaderAsync())
{
    if (await reader.ReadAsync())
        Console.WriteLine(reader.GetDecimal(reader.GetOrdinal("price")));
}
await tx.CommitAsync();
```

The provider supports text commands with named input parameters, snapshot transactions, synchronous and asynchronous calls, scalar and affected-row results, and one buffered forward-only result set. A parameter's CLR value determines its JSON representation. The wire format carries JSON rows without a separate column schema. Use names for ordinals, since response field order can differ from projection order. Use one output column for ExecuteScalar. Empty results expose no columns. Field types are inferred from values. Use decimal for values within CLR decimal precision and raw JsonElement.GetRawText() through the typed client for arbitrary precision. No output parameters, ambient transactions, or schema-only commands are provided.

## Failure handling

Native v1 uses a four-byte big-endian size followed by UTF-8 JSON. Authentication is limited to 4 KiB and each later frame to 4 MiB. TLS validates the exact pin, validity dates and localhost name. Catch PulseException for stable Code values. Guard failures can also carry Step and Missing.

Cancellation before sending can throw OperationCanceledException. After dispatch, cancellation, timeout, malformed frames or a lost response can produce `UNKNOWN`, including for COMMIT. The driver discards the session and never retries automatically. Cancel stops local I/O and cannot establish server rollback. Reconcile with a durable application identifier or a valid operation receipt before deciding whether to repeat a mutation.

## Signed webhook example

Set PULSE_HOOK_KEY to a private signing secret of at least 32 UTF-8 bytes. Optionally set PULSE_PREVIOUS_HOOK_KEY during rotation. Start the receiver from drivers/dotnet.

```sh
dotnet run -c Release --project WebhookExample -- /path/to/private-inbox
```

It prints a loopback URL ending in /events. For a local fixture, give the Rust server the same PULSE_HOOK_KEY and set PULSE_FIXTURE_ADDR to the printed host and port only. The receiver verifies X-PulseDB-Timestamp, Idempotency-Key and X-PulseDB-Signature using HMAC-SHA256 over the UTF-8 prefix `v1.{timestamp}.{id}.` followed by the exact body bytes. It compares all configured keys in constant time and enforces a five-minute window in either direction.

The example flushes each body to a private file and installs it under a hash of the delivery ID without overwriting an existing entry. An identical signed retry returns 204, a conflicting body returns 409 and invalid authentication returns 401. Keep a separate private inbox per source. This local example stores plaintext and does not implement retention, directory flush guarantees after power loss, or a transaction covering external business effects. Use a transactional inbox with your own retention and recovery policy for those cases.

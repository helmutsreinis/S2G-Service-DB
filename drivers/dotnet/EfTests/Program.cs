using System.Diagnostics;
using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;
using PulseDB.EntityFrameworkCore;
using System.Security.Cryptography;
using System.Text.Json;
using PulseDB.Client;

bool indexBench = args.Length == 2 && args[1] == "--index-bench";
bool rankBench = indexBench || (args.Length is 2 or 3 && args[1] == "--rank-bench");
bool migrationBench = args.Length == 2 && args[1] == "--migration-bench";
bool rotationBench = args.Length == 2 && args[1] == "--rotation-bench";
bool loadBench = rotationBench || args.Length == 2 && args[1] == "--load-bench";
string? snapshot = null;
if (args.Length != 1 && !rankBench && !migrationBench && !loadBench) throw new ArgumentException("Pass the release pulsedb executable [--load-bench | --rotation-bench | --migration-bench | --index-bench | --rank-bench [upgrade-server]]");
var exe = Path.GetFullPath(args[0]);
var secret = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
var temp = Directory.CreateTempSubdirectory("pulsedb-client-");
var path = Path.Combine(temp.FullName, "db");
Process Start(string verb)
{
    var info = new ProcessStartInfo(exe)
    {
        UseShellExecute = false,
        CreateNoWindow = true,
        RedirectStandardInput = true,
        RedirectStandardOutput = true
    };
    info.ArgumentList.Add(verb);
    info.ArgumentList.Add(path);
    foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PULSE_") || k == "DATABASE_URL").ToArray()) info.Environment.Remove(key);
    if (verb == "init") info.Environment["PULSE_PASSWORD"] = secret;
    else
    {
        info.Environment["PULSE_SHUTDOWN_STDIN"] = "1";
        if (rotationBench)
        {
            info.Environment["PULSE_AUTO_CHECKPOINT_BYTES"] = "67108864";
            info.Environment["PULSE_AUTO_RECLAIM"] = "generations";
        }
    }
    return Process.Start(info)!;
}

try
{

    using (var init = Start("init"))
    {
        await init.WaitForExitAsync();
        Check(init.ExitCode == 0, "init");
    }
    ulong recoveryId = 0;
    var managedId = Guid.NewGuid();
    var seekId = Guid.NewGuid();
    var managedRows = Enumerable.Range(16000, 67).Select(i => new StockLine { Site = i, Code = "managed" }).ToArray();
    var restartImport = new PulseImportCheckpoint(Guid.NewGuid());
    var restartRows = Enumerable.Range(20000, 67).Select(i => new StockLine { Site = i, Code = "restart" }).ToArray();
    for (int pass = 0; pass < (rankBench ? 3 : 2); pass++)
    {
        using var server = Start("serve");
        try
        {
            var line = await server.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(30));
            var port = int.Parse(JsonSerializer.Deserialize<JsonElement>(line!).GetProperty("native").GetString()!.Split(':')[1]);
            var file = Path.Combine(path, "server.der");
            var cert = await File.ReadAllBytesAsync(file);
            var options = new PulseOptions(port, "admin", secret, cert);
            Console.WriteLine($"Runtime {Environment.Version}");
            using var pool = new PulsePool(options, 2);
            await using var graph = new Relations(new DbContextOptionsBuilder<Relations>().UsePulseDB(pool).Options);
            if (loadBench)
            {
                using var seed = await pool.RentAsync();
                using var writers = new PulsePool(options, 4);
                async Task<string> Sample() =>
                    (await seed.ExecuteAsync("select stamp from graph.owners where id=0")).GetRawText() +
                    (await seed.ExecuteAsync("select owner from graph.links where id=99999")).GetRawText();
                if (pass == 1)
                {
                    Check(await Sample() == snapshot, "rotation lost updates");
                    await RejectOrphan(seed);
                    Console.WriteLine("Automatic rotation restart passed");
                    break;
                }
                await seed.ExecuteAsync("create database graph");
                await TestOnlineForeignKey(graph, seed, writers, options, rotationBench);
                if (rotationBench)
                {
                    snapshot = await Sample();
                    continue;
                }
                break;
            }
            if (rankBench)
            {
                using var client = await pool.RentAsync();
                if (pass == 0)
                {
                    await client.ExecuteAsync("create database graph");
                    await client.ExecuteAsync("create table graph.ratings(id bigint primary key,segment int not null,score bigint not null)");
                    await client.ExecuteAsync(indexBench ? "create index ix on graph.ratings(score)" : "create index ix on graph.ratings(segment,score)");
                    var batches = Enumerable.Range(0, 100).Select(batch => Enumerable.Range(batch * 1000, 1000)
                        .Select(id => new object?[] { id, id % 4, 49999 - id }).ToArray()).ToArray();
                    var start = Stopwatch.GetTimestamp();
                    foreach (var rows in batches)
                        await client.BulkInsertAsync("graph.ratings", ["id", "segment", "score"], rows);
                    var load = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
                    await client.CommandAsync(new { op = "checkpoint" });
                    var bytes = Directory.EnumerateFiles(path, "*.seg").Sum(p => new FileInfo(p).Length);
                    Check(bytes > 0, "missing segment");
                    var updates = batches.Skip(80).ToArray();
                    foreach (var row in updates.SelectMany(batch => batch))
                        row[2] = (int)row[2]! - 100000;
                    async Task<long> ApplyTime() => (await client.CommandAsync(new { op = "write_stats" }))
                        .GetProperty("writes").GetProperty("apply_ns").GetInt64();
                    var apply = indexBench ? await ApplyTime() : 0;
                    start = Stopwatch.GetTimestamp();
                    foreach (var rows in updates)
                        await client.BulkInsertAsync("graph.ratings", ["id", "segment", "score"], rows, upsert: true);
                    var change = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
                    if (indexBench)
                    {
                        var elapsed = (await ApplyTime() - apply) / 1e6;
                        Check((await client.ExecuteAsync("select id from graph.ratings where score=-150000"))[0].GetProperty("id").GetInt32() == 99999 &&
                            (await client.ExecuteAsync("select id from graph.ratings where score=-50000")).GetArrayLength() == 0, "stale numeric index");
                        Console.WriteLine($"Numeric index 100k load_ms={load:F1} update20k_ms={change:F1} apply_ms={elapsed:F1}");
                    }
                    var changed = await client.ExecuteAsync("select score from graph.ratings where id=99999");
                    Check(changed[0].GetProperty("score").GetInt32() == -150000, "indexed update");
                    Console.WriteLine($"rank bench 100k load_ms={load:F1} segment_bytes={bytes} update20k_ms={change:F1}");
                    if (args.Length == 2) break;
                    exe = Path.GetFullPath(args[2]);
                }
                else
                {
                    if (pass == 1)
                    {
                        var before = await client.CommandAsync(new { op = "write_stats" });
                        var legacy = before.GetProperty("pages").GetProperty("legacy_composite_ranks").GetInt32();
                        await client.ExecuteAsync("update graph.ratings set score=99999 where id=0");
                        var stamp = Stopwatch.GetTimestamp();
                        await client.CommandAsync(new { op = "checkpoint" });
                        var elapsed = Stopwatch.GetElapsedTime(stamp).TotalMilliseconds;
                        var stats = await client.CommandAsync(new { op = "write_stats" });
                        var pages = stats.GetProperty("checkpoint").GetProperty("pages");
                        Check(pages.GetProperty("compacted_ranks").GetInt32() == legacy, "conversion count");
                        Console.WriteLine($"rank checkpoint converted={legacy} elapsed_ms={elapsed:F1} index_bytes={pages.GetProperty("index_bytes")}");
                    }
                    var after = await client.CommandAsync(new { op = "write_stats" });
                    Check(after.GetProperty("pages").GetProperty("legacy_composite_ranks").GetInt32() == 0, "legacy ranks remain");
                    var rows = await graph.Set<Rating>().AsNoTracking().OrderBy(x => x.Segment)
                        .ThenByDescending(x => x.Score).Skip(1).Take(5).ToListAsync();
                    Check(rows.Select(x => x.Id).SequenceEqual(new long[] { 4, 8, 12, 16, 20 }), "legacy checkpoint order");
                    Console.WriteLine("previous rank checkpoint upgrade passed");
                }
            }
            else if (pass == 0)
            {
                await Run(pool, port, secret, cert, migrationBench);
                if (migrationBench) break;
                await using (var importer = new Inventory(new DbContextOptionsBuilder<Inventory>().UsePulseDB(pool).Options))
                {
                    try
                    {
                        async IAsyncEnumerable<StockLine> Interrupted()
                        {
                            await Task.Yield();
                            foreach (var row in managedRows.Take(64)) yield return row;
                            throw new EndOfStreamException();
                        }
                        try { await importer.ResumeBulkImportAsync(Interrupted(), managedId, batchSize: 64); }
                        catch (EndOfStreamException) { }
                        Check((await importer.ReadImportCheckpointAsync<StockLine>(managedId)).Rows == 64, "stored checkpoint");
                        try { await importer.ResumeSeekableImportAsync<StockLine>(seekId, "snapshot", 67,
                            (_, _) => Interrupted(), true, 64); }
                        catch (EndOfStreamException) { }
                        Check((await importer.ReadImportCheckpointAsync<StockLine>(seekId)).Rows == 64, "seek checkpoint");
                        await importer.ResumeBulkImportAsync(restartRows.ToAsyncEnumerable(), restartImport, point =>
                        {
                            if (point.Rows > 0) throw new IOException("lost confirmation");
                            restartImport = point;
                            return Task.CompletedTask;
                        }, batchSize: 64);
                        throw new Exception("expected lost confirmation");
                    }
                    catch (IOException) when (restartImport.PendingSequence != null) { }
                }
                recoveryId = await graph.Database.StartVersionBackfillAsync("graph", "children", "version", 256);
                for (int i = 0; i < 500; i++)
                {
                    var job = await graph.Database.GetSchemaJobAsync(recoveryId);
                    Check(job is { State: "running", AutoResume: true }, $"continuous job {job}");
                    if (job.Rounds > 0) break;
                    await Task.Delay(10);
                    if (i == 499) throw new TimeoutException("No committed batch");
                }
                // Interrupt only this disposable test server mid-backfill.
                server.Kill();
                await server.WaitForExitAsync();
            }
            else
            {
                var job = await graph.Database.GetSchemaJobAsync(recoveryId);
                for (int i = 0; i < 3000 && job.State == "running"; i++)
                {
                    await Task.Delay(10);
                    job = await graph.Database.GetSchemaJobAsync(recoveryId);
                }
                Check(job is { State: "completed", Rounds: 391 }, $"automatic recovery {job}");
                using var seed = await pool.RentAsync();
                await RejectOrphan(seed);
                var pending = await seed.ExecuteAsync("select id from graph.children where version=0 limit 1");
                Check(pending.GetArrayLength() == 0, "unstamped rows after restart");
                await using var importer = new Inventory(new DbContextOptionsBuilder<Inventory>().UsePulseDB(pool).Options);
                var managed = await importer.ResumeBulkImportAsync(managedRows.ToAsyncEnumerable(), managedId, batchSize: 64);
                Check(managed.Inserted == 67 && await importer.Set<StockLine>().CountAsync(p => p.Code == "managed") == 67,
                    "database checkpoint after restart");
                var sought = await importer.ResumeSeekableImportAsync<StockLine>(seekId, "snapshot", 67, (offset, _) =>
                {
                    Check(offset == 64, "seek after process restart");
                    return managedRows.Skip((int)offset).ToAsyncEnumerable();
                }, true, 64);
                Check(sought.Updated == 67, "seek counts");
                var resumed = await importer.ResumeBulkImportAsync(restartRows.ToAsyncEnumerable(), restartImport,
                    point => { restartImport = point; return Task.CompletedTask; }, batchSize: 64);
                Check(resumed.Inserted == 67 && await importer.Set<StockLine>().CountAsync(p => p.Site >= 20000) == 67,
                    "import receipt after restart");
                Console.WriteLine("EF server crash recovery passed for 100k rows and pending import");
            }
        }
        finally
        {
            if (!server.HasExited)
            {
                await server.StandardInput.WriteAsync("shutdown\n");
                await server.StandardInput.FlushAsync();
                if (!server.WaitForExit(15000)) server.Kill(true);
            }
        }
    }
}
finally { temp.Delete(true); }

static void Check(bool ok, string detail)
{
    if (!ok) throw new Exception(detail);
}

static async Task Run(PulsePool pool, int port, string secret, byte[] cert, bool migrationBench)
{
    await KeyGraphs.Verify(pool);
    await TestWrites(new DbContextOptionsBuilder<Inventory>().UsePulseDB(pool).Options);
    using (var batchPool = new PulsePool(new PulseOptions(port, "admin", secret, cert), 4))
    using (var batchObserver = await pool.RentAsync())
        await TestBatches(new DbContextOptionsBuilder<Inventory>().UsePulseDB(batchPool).Options, batchObserver);
    using (var queryPool = new PulsePool(new PulseOptions(port, "admin", secret, cert), 1))
        await TestImports(new DbContextOptionsBuilder<Inventory>().UsePulseDB(queryPool).Options, queryPool, pool);
    var relations = new DbContextOptionsBuilder<Relations>().UsePulseDB(pool).Options;
    await using (var graph = new Relations(relations))
    {
        Check(await graph.Database.EnsureCreatedAsync() && !graph.Database.EnsureCreated(), "idempotent schema");
        Check(graph.Database.GenerateCreateScript().Contains("FOREIGN KEY"), "relationship DDL");
        Check((await graph.Database.GetPendingMigrationsAsync()).Count() == 9, "pending migrations");
        await graph.Database.MigrateAsync("Initial");
        Check(graph.Database.GetAppliedMigrations().Count() == 1, "migration target");
        await graph.Database.MigrateAsync("AddNote");
        using (var history = await pool.RentAsync())
        {
            for (int i = 0; i < 10000; i += 1000)
                await history.BulkInsertAsync("history.events", ["id", "note"],
                    Enumerable.Range(i + 10, 1000).Select(id => new object?[] { id, id < 12 ? "existing" : $"note{id}" }).ToArray());
        }
        var migrationStart = Stopwatch.GetTimestamp();
        graph.Database.Migrate("AddVersion");
        Console.WriteLine($"EF backfill 10k rows {Stopwatch.GetElapsedTime(migrationStart).TotalMilliseconds:F1} ms");
        try { await graph.Database.MigrateAsync(); throw new Exception("duplicate migration allowed"); }
        catch (PulseException e) when (e.Code == "DUPLICATE_KEY") { }
        Check(graph.Database.GetAppliedMigrations().Count() == 3, "failed migration history");
        using (var history = await pool.RentAsync())
            await history.ExecuteAsync("update history.events set note='fixed' where id=11");
        var uniqueStart = Stopwatch.GetTimestamp();
        await graph.Database.MigrateAsync("UniqueNotes");
        Console.WriteLine($"EF unique migration 10k rows {Stopwatch.GetElapsedTime(uniqueStart).TotalMilliseconds:F1} ms");
        await graph.Database.MigrateAsync("UniqueNotes");
        try { await graph.Database.MigrateAsync("Initial"); throw new Exception("downgrade allowed"); }
        catch (NotSupportedException) { }
        await TestRelations(graph);
        using var seed = await pool.RentAsync();
        try
        {
            await seed.CommandAsync(new { op = "migrate", version = 2, name = "ef_20261218000002_addnote",
                statements = new[] { "alter table history.events add column wrong text" } });
            throw new Exception("migration drift allowed");
        }
        catch (PulseException e) when (e.Code == "MIGRATION_MISMATCH") { }
        var first = await seed.ExecuteAsync("select id,version,note from history.events where id=10");
        Check(first[0].GetProperty("version").GetInt64() == 1 && first[0].GetProperty("note").GetString() == "existing", "version backfill");
        var inserted = await seed.ExecuteAsync("insert into history.events(id,note) values(1,'migrated') returning version");
        Check(inserted.GetProperty("version").GetInt64() == 10002, "migrated clock");
        try { await seed.ExecuteAsync("insert into history.events(id,note) values(2,'fixed')"); throw new Exception("duplicate note"); }
        catch (PulseException e) when (e.Code == "DUPLICATE_KEY") { }
        await graph.Database.MigrateAsync("InlineKeys");
        var dropStart = Stopwatch.GetTimestamp();
        await graph.Database.MigrateAsync("RemoveKeys");
        Console.WriteLine($"EF drop unique migration {Stopwatch.GetElapsedTime(dropStart).TotalMilliseconds:F1} ms");
        await graph.Database.MigrateAsync("Rules");
        async Task Reject(int parent, int n, string code)
        {
            try { await seed.ExecuteAsync($"insert into history.links(id,parent,n) values(1,{parent},{n})"); }
            catch (PulseException e) when (e.Code == code) { return; }
            throw new Exception($"Missing {code}");
        }
        await Reject(3, 5, "FOREIGN_KEY");
        await Reject(1, 0, "CHECK_VIOLATION");
        await graph.Database.MigrateAsync("ReplaceRules");
        await Reject(3, 5, "FOREIGN_KEY");
        await Reject(1, 12, "CHECK_VIOLATION");
        var rulesStart = Stopwatch.GetTimestamp();
        await graph.Database.MigrateAsync();
        Console.WriteLine($"EF drop FK and CHECK {Stopwatch.GetElapsedTime(rulesStart).TotalMilliseconds:F1} ms");
        await MeasureReplays(graph);
        if (migrationBench)
        {
            await MeasureRemovals(seed);
            return;
        }
        await seed.ExecuteAsync("insert into history.links(id,parent,n) values(1,3,12)");
        await graph.Database.MigrateAsync();
        Check(!(await graph.Database.GetPendingMigrationsAsync()).Any(), "migration replay");
        try
        {
            RemoveRules.Drift = true;
            await graph.Database.MigrateAsync();
            throw new Exception("EF missed migration drift");
        }
        catch (PulseException e) when (e.Code == "MIGRATION_MISMATCH") { }
        finally { RemoveRules.Drift = false; }
        await MeasureRemovals(seed);
        await seed.ExecuteAsync("insert into history.events(id,note) values(2,'fixed')");
        await seed.ExecuteAsync("insert into history.aliases(id,code) values(1,1),(2,1)");
        Check((await seed.CommandAsync(new { op = "indexes", table = "history.events" })).GetArrayLength() == 0, "owned indexes removed");
        for (int i = 0; i < 10000; i += 500)
            await seed.BulkInsertAsync("graph.children", ["id", "parentid"],
                Enumerable.Range(i + 100, 500).Select(id => new object?[] { id, 2 }).ToArray());
        graph.ChangeTracker.Clear();
        try
        {
            await graph.Set<Parent>().Include(p => p.Children).SingleAsync(p => p.Id == 2);
            throw new Exception("incomplete collection");
        }
        catch (InvalidOperationException e) when (e.Message.Contains("truncated")) { }
        Check(!graph.ChangeTracker.Entries().Any(), "partial tracking");
        var children = graph.Set<Child>().AsNoTracking();
        var page = await children.OrderBy(c => c.Id).Skip(9998).Take(2).ToListAsync();
        Check(page.Count == 2 && page[0].Id == 10098 && page[1].Id == 10099, "deep page");
        Check((await children.OrderBy(c => c.Id).Skip(10000).Take(2).ToListAsync()).Count == 0, "end page");
        Check(await children.AnyAsync() && !await children.AnyAsync(c => c.ParentId == 42), "large existence");
        var existsTimes = new List<double>();
        var pageTimes = new List<double>();
        for (int i = -10; i < 50; i++)
        {
            var start = Stopwatch.GetTimestamp();
            var found = await children.AnyAsync();
            if (i >= 0) existsTimes.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
            start = Stopwatch.GetTimestamp();
            var items = await children.OrderBy(c => c.Id).Skip(9000).Take(20).ToListAsync();
            if (i >= 0) pageTimes.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
            Check(found && items.Count == 20 && items[0].Id == 9100, "pagination benchmark");
        }
        existsTimes.Sort();
        pageTimes.Sort();
        Console.WriteLine($"EF Any p50={existsTimes[24]:F1} us p95={existsTimes[47]:F1} us, deep page p50={pageTimes[24]:F1} us p95={pageTimes[47]:F1} us");
        for (int i = 10000; i < 100000; i += 1000)
            await seed.BulkInsertAsync("graph.children", ["id", "parentid"],
                Enumerable.Range(i + 100, 1000).Select(id => new object?[] { id, 2 }).ToArray());
        var plan = await seed.ExecuteAsync("explain select id,parentid from graph.children order by id limit 20 offset 90000");
        Check(plan.GetProperty("sort").GetString() == "persistent_rank", "rank plan");
        var tail = await children.OrderByDescending(c => c.Id).Skip(99998).Take(10).ToListAsync();
        Check(tail.Select(c => c.Id).SequenceEqual(new long[] { 101, 100 }), "descending tail");
        async Task BenchmarkPage(string layout)
        {
            pageTimes.Clear();
            for (int i = -5; i < 30; i++)
            {
                var start = Stopwatch.GetTimestamp();
                var items = await children.OrderBy(c => c.Id).Skip(90000).Take(20).ToListAsync();
                if (i >= 0) pageTimes.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
                Check(items.Select(c => c.Id).SequenceEqual(Enumerable.Range(90100, 20).Select(id => (long)id)), "large page");
            }
            pageTimes.Sort();
            Console.WriteLine($"EF 100k page {layout} p50={pageTimes[14]:F1} us p95={pageTimes[28]:F1} us");
        }
        await BenchmarkPage("overlay");
        await seed.CommandAsync(new { op = "checkpoint" });
        await BenchmarkPage("checkpoint");
        using var writers = new PulsePool(new PulseOptions(port, "admin", secret, cert), 4);
        await TestRankAndBackfill(graph, seed, writers);
        await TestOnlineForeignKey(graph, seed, writers, new PulseOptions(port, "admin", secret, cert));
    }
    using (var client = await pool.RentAsync())
    {
        await client.ExecuteAsync("create database demo");
        await client.ExecuteAsync("create table demo.products(id bigint primary key,label text,price decimal(18,2),note text)");
        await client.CommandAsync(new { op = "user", user = "reader", password = secret });
        await client.ExecuteAsync("grant r on demo.products to reader");
    }
    var settings = new DbContextOptionsBuilder<Store>().UsePulseDB(pool).Options;
    await using var db = new Store(settings);
    string label = "O'Neil; --";
    db.AddRange(new Product { Id = 1, Label = label, Price = 1.25m }, new Product { Id = 2, Label = "two", Price = 2.50m });
    Check(await db.SaveChangesAsync() == 2, "insert");
    db.ChangeTracker.Clear();
    var products = db.Set<Product>();
    var one = await products.SingleAsync(p => p.Label == label);
    Check(one.Id == 1 && one.Price == 1.25m && one.Note == null, "typed read");
    Check(products.Single(p => p.Id == 1) == one, "identity resolution");
    one.Note = "updated";
    Check(db.SaveChanges() == 1, "update");
    var result = await products.AsNoTracking().Where(p => p.Id >= 1).OrderByDescending(p => p.Id)
        .Select(p => new { p.Price, p.Label, p.Id }).Take(2).ToListAsync();
    Check(result.Count == 2 && result[0].Id == 2 && result[1].Label == label, "projection");
    Check(await products.CountAsync() == 2, "count");
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        db.Remove(one);
        await db.SaveChangesAsync();
        Check(await products.CountAsync() == 1, "inside transaction");
        await tx.RollbackAsync();
    }
    db.ChangeTracker.Clear();
    Check(products.Single(p => p.Id == 1).Note == "updated", "rollback");
    db.ChangeTracker.Clear();
    db.AddRange(new Product { Id = 3, Label = "three" }, new Product { Id = 2, Label = "duplicate" });
    try { await db.SaveChangesAsync(); throw new Exception("accepted duplicate"); }
    catch (DbUpdateException e) when (e.InnerException is PulseException) { }
    db.ChangeTracker.Clear();
    Check(await products.CountAsync() == 2, "atomic failure");
    db.Remove(await products.SingleAsync(p => p.Id == 2));
    Check(await db.SaveChangesAsync() == 1 && products.Count() == 1, "delete");
    Check((await products.ToListAsync()).Count == 1, "guarded read");
    async Task<List<Product>> Page(int n) => await products.OrderBy(p => p.Id).Take(n).ToListAsync();
    Check((await Page(10)).Count == 1, "bounded read");
    try { await Page(10001); throw new Exception("silent truncation"); }
    catch (NotSupportedException) { }
    try { await products.Skip(1).Take(1).ToListAsync(); throw new Exception("unordered offset"); }
    catch (NotSupportedException) { }
    Check(await products.AnyAsync(p => p.Label == label) && !products.Any(p => p.Id == 42), "exists");
    Check(await products.Where(p => p.Id == 99).ExecuteDeleteAsync() == 0, "empty delete");
    Check(await products.SingleOrDefaultAsync(p => p.Id == 42) == null, "empty result");
    Check(await products.CountAsync(p => p.Note != null && p.Label == "O'Neil; --") == 1, "escaped literal");
    using var cancel = new CancellationTokenSource();
    cancel.Cancel();
    try { await products.CountAsync(cancel.Token); throw new Exception("ignored cancellation"); }
    catch (OperationCanceledException) { }
    using var limited = new PulsePool(new PulseOptions(port, "reader", secret, cert), 1);
    await using (var reader = new Store(new DbContextOptionsBuilder<Store>().UsePulseDB(limited).Options))
    {
        var item = await reader.Set<Product>().SingleAsync(p => p.Id == 1);
        try { await reader.Set<Product>().ExecuteUpdateAsync(s => s.SetProperty(x => x.Label, "refused")); throw new Exception("set privilege leak"); }
        catch (PulseException e) when (e.Code == "DENIED") { }
        item.Label = "forbidden";
        try { await reader.SaveChangesAsync(); throw new Exception("privilege leak"); }
        catch (DbUpdateException e) when (e.InnerException is PulseException { Code: "DENIED" }) { }
    }
    Console.WriteLine("EF Core integration passed");
    var samples = new List<double>();
    long id = 1;
    for (int i = -20; i < 200; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var row = await products.AsNoTracking().SingleAsync(p => p.Id == id);
        if (i >= 0) samples.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(row.Label == label, "benchmark");
    }
    samples.Sort();
    Console.WriteLine($"EF SingleAsync: p50={samples[99]:F1} us p95={samples[189]:F1} us");

    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        db.Add(new Product { Id = 3, Label = "rollback" });
        await db.SaveChangesAsync();
        await tx.RollbackAsync();
    }
    db.ChangeTracker.Clear();
    Check(!await products.AnyAsync(p => p.Id == 3), "single insert escaped transaction");
    using var parallel = new PulsePool(new PulseOptions(port, "admin", secret, cert), 4);
    var concurrent = new DbContextOptionsBuilder<Store>().UsePulseDB(parallel).Options;
    using var observer = await pool.RentAsync();
    async Task<JsonElement> Writes() => (await observer.CommandAsync(new { op = "write_stats" })).GetProperty("writes");
    foreach (var update in new[] { false, true })
    foreach (var mode in new[] { AutoTransactionBehavior.Always, AutoTransactionBehavior.WhenNeeded })
    {
        var before = await Writes();
        var latency = new double[400];
        var timer = Stopwatch.StartNew();
        await Task.WhenAll(Enumerable.Range(0, 4).Select(async lane =>
        {
            await using var writer = new Store(concurrent);
            writer.Database.AutoTransactionBehavior = mode;
            for (int n = lane; n < latency.Length; n += 4)
            {
                var item = new Product { Id = (mode == AutoTransactionBehavior.Always ? 1000 : 2000) + n, Label = "parallel" };
                if (update)
                {
                    writer.Attach(item);
                    item.Note = "committed";
                }
                else writer.Add(item);
                var begin = Stopwatch.GetTimestamp();
                Check(await writer.SaveChangesAsync() == 1, "single write count");
                latency[n] = Stopwatch.GetElapsedTime(begin).TotalMilliseconds;
                writer.ChangeTracker.Clear();
            }
        }));
        timer.Stop();
        var after = await Writes();
        long Delta(string key) => after.GetProperty(key).GetInt64() - before.GetProperty(key).GetInt64();
        Array.Sort(latency);
        Console.WriteLine($"EF {(update ? "update" : "insert")} {mode} {timer.Elapsed.TotalMilliseconds:F1} ms p99={latency[395]:F2} ms direct={Delta("direct_commits")} frames={Delta("frames")} flushes={Delta("flushes")}");
        Check(Delta(mode == AutoTransactionBehavior.Always ? "direct_commits" : "frames") >= latency.Length, "unexpected write path");
    }
    Check(await products.CountAsync() == 801, "missing concurrent inserts");
    Check(await products.CountAsync(p => p.Note == "committed") == 800, "missing concurrent updates");
    var stale = new Product { Id = 2000, Label = "parallel" };
    db.Attach(stale);
    stale.Note = "stale";
    try { await db.SaveChangesAsync(); throw new Exception("stale grouped update"); }
    catch (DbUpdateConcurrencyException e) { Check(e.Entries.Count == 1, "stale entry"); }
    db.ChangeTracker.Clear();
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        (await products.SingleAsync(p => p.Id == 2000)).Note = "rollback";
        await db.SaveChangesAsync();
        await tx.RollbackAsync();
    }
    db.ChangeTracker.Clear();
    Check((await products.SingleAsync(p => p.Id == 2000)).Note == "committed", "update escaped transaction");
    // Three escaped UTF-8 strings exceed one request together. No individual
    // command exceeds the frame budget and all must commit together.
    var wide = new string('ā', 250000);
    db.AddRange(Enumerable.Range(3000, 3).Select(k => new Product { Id = k, Label = wide }));
    var wideBefore = await Writes();
    Check(await db.SaveChangesAsync() == 3 && await products.CountAsync(p => p.Id >= 3000) == 3, "wide save");
    Check((await Writes()).GetProperty("direct_commits").GetInt64() == wideBefore.GetProperty("direct_commits").GetInt64() + 1,
        "oversize save must use one explicit transaction");
    db.ChangeTracker.Clear();
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        db.AddRange(Enumerable.Range(3010, 3).Select(k => new Product { Id = k, Label = wide }));
        Check(await db.SaveChangesAsync() == 3, "wide group fallback in transaction");
        await tx.RollbackAsync();
    }
    db.ChangeTracker.Clear();
    Check(await products.CountAsync(p => p.Id >= 3010) == 0, "wide group escaped rollback");
    var wideRows = Enumerable.Range(3010, 3).Select(i => new Product { Id = i, Label = wide });
    Check(await db.BulkInsertStreamAsync(wideRows.ToAsyncEnumerable()) == 3 &&
        await products.CountAsync(p => p.Id >= 3010) == 3, "encoded byte budget");
}

static async Task TestWrites(DbContextOptions<Inventory> settings)
{
    await using var db = new Inventory(settings);
    Check(await db.Database.EnsureCreatedAsync() && !db.Database.EnsureCreated(), "identity schema");
    await TestVersions(settings);
    await TestUnique(settings);
    var items = db.Set<Stock>();
    var parent = new Bin();
    var a = new Stock { Bin = parent, Qty = 2, Price = 1.25m };
    var b = new Stock { Bin = parent, Qty = 3, Price = 2.50m };
    db.AddRange(a, b);
    Check(await db.SaveChangesAsync() == 3 && a.Id > 0 && b.Id > 0 && a.Id != b.Id &&
          parent.Id > 0 && b.BinId == parent.Id && a.BinId == parent.Id, "identity graph");
    db.ChangeTracker.Clear();
    Check(await items.SumAsync(p => p.Qty) == 5 && items.Average(p => p.Qty) == 2.5, "int aggregates");
    Check(await items.SumAsync(p => p.Price) == 3.75m && items.Max(p => p.Price) == 2.5m &&
          items.Min(p => p.Qty) == 2 && items.LongCount() == 2, "numeric aggregates");
    Check(await items.Where(p => p.Id < 0).SumAsync(p => p.Qty) == 0, "empty sum");
    Check(await items.AverageAsync(p => p.Price) == 1.875m, "decimal average");
    Check(await items.Where(p => p.Id < 0).MaxAsync(p => (int?)p.Qty) == null, "empty nullable max");
    var grouped = await items.GroupBy(p => p.BinId).Select(g => new { g.Key, Count = g.Count(), Total = g.Sum(p => p.Qty) }).ToListAsync();
    Check(grouped.Single().Key == parent.Id && grouped[0].Count == 2 && grouped[0].Total == 5, "group projection");
    await using var other = new Inventory(settings);
    var stale = await other.Set<Stock>().SingleAsync(p => p.Id == a.Id);
    var winner = items.Single(p => p.Id == a.Id);
    winner.Version++;
    winner.Qty = 10;
    db.SaveChanges();
    stale.Qty = 99;
    var uncommitted = new Bin();
    other.Add(uncommitted);
    try { await other.SaveChangesAsync(); throw new Exception("stale update"); }
    catch (DbUpdateConcurrencyException ex) { Check(ex.Entries.Single().Entity == stale, "conflict entry"); }
    Check(await db.Set<Bin>().CountAsync() == 1 && uncommitted.Id == 0, "identity rollback");
    other.Entry(uncommitted).State = EntityState.Detached;
    other.Remove(stale);
    try { other.SaveChanges(); throw new Exception("stale delete"); }
    catch (DbUpdateConcurrencyException) { }
    var delta = 2;
    var changed = await items.Where(p => p.BinId == parent.Id)
        .ExecuteUpdateAsync(set => set.SetProperty(p => p.Qty, p => p.Qty + delta)
            .SetProperty(p => p.Version, p => p.Version + 1).SetProperty(p => p.Price, 1.50m));
    Check(changed == 2 && items.Sum(p => p.Qty) == 17 && items.Sum(p => p.Price) == 3m, "set update");
    Check(await items.Where(p => p.Qty == 5).ExecuteDeleteAsync() == 1 && items.Count() == 1, "set delete");
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        Check(await items.ExecuteUpdateAsync(s => s.SetProperty(x => x.Qty, 0)) == 1, "all update");
        Check(items.Sum(p => p.Qty) == 0, "set change inside transaction");
        await tx.RollbackAsync();
    }
    Check(items.Sum(p => p.Qty) == 12, "set rollback");
    var bin = new Bin();
    db.AddRange(Enumerable.Range(0, 100).Select(_ => new Stock { Bin = bin, Qty = 0 }));
    await db.SaveChangesAsync();
    var batch = items.Where(p => p.BinId == bin.Id);
    var samples = new List<double>();
    for (int i = -5; i < 30; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var rows = await batch.ExecuteUpdateAsync(s => s.SetProperty(x => x.Qty, x => x.Qty + 1));
        if (i >= 0) samples.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(rows == 100, "set benchmark affected");
    }
    Check(await batch.SumAsync(x => x.Qty) == 3500, "set benchmark total");
    samples.Sort();
    Console.WriteLine($"EF 100-row update: p50={samples[14]:F1} us p95={samples[28]:F1} us");
    Console.WriteLine("EF generated graph, aggregates, concurrency and set writes passed");
}

static async Task TestImports(DbContextOptions<Inventory> settings, PulsePool pool, PulsePool competitor)
{
    await using var db = new Inventory(settings);
    var lookup = EF.CompileAsyncQuery((Inventory context, int site) =>
        context.Set<StockLine>().AsNoTracking().Where(p => p.Site == site && p.Code == "import").Select(p => p.Qty).Single());
    var data = Enumerable.Range(10000, 2048).Select(i => new StockLine { Site = i, Code = "import", Qty = i }).ToArray();
    var start = Stopwatch.GetTimestamp();
    var initial = await db.BulkUpsertAsync(data);
    Check(initial.Inserted == data.Length && initial.Updated == 0, "bulk insert path");
    var firstMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
    foreach (var item in data) item.Qty++;
    start = Stopwatch.GetTimestamp();
    var update = await db.BulkUpsertAsync(data.ToAsyncEnumerable());
    Check(update.Updated == data.Length && update.Inserted == 0, "bulk conflict path");
    Console.WriteLine($"EF upsert 2048 insert={firstMs:F2} update={Stopwatch.GetElapsedTime(start).TotalMilliseconds:F2} ms");
    var times = new[] { new List<double>(), new List<double>() };
    for (int i = -20; i < 200; i++)
    {
        int site = 10020 + i;
        foreach (var variant in new[] { 0, 1 })
        {
            start = Stopwatch.GetTimestamp();
            int qty = variant == 0 ? await lookup(db, site) : await db.Set<StockLine>().AsNoTracking()
                .Where(p => p.Site == site && p.Code == "import").Select(p => p.Qty).SingleAsync();
            if (i >= 0) times[variant].Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
            Check(qty == site + 1, "compiled query binding");
        }
    }
    using (var lease = await pool.RentAsync())
    {
        var stats = await lease.CommandAsync(new { op = "prepared_stats", name = "stmt_1" });
        Check(stats.GetProperty("hits").GetInt64() > 0, "prepared cache hits");
        Console.WriteLine($"EF prepared plan {stats}");
    }
    for (int i = 0; i < 2; i++)
    {
        times[i].Sort();
        Console.WriteLine($"EF compiled={i == 0} p50={times[i][99]:F1} p95={times[i][189]:F1} us");
    }
    var lines = db.Set<StockLine>().AsNoTracking();
    await db.EnsureImportCheckpointsAsync<StockLine>();
    await db.EnsureImportCheckpointsAsync<StockLine>();
    var storeId = Guid.NewGuid();
    start = Stopwatch.GetTimestamp();
    var stored = await db.ResumeBulkImportAsync(data.ToAsyncEnumerable(), storeId, true);
    var importMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
    start = Stopwatch.GetTimestamp();
    Check(stored.Updated == data.Length && await db.ResumeBulkImportAsync(data.ToAsyncEnumerable(), storeId, true) == stored,
        "managed progress");
    Console.WriteLine($"EF managed 2048 update={importMs:F2} replay={Stopwatch.GetElapsedTime(start).TotalMilliseconds:F2} ms");
    var seek = Guid.NewGuid();
    start = Stopwatch.GetTimestamp();
    var done = await db.ResumeSeekableImportAsync<StockLine>(seek, "v1", data.Length,
        (offset, _) => data.Skip((int)offset).ToAsyncEnumerable(), true);
    double seekMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
    start = Stopwatch.GetTimestamp();
    Check(done.Updated == data.Length && await db.ResumeSeekableImportAsync<StockLine>(seek, "v1", data.Length,
        (_, _) => throw new Exception("reopened complete source"), true) == done, "seek completion");
    Console.WriteLine($"EF seek 2048 update={seekMs:F2} resume={Stopwatch.GetElapsedTime(start).TotalMilliseconds:F2} ms");
    try { await db.ResumeSeekableImportAsync<StockLine>(seek, "changed", data.Length,
        (_, _) => throw new Exception("opened changed source"), true); throw new Exception("changed source"); }
    catch (InvalidOperationException e) when (e.Message.Contains("changed")) { }
    foreach (var length in new[] { 0, 1, 3 })
    {
        var mismatch = Guid.NewGuid();
        try { await db.ResumeSeekableImportAsync<StockLine>(mismatch, "v1", length,
            (_, _) => data.Take(2).ToAsyncEnumerable(), true); throw new Exception("source length"); }
        catch (InvalidOperationException e) when (e.Message.Contains("length")) { }
        Check((await db.ReadImportCheckpointAsync<StockLine>(mismatch)).Rows == 0, "partial final batch");
    }
    data[0].Qty++;
    try { await db.ResumeBulkImportAsync(data.ToAsyncEnumerable(), storeId, true); throw new Exception("changed managed replay"); }
    catch (InvalidOperationException e) when (e.Message.Contains("changed")) { }
    var badId = Guid.NewGuid();
    var dup = new[] { new StockLine { Site = 15000, Code = "before" }, data[0] };
    try { await db.ResumeBulkImportAsync(dup.ToAsyncEnumerable(), badId, batchSize: 1); throw new Exception("duplicate import"); }
    catch (PulseException e) when (e.Code == "DUPLICATE_KEY") { }
    Check((await db.ReadImportCheckpointAsync<StockLine>(badId)).Rows == 1, "failed group advanced progress");
    // The competing session commits after this importer reads its checkpoint.
    var raceId = Guid.NewGuid();
    var first = new StockLine { Site = 15001, Code = "race" };
    await db.ResumeBulkImportAsync(new[] { first }.ToAsyncEnumerable(), raceId, batchSize: 1);
    async IAsyncEnumerable<StockLine> StaleSource()
    {
        yield return first;
        await using var winner = new Inventory(new DbContextOptionsBuilder<Inventory>().UsePulseDB(competitor).Options);
        var winning = new[] { first, new StockLine { Site = 15002, Code = "race" } };
        await winner.ResumeBulkImportAsync(winning.ToAsyncEnumerable(), raceId, batchSize: 1);
        yield return new StockLine { Site = 15003, Code = "race" };
    }
    try { await db.ResumeBulkImportAsync(StaleSource(), raceId, batchSize: 1); throw new Exception("stale writer advanced progress"); }
    catch (DbUpdateConcurrencyException) { }
    Check(!await lines.AnyAsync(p => p.Site == 15003) && (await db.ReadImportCheckpointAsync<StockLine>(raceId)).Rows == 2,
        "stale checkpoint failed to undo staged rows");
    await TestSets(db);
    var recover = Enumerable.Range(13000, 131).Select(i => new StockLine { Site = i, Code = "recover" }).ToArray();
    var checkpoint = new PulseImportCheckpoint(Guid.NewGuid());
    Task Persist(PulseImportCheckpoint p)
    {
        checkpoint = JsonSerializer.Deserialize<PulseImportCheckpoint>(JsonSerializer.Serialize(p))!;
        return Task.CompletedTask;
    }
    try
    {
        await db.ResumeBulkImportAsync(recover.ToAsyncEnumerable(), checkpoint,
            p => p.Rows == 128 ? throw new IOException("lost checkpoint") : Persist(p), true, 64);
        throw new Exception("expected checkpoint failure");
    }
    catch (IOException) { }
    var version = (await lines.SingleAsync(p => p.Site == 13100)).Version;
    Check(checkpoint.Rows == 64 && checkpoint.PendingSequence != null, "pending saved");
    foreach (var i in new[] { 0, 100 })
    {
        recover[i].Qty++;
        try { await db.ResumeBulkImportAsync(recover.ToAsyncEnumerable(), checkpoint, Persist, true, 64); throw new Exception("accepted modified replay"); }
        catch (InvalidOperationException e) when (e.Message.Contains("changed")) { }
        recover[i].Qty--;
    }
    await using var fresh = new Inventory(settings);
    var result = await fresh.ResumeBulkImportAsync(recover.ToAsyncEnumerable(), checkpoint, Persist, true, 64);
    Check(result.Rows == 131 && result.Inserted == 131 && result.Updated == 0 && result.PendingSequence == null &&
        (await lines.SingleAsync(p => p.Site == 13100)).Version == version, "idempotent recovery");
    Check(await fresh.ResumeBulkImportAsync(recover.ToAsyncEnumerable(), result, Persist, true, 64) == result, "completed replay");
    await using var tx = await db.Database.BeginTransactionAsync();
    await db.BulkUpsertAsync(new[] { new StockLine { Site = 14000, Code = "rollback" } });
    await tx.RollbackAsync();
    Check(!await lines.AnyAsync(p => p.Site == 14000), "upsert escaped transaction");
}

static async Task TestSets(Inventory db)
{
    var lines = db.Set<StockLine>().AsNoTracking();
    var imported = lines.Where(x => x.Code == "import");
    var inner = imported.Select(x => x.Site);
    var middle = lines.Where(x => inner.Contains(x.Site)).Select(x => x.Site);
    var nested = lines.Where(x => middle.Contains(x.Site));
    var left = imported.Where(x => x.Site < 11500).Select(x => x.Site);
    var right = imported.Where(x => x.Site >= 11000).Select(x => x.Site);
    var union = left.Union(right).OrderBy(x => x);
    var timings = new List<double>();
    for (int i = 0; i < 5; i++)
    {
        var start = Stopwatch.GetTimestamp();
        Check(await nested.CountAsync() == 2048, "nested membership");
        var unique = await imported.Select(x => x.Code).Distinct().ToListAsync();
        Check(unique.SequenceEqual(new[] { "import" }), "distinct projected value");
        var merged = await union.ToListAsync();
        Check(merged.SequenceEqual(Enumerable.Range(10000, 2048)), "ordered union");
        timings.Add(Stopwatch.GetElapsedTime(start).TotalMilliseconds);
    }
    Console.WriteLine($"EF sets 2048 nested+distinct+union median={timings.Order().ElementAt(2):F2} ms");
    Check(await imported.Select(x => x.Code).Distinct().CountAsync() == 1, "distinct count");
    Check(await left.Union(right).CountAsync() == 2048, "union count");
    Check((await left.Concat(right).ToListAsync()).Count == 2548, "union all");
    Check((await union.Skip(1499).Take(2).ToListAsync()).SequenceEqual(new[] {11499,11500}), "union offset");
    var stats = await imported.Where(x => x.Site <= 10001).GroupBy(x => x.Code)
        .Select(g => new { V = EF.Functions.PopulationVariance(g.Select(x => x.Site)),
            S = EF.Functions.PopulationStandardDeviation(g.Select(x => x.Site)) }).SingleAsync();
    Check(stats.V == 0.25 && stats.S == 0.5, "population aggregates");
    await db.BulkUpsertAsync(new[] { new FlagSample { Id = 1, Enabled = true }, new FlagSample { Id = 2 } });
    var flag = await db.Set<FlagSample>().SingleAsync(x => x.Id == 1);
    var otherFlag = await db.Set<FlagSample>().SingleAsync(x => x.Id == 2);
    flag.Bucket = 11;
    Check(await db.SaveChangesAsync() == 1, "first update shape");
    otherFlag.Enabled = true;
    Check(db.SaveChanges() == 1, "second update shape");
    otherFlag.Bucket = 22;
    Check(await db.SaveChangesAsync() == 1, "rebind update key and value");
    var changed = await db.Set<FlagSample>().AsNoTracking().OrderBy(x => x.Id).Take(2).ToArrayAsync();
    Check(changed is [{ Id: 1, Bucket: 11, Enabled: true }, { Id: 2, Bucket: 22, Enabled: true }], "independent columns");
    otherFlag.Bucket = 0;
    otherFlag.Enabled = false;
    Check(await db.SaveChangesAsync() == 1, "both columns");
    flag.Bucket = 0;
    Check(await db.SaveChangesAsync() == 1, "rebuild evicted shape");
    db.ChangeTracker.Clear();
    var flags = await db.Set<FlagSample>().GroupBy(x => x.Bucket)
        .Select(g => new { All = EF.Functions.BoolAnd(g.Select(x => x.Enabled)),
            Any = EF.Functions.BoolOr(g.Select(x => x.Enabled)) }).SingleAsync();
    Check(flags.All == false && flags.Any == true, "boolean aggregates");
    Check(await left.Intersect(right).CountAsync() == 500 && await left.Except(right).CountAsync() == 1000, "set counts");
    Check((await left.Except(right).OrderByDescending(i => i).Take(2).ToListAsync()).SequenceEqual(new[] {10999,10998}), "except order");
    await db.BulkUpsertAsync(Enumerable.Range(3,11998).Select(i => new FlagSample { Id = i }));
    var samples = db.Set<FlagSample>();
    var ids = samples.Select(x => x.Id);
    var lowerHalf = samples.Where(x => x.Id <= 6000).Select(x => x.Id);
    var started = Stopwatch.GetTimestamp();
    Check(await ids.Union(ids).CountAsync() == 12000 && await ids.Intersect(lowerHalf).CountAsync() == 6000 &&
        await ids.Except(lowerHalf).CountAsync() == 6000, "external sets");
    Check(await samples.Where(x => ids.Contains(x.Id)).CountAsync() == 12000, "large membership");
    var counts = await samples.GroupBy(x => x.Bucket).Select(g => new { g.Key, N = g.Select(x => x.Id).Distinct().Count() }).ToListAsync();
    Check(counts.Single().N == 12000, "grouped count distinct");
    Console.WriteLine($"EF sets 12000 union+intersect+except+membership+distinct count={Stopwatch.GetElapsedTime(started).TotalMilliseconds:F2} ms");
}

static async Task TestRelations(Relations db)
{
    var parent = new Parent { Id = 1, Title = "one" };
    db.Add(new Child { Id = 5, Parent = parent });
    db.Add(new Child { Id = 6, Parent = parent });
    db.Add(new Parent { Id = 2, Title = "empty" });
    Check(await db.SaveChangesAsync() == 4, "graph insert");
    db.ChangeTracker.Clear();
    Check(await db.Set<Child>().CountAsync() == 2, "children");
    var hasChildren = db.Set<Parent>().Where(p => p.Children.Any());
    Check((await hasChildren.SingleAsync()).Id == 1 &&
        (await db.Set<Parent>().Where(p => !p.Children.Any()).SingleAsync()).Id == 2, "correlated Any");
    var ids = db.Set<Child>().Where(c => c.Id > 5).Select(c => c.ParentId);
    Check((await db.Set<Parent>().Where(p => ids.Contains(p.Id)).SingleAsync()).Id == 1, "membership");
    async Task<int[]> Groups(int min) => await db.Set<Child>().GroupBy(c => c.ParentId)
        .Where(g => g.Count() >= min).Select(g => new { g.Key, N = g.Count() })
        .Select(g => g.N).ToArrayAsync();
    Check((await Groups(2)).Single() == 2 && (await Groups(3)).Length == 0, "group having");
    var keys = await db.Set<Child>().GroupBy(c => c.ParentId).Where(g => g.Count() > 1 && g.Max(c => c.Id) <= 6)
        .Select(g => g.Key).ToListAsync();
    Check(keys.Single() == 1, "unprojected aggregate conditions");
    var joined = await (from c in db.Set<Child>() join p in db.Set<Parent>() on c.ParentId equals p.Id
                        orderby c.Id select new { c.Id, p.Title }).Take(2).ToListAsync();
    Check(joined.Count == 2 && joined[1].Title == "one", "join");
    var first = await db.Set<Child>().Include(c => c.Parent).SingleAsync(c => c.Id == 5);
    Check(first.Parent.Title == "one", "reference include");
    db.ChangeTracker.Clear();
    var roots = await db.Set<Parent>().Include(p => p.Children).OrderBy(p => p.Id).Take(2).ToListAsync();
    Check(roots.Count == 2 && roots[0].Children.Count == 2 && roots[1].Children.Count == 0, "collection include");
    var parents = db.Set<Parent>().AsNoTracking().Include(p => p.Children).OrderBy(p => p.Id);
    int parentId = 1;
    var byKey = parents.Where(p => p.Id == parentId);
    Check((await byKey.FirstAsync()).Children.Count == 2, "first parent includes all children");
    Check((await byKey.SingleAsync()).Children.Count == 2, "single parent includes all children");
    Check(await byKey.Skip(1).FirstOrDefaultAsync() == null, "key lookup respects offset");
    parentId = 2;
    Check((await byKey.SingleAsync()).Children.Count == 0, "reuse key query for childless parent");
    parentId = 3;
    Check(await byKey.SingleOrDefaultAsync() == null, "missing parent");
    Check((await parents.Take(1).ToListAsync()).Single().Children.Count == 2, "parent bound");
    Check((await parents.ToListAsync()).Count == 2, "guarded include");
    Check((await parents.Skip(1).Take(1).ToListAsync()).Single().Id == 2, "skip parent");
    Check((await parents.OrderByDescending(p => p.Id).Skip(1).Take(1).ToListAsync()).Single().Children.Count == 2, "skip graph");
    var samples = new List<double>();
    for (int i = -20; i < 200; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var group = await parents.Take(2).ToListAsync();
        if (i >= 0) samples.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(group.Count == 2 && group[0].Children.Count == 2 && group[1].Children.Count == 0, "benchmark graph");
    }
    samples.Sort();
    Console.WriteLine($"EF collection Include: p50={samples[99]:F1} us p95={samples[189]:F1} us");
    db.Remove(roots[0]);
    Check(await db.SaveChangesAsync() == 3 && !db.Set<Child>().ToList().Any(), "dependent deletes");
    db.Add(new Child { Id = 7, ParentId = 42, Parent = null! });
    try { await db.SaveChangesAsync(); throw new Exception("missing parent allowed"); }
    catch (DbUpdateException e) when (e.InnerException is PulseException) { }
    db.ChangeTracker.Clear();

    // Exercise repeated parent values across a dense Include and a null
    // right-hand row. EF must still track separate entities and fix up links.
    await using var tx = await db.Database.BeginTransactionAsync();
    for (int i = 0; i < 10; i++)
    {
        var item = new Parent { Id = 100 + i, Title = "Shared title " + i / 2 };
        db.Add(item);
        if (i % 3 != 0)
            for (int j = 0; j < 4; j++)
                db.Add(new Child { Id = 200 + i * 4 + j, Parent = item });
    }
    await db.SaveChangesAsync();
    db.ChangeTracker.Clear();
    var loaded = await db.Set<Parent>().Where(x => x.Id >= 100).Include(x => x.Children)
        .OrderBy(x => x.Id).ToListAsync();
    Check(loaded.Count == 10 && db.ChangeTracker.Entries<Child>().Count() == 24, "tracked graph count");
    for (int i = 0; i < loaded.Count; i++)
    {
        var owner = loaded[i];
        Check(owner.Id == 100 + i && owner.Title == "Shared title " + i / 2 &&
            owner.Children.Count == (i % 3 == 0 ? 0 : 4) &&
            owner.Children.All(c => ReferenceEquals(owner, c.Parent) && c.ParentId == owner.Id),
            "tracked graph identity and empty children");
    }
    loaded[3].Title = "edited";
    Check(await db.SaveChangesAsync() == 1, "update only one repeated title");
    db.ChangeTracker.Clear();
    Check((await db.Set<Parent>().SingleAsync(p => p.Id == 102)).Title == "Shared title 1", "adjacent parent unchanged");
    await tx.RollbackAsync();
    db.ChangeTracker.Clear();
}

static async Task MeasureReplays(Relations graph)
{
    var times = new List<double>();
    for (int i = -5; i < 100; i++)
    {
        var started = Stopwatch.GetTimestamp();
        await graph.Database.MigrateAsync();
        if (i >= 0) times.Add(Stopwatch.GetElapsedTime(started).TotalMilliseconds);
    }
    times.Sort();
    Console.WriteLine($"EF nine-step replay ms p50={times[49]:F3} p95={times[94]:F3} p99={times[98]:F3} max={times[^1]:F3}");
}

// Use a separate fixture table and the native ledger after all EF migrations.
// This isolates a single durable drop from the cost of replaying EF history.
static async Task MeasureRemovals(PulseClient seed)
{
    await seed.ExecuteAsync("create table history.probe(id bigint primary key,parent bigint,n int)");
    await seed.ExecuteAsync("insert into history.probe(id,parent,n) values(1,1,1)");
    var version = (await seed.ExecuteAsync("show migrations")).GetArrayLength();
    async Task<(JsonElement Result, PulseExchangeTiming Timing)> Apply(string name, string[] statements)
    {
        var result = await seed.TimedCommandAsync(new { op = "migrate", version = ++version, name, statements, timings = true });
        Check(result.Result.GetProperty("applied").GetBoolean(), "probe migration was skipped");
        return result;
    }
    async Task<JsonElement> Counters() =>
        (await seed.CommandAsync(new { op = "write_stats" })).GetProperty("writes");
    const int count = 500;
    var results = new List<(double Ms, double Append, double Sync, int Gc, PulseExchangeTiming Client,
        double Queue, double Run, double Resume)>();
    for (int i = -5; i < count; i++)
    {
        await Apply($"attach_{version}", ["alter table history.probe add constraint probe_fk foreign key(parent) references history.events(id)",
            "alter table history.probe add constraint probe_ck check(n > 0)"]);
        var before = await Counters();
        var gc = GC.CollectionCount(0);
        var started = Stopwatch.GetTimestamp();
        var (reply, timing) = await Apply($"detach_{version}", ["alter table history.probe drop foreign key probe_fk",
            "alter table history.probe drop check probe_ck"]);
        var ms = Stopwatch.GetElapsedTime(started).TotalMilliseconds;
        var collections = GC.CollectionCount(0) - gc;
        var after = await Counters();
        long Delta(string field) => after.GetProperty(field).GetInt64() - before.GetProperty(field).GetInt64();
        Check(Delta("direct_commits") == 1, "expected one WAL commit");
        var phases = reply.GetProperty("timing_ns");
        double Phase(string key) => phases.GetProperty(key).GetInt64() / 1e6;
        if (i >= 0) results.Add((ms, Delta("direct_append_ns") / 1e6, Delta("direct_sync_ns") / 1e6,
            collections, timing, Phase("queue"), Phase("run"), Phase("resume")));
    }
    results.Sort((a, b) => a.Ms.CompareTo(b.Ms));
    var worst = results[^1];
    var syncs = results.Select(x => x.Sync).Order().ToArray();
    const int p95 = count * 95 / 100 - 1;
    Console.WriteLine($"Native FK+CHECK drop n={count} ms p50={results[count / 2 - 1].Ms:F3} p95={results[p95].Ms:F3} p99={results[count * 99 / 100 - 1].Ms:F3} max={worst.Ms:F3} sync p95={syncs[p95]:F3} over10ms={results.Count(x => x.Ms > 10)}");
    var decode = results.OrderBy(x => x.Client.Decode).ToArray();
    var slow = decode[^1].Client;
    Console.WriteLine($"Decode ms p99={decode[count * 99 / 100 - 1].Client.Decode.TotalMilliseconds:F3} max={slow.Decode.TotalMilliseconds:F3} parse={slow.Parse.TotalMilliseconds:F3} validate={slow.Validate.TotalMilliseconds:F3} completion={slow.Completion.TotalMilliseconds:F3}");
    foreach (var sample in results.TakeLast(3))
    {
        var c = sample.Client;
        Console.WriteLine($"Drop {sample.Ms:F3}ms client encode={c.Encode.TotalMilliseconds:F3} write={c.Write.TotalMilliseconds:F3} header={c.HeaderWait.TotalMilliseconds:F3} body={c.BodyRead.TotalMilliseconds:F3} decode={c.Decode.TotalMilliseconds:F3} GC={sample.Gc} server queue={sample.Queue:F3} run={sample.Run:F3} resume={sample.Resume:F3} append={sample.Append:F3} sync={sample.Sync:F3}");
    }
}

static async Task TestOnlineForeignKey(Relations graph, PulseClient seed, PulsePool writers, PulseOptions options, bool rotating = false)
{
    var db = graph.Database;
    await seed.ExecuteAsync("create table graph.owners(id int primary key,stamp int)");
    await seed.ExecuteAsync("create table graph.links(id int primary key,owner int)");
    await seed.BulkInsertAsync("graph.owners", ["id", "stamp"],
        Enumerable.Range(0, 1000).Select(k => new object?[] { k, 0 }).ToArray());
    for (int i = 0; i < 100000; i += 1000)
        await seed.BulkInsertAsync("graph.links", ["id", "owner"],
            Enumerable.Range(i, 1000).Select(k => new object?[] { k, k % 1000 }).ToArray());

    async Task<PulseSchemaJob> Install(bool validateOnly)
    {
        var job = await db.StartForeignKeyAsync("graph", "links", "fk_owner", ["owner"],
            "graph", "owners", ["id"], validateOnly: validateOnly);
        for (int i = 0; i < 3000; i++)
        {
            var status = await db.GetSchemaJobAsync(job);
            if (status.State != "running") return status;
            await Task.Delay(10);
        }
        throw new TimeoutException("Foreign key job did not finish");
    }
    Check((await Install(true)).State == "completed", "FK dry run");
    await seed.ExecuteAsync("update graph.links set owner=1001 where id=0");
    Check(await Install(false) is { State: "failed", Error: "FOREIGN_KEY" }, "orphan accepted");
    await seed.ExecuteAsync("update graph.links set owner=0 where id=0");
    await seed.CommandAsync(new { op = "retain_changes", max_events = 64, expire_slow = true });
    var clients = await Task.WhenAll(Enumerable.Range(0, 4).Select(async _ => await writers.RentAsync()));
    int size = int.Parse(Environment.GetEnvironmentVariable("PULSE_EF_BATCH_ROWS") ?? "64");
    // Keep four disjoint ranges within the online validator's 256-key budget.
    if (size is < 2 or > 64) throw new ArgumentOutOfRangeException(nameof(size));
    int conflicts = 0;
    var counts = new int[clients.Length];
    var samples = clients.Select(_ => new List<double>()).ToArray();
    var shared = clients.Select(_ => new List<double>()).ToArray();
    int seconds = int.Parse(Environment.GetEnvironmentVariable("PULSE_EF_LOAD_SECONDS") ?? "240");
    if (seconds is < 15 or > 1800) throw new ArgumentOutOfRangeException(nameof(seconds));
    var duration = TimeSpan.FromSeconds(seconds);
    async Task<JsonElement> Counters() =>
        (await seed.CommandAsync(new { op = "write_stats" })).GetProperty("writes");
    async Task<JsonElement> Maintenance() =>
        (await seed.CommandAsync(new { op = "write_stats" })).GetProperty("automatic");
    var startMaintenance = await Maintenance();
    var initial = await Counters();
    var allocated = GC.GetTotalAllocatedBytes(true);
    var clock = Stopwatch.StartNew();
    async Task Write(PulseClient client, int lane)
    {
        using (client)
        while (clock.Elapsed < duration)
        {
            var hot = clock.Elapsed >= duration / 2;
            var round = counts[lane] + 1;
            var rows = Enumerable.Range(lane * size, size)
                .Select(k => new object?[] { k, lane == 0 ? round : (round + k) % 1000 }).ToArray();
            // In the second half every child batch also competes for the same row.
            if (hot && lane != 0) rows[^1] = [99999, (round + lane) % 1000];
            var start = Stopwatch.GetTimestamp();
            for (int retry = 0; ; retry++)
            {
                try
                {
                    await client.BulkInsertAsync(lane == 0 ? "graph.owners" : "graph.links",
                        ["id", lane == 0 ? "stamp" : "owner"], rows, upsert: true);
                    break;
                }
                catch (PulseException e) when (e.Code == "CONFLICT" && retry < 64)
                {
                    Interlocked.Increment(ref conflicts);
                    await Task.Delay(retry + 1);
                }
            }
            (hot ? shared : samples)[lane].Add(Stopwatch.GetElapsedTime(start).TotalMilliseconds);
            Interlocked.Increment(ref counts[lane]);
        }
    }
    int readers = int.Parse(Environment.GetEnvironmentVariable("PULSE_EF_READERS") ?? "2");
    if (readers is < 0 or > 8) throw new ArgumentOutOfRangeException(nameof(readers));
    using var readPool = new PulsePool(options, Math.Max(1, readers));
    var settings = new DbContextOptionsBuilder<ReadModel>().UsePulseDB(readPool).Options;
    // Fixed-size per-reader histograms in 0.1 ms buckets, saturating at 1 s.
    var hist = Enumerable.Range(0, readers).Select(_ => new long[10001]).ToArray();
    async Task Read(int lane)
    {
        await using var reader = new ReadModel(settings);
        await reader.Database.OpenConnectionAsync();
        int last = 0;
        while (clock.Elapsed < duration)
        {
            var begin = Stopwatch.GetTimestamp();
            if (lane % 2 == 0)
            {
                var parent = await reader.Set<LoadOwner>().AsNoTracking().SingleAsync(p => p.Id == 0);
                Check(parent.Stamp >= last, "reader saw older committed stamp");
                last = parent.Stamp;
            }
            else
            {
                var link = await reader.Set<LoadLink>().AsNoTracking().SingleAsync(p => p.Id == 99999);
                Check(link.Owner is >= 0 and < 1000, "orphan observed");
            }
            hist[lane][Math.Min(10000, (int)Math.Ceiling(Stopwatch.GetElapsedTime(begin).TotalMilliseconds * 10))]++;
        }
    }
    var writes = Task.WhenAll(clients.Select(Write).Concat(Enumerable.Range(0, readers).Select(Read)));
    async Task Measure(bool dry)
    {
        var before = counts.Select((_, i) => Volatile.Read(ref counts[i])).ToArray();
        var start = Stopwatch.GetTimestamp();
        var status = await Install(dry);
        var ms = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        var delta = before.Select((n, i) => (Volatile.Read(ref counts[i]) - n) * size).ToArray();
        Console.WriteLine($"EF FK dry={dry} {status.State} {ms:F1} ms, parent={delta[0]} child={delta.Skip(1).Sum()} writes, extra passes={status.Rounds}");
        Check(status.State == "completed", $"online FK {status}");
    }
    try
    {
        await Task.Delay(1000);
        await Measure(true);
        await Task.Delay(2000);
        await Measure(false);
        // Keep checking the installed relationship during the shared-row phase.
        await Task.Delay(duration / 2);
        await RejectOrphan(seed);
    }
    finally { await writes; }
    clock.Stop();
    if (readers > 0)
    {
        Check(hist.All(h => h.Sum() > 0), "idle reader");
        long total = hist.Sum(h => h.Sum());
        double Percentile(int p)
        {
            long seen = 0;
            for (int i = 0; i <= 10000; i++)
                if ((seen += hist.Sum(h => h[i])) * 100 >= total * p) return i / 10.0;
            throw new Exception("missing reads");
        }
        Console.WriteLine($"EF readers={readers} reads={total} p50={Percentile(50):F1} p95={Percentile(95):F1} p99={Percentile(99):F1} ms");
    }
    var final = await Counters();
    long Delta(string key) => final.GetProperty(key).GetInt64() - initial.GetProperty(key).GetInt64();
    Console.WriteLine($"Grouped writes frames={Delta("frames")} flushes={Delta("flushes")} prep={Delta("prepare_ns") / 1e9:F2}s events={Delta("events_ns") / 1e9:F2}s apply={Delta("apply_ns") / 1e9:F2}s sync={Delta("sync_ns") / 1e9:F2}s");
    if (final.TryGetProperty("sync_histogram", out _))
    {
        long[] Buckets(string name) => final.GetProperty(name).EnumerateArray()
            .Zip(initial.GetProperty(name).EnumerateArray(), (a, b) => a.GetInt64() - b.GetInt64()).ToArray();
        if (final.TryGetProperty("append_histogram", out _))
        {
            var append = Buckets("append_histogram");
            Check(append.Sum() == Delta("flushes"), "missing append timings");
            Console.WriteLine($"WAL append=[{string.Join(",", append)}]");
        }
        var sync = Buckets("sync_histogram");
        var prep = Buckets("prepare_histogram");
        Check(sync.Sum() == Delta("flushes") && prep.Sum() == Delta("flushes"), "missing group timings");
        Console.WriteLine($"WAL rows/batch={size} sync=[{string.Join(",", sync)}] prep=[{string.Join(",", prep)}] " +
            $"approx {(GC.GetTotalAllocatedBytes(true) - allocated) / Math.Max(1, counts.Sum())} process B/write batch incl reads");
    }
    Check(counts.All(n => n > 0), "idle writer");
    Check(shared.All(lane => lane.Count > 0), "idle writer in shared phase");
    var times = samples.Concat(shared).SelectMany(lane => lane).Order().ToArray();
    foreach (var phase in new[] { samples, shared })
    {
        var batches = phase.SelectMany(lane => lane).Order().ToArray();
        Console.WriteLine($"EF FK shared={phase == shared} rows={batches.Length * size} p95={batches[batches.Length * 95 / 100]:F2} p99={batches[batches.Length * 99 / 100]:F2} ms");
    }
    Console.WriteLine($"EF FK load {clock.Elapsed.TotalSeconds:F2}s, {counts[0] * size} parent and {counts.Skip(1).Sum() * size} child rows, {conflicts} write conflicts, batch p50={times[times.Length / 2]:F2} p95={times[times.Length * 95 / 100]:F2} p99={times[times.Length * 99 / 100]:F2} ms");
    for (int i = 0; i < clients.Length; i++)
    {
        var k = i * size;
        var row = await seed.ExecuteAsync(i == 0 ? "select stamp from graph.owners where id=0" : $"select owner from graph.links where id={k}");
        Check(row[0].GetProperty(i == 0 ? "stamp" : "owner").GetInt32() ==
            (i == 0 ? counts[i] : (counts[i] + k) % 1000), "lost writer update");
    }
    await RejectOrphan(seed);
    if (rotating)
    {
        var end = await Maintenance();
        long Change(string name) => end.GetProperty(name).GetInt64() - startMaintenance.GetProperty(name).GetInt64();
        Console.WriteLine($"Auto rotations={Change("rotations")} retired={Change("retired")} removed_bytes={Change("removed_bytes")} rotation_errors={end.GetProperty("rotation").GetProperty("errors")} reclaim_errors={end.GetProperty("reclamation").GetProperty("errors")}");
        Check(Change("rotations") > 0, "automatic checkpoint did not run");
    }
    else await seed.CommandAsync(new { op = "checkpoint" });
}

static async Task RejectOrphan(PulseClient client)
{
    try { await client.ExecuteAsync("update graph.links set owner=1001 where id=0"); throw new Exception("FK absent"); }
    catch (PulseException e) when (e.Code == "FOREIGN_KEY") { }
}

static async Task TestRankAndBackfill(Relations graph, PulseClient seed, PulsePool writers)
{
    for (int i = 0; i < 100000; i += 1000)
        await seed.BulkInsertAsync("graph.ratings", ["id", "score", "segment"],
            Enumerable.Range(i, 1000).Select(id => new object?[] { id, 49999 - id, id % 4 }).ToArray());
    var plan = await seed.ExecuteAsync("explain select id,score from graph.ratings where score>=-40000 and score<40000 order by score limit 20 offset 70000");
    Check(plan.GetProperty("sort").GetString() == "secondary_rank" && plan.GetProperty("rank_filtered").GetBoolean(), "filtered rank plan");
    var ratings = graph.Set<Rating>().AsNoTracking();
    var allowed = ratings.Where(x => x.Id < 65536).Select(x => x.Id);
    Check(await ratings.Where(x => allowed.Contains(x.Id)).CountAsync() == 65536, "membership boundary");
    try
    {
        await seed.ExecuteAsync("select count(*) as n from graph.ratings where id in (select id from graph.ratings where id<65537)");
        throw new Exception("silently truncated membership");
    }
    catch (PulseException e) when (e.Code == "INVALID" && e.Message.Contains("65536")) { }
    var times = new List<double>();
    for (int i = -5; i < 30; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var page = await ratings.Where(x => x.Score >= -40000 && x.Score < 40000)
            .OrderBy(x => x.Score).Skip(70000).Take(20).ToListAsync();
        if (i >= 0) times.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(page.Count == 20 && page.Select((x, j) => x.Score == 30000 + j && x.Id == 49999 - x.Score).All(x => x), "secondary page");
    }
    times.Sort();
    Console.WriteLine($"EF filtered secondary 100k p50={times[14]:F1} us p95={times[28]:F1} us");
    plan = await seed.ExecuteAsync("explain select id,score,segment from graph.ratings where segment=2 and score>=-40000 and score<40000 order by score,id limit 20 offset 18000");
    Check(plan.GetProperty("sort").GetString() == "composite_rank" && plan.GetProperty("rank_filtered").GetBoolean(), "tuple plan");
    times.Clear();
    for (int i = -5; i < 30; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var page = await ratings.Where(x => x.Segment == 2 && x.Score >= -40000 && x.Score < 40000)
            .OrderBy(x => x.Score).ThenBy(x => x.Id).Skip(18000).Take(20).ToListAsync();
        if (i >= 0) times.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(page.Count == 20 && page.Select((x, j) => x.Segment == 2 && x.Score == 32001 + 4 * j && x.Id == 49999 - x.Score).All(x => x), "tuple page");
    }
    times.Sort();
    Console.WriteLine($"EF filtered tuple 100k p50={times[14]:F1} us p95={times[28]:F1} us");
    plan = await seed.ExecuteAsync("explain select id,score,segment from graph.ratings where segment>=1 and score<40000 order by segment,score desc,id limit 20 offset 42000");
    Check(plan.GetProperty("sort").GetString() == "composite_rank", "mixed plan");
    var expected = Enumerable.Range(0, 100000).Where(id => id % 4 >= 1 && 49999 - id < 40000)
        .OrderBy(id => id % 4).ThenBy(id => id).Skip(42000).Take(20).Select(id => (long)id).ToArray();
    times.Clear();
    for (int i = -5; i < 30; i++)
    {
        var start = Stopwatch.GetTimestamp();
        var page = await ratings.Where(x => x.Segment >= 1 && x.Score < 40000)
            .OrderBy(x => x.Segment).ThenByDescending(x => x.Score).ThenBy(x => x.Id).Skip(42000).Take(20).ToListAsync();
        if (i >= 0) times.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(page.Select(r => r.Id).SequenceEqual(expected), "mixed ranked page");
    }
    times.Sort();
    Console.WriteLine($"EF mixed tuple 100k p50={times[14]:F1} us p95={times[28]:F1} us");
    var reverse = await ratings.OrderByDescending(x => x.Segment).ThenByDescending(x => x.Score)
        .Skip(25400).Take(20).ToListAsync();
    Check(reverse.Count == 20 && reverse.Select((x, j) => x.Segment == 2 && x.Id == 1602 + 4 * j).All(x => x), "reverse tuple");
    var db = graph.Database;
    async Task<PulseSchemaJob> AwaitUnique(ulong jobId)
    {
        for (int i = 0; i < 3000; i++)
        {
            var job = await db.GetSchemaJobAsync(jobId);
            if (job.State != "running") return job;
            await Task.Delay(5);
        }
        throw new TimeoutException("Unique validation did not finish");
    }
    var validation = Stopwatch.GetTimestamp();
    var dry = await db.StartUniqueConstraintAsync("graph", "ratings", "uq_rating", ["segment", "score"], validateOnly: true);
    Check((await AwaitUnique(dry)).State == "completed", "unique validation");
    Console.WriteLine($"EF validate existing index 100k {Stopwatch.GetElapsedTime(validation).TotalMilliseconds:F1} ms");
    await seed.ExecuteAsync("update graph.ratings set score=-49996 where id=99999");
    var bad = await db.StartUniqueConstraintAsync("graph", "ratings", "uq_rating", ["segment", "score"]);
    Check(await AwaitUnique(bad) is { State: "failed", Error: "DUPLICATE_KEY" }, "duplicate job");
    await seed.ExecuteAsync("update graph.ratings set score=-50000 where id=99999");
    var install = Stopwatch.GetTimestamp();
    var active = await db.StartUniqueConstraintAsync("graph", "ratings", "uq_rating", ["score", "segment"]);
    for (int n = 0; n < 20; n++)
        await seed.ExecuteAsync($"update graph.ratings set score={-80001 - n} where id=99999");
    var status = await AwaitUnique(active);
    Check(status.State == "completed", $"online unique job {status}");
    Console.WriteLine($"EF install new unique index 100k + 20 writes {Stopwatch.GetElapsedTime(install).TotalMilliseconds:F1} ms");
    Check(!await db.CancelSchemaJobAsync(active), "completed job cancellation");
    try { await seed.ExecuteAsync("update graph.ratings set score=-49996 where id=99999"); throw new Exception("constraint absent"); }
    catch (PulseException e) when (e.Code == "DUPLICATE_KEY") { }
    await seed.ExecuteAsync("alter table graph.ratings drop constraint uq_rating");
    await seed.CommandAsync(new { op = "retain_changes", max_events = 64, expire_slow = true });
    var clients = await Task.WhenAll(Enumerable.Range(0, 4).Select(async _ => await writers.RentAsync()));
    int conflicts = 0, committed = 0;
    async Task Write(PulseClient client, int lane)
    {
        using (client)
        for (int round = 0; round < 8; round++)
        {
            var rows = Enumerable.Range(1000 + lane * 256, 256)
                .Select(k => new object?[] { k, 1000000 + round * 100000 + k, k % 4 }).ToArray();
            for (int retry = 0; ; retry++)
            {
                try { await client.BulkInsertAsync("graph.ratings", ["id", "score", "segment"], rows, upsert: true); break; }
                catch (PulseException e) when (e.Code == "CONFLICT" && retry < 64)
                {
                    Interlocked.Increment(ref conflicts);
                    await Task.Delay(retry + 1);
                }
            }
            Interlocked.Add(ref committed, rows.Length);
        }
    }
    var busy = Stopwatch.GetTimestamp();
    var jobId = await db.StartUniqueConstraintAsync("graph", "ratings", "uq_busy", ["score", "segment"]);
    var writes = Task.WhenAll(clients.Select(Write));
    var result = await AwaitUnique(jobId);
    var during = Volatile.Read(ref committed);
    var publishMs = Stopwatch.GetElapsedTime(busy).TotalMilliseconds;
    await writes;
    Check(result.State == "completed" && committed == 8192, $"validation under load {result}");
    Console.WriteLine($"EF unique under load {publishMs:F1} ms, {during} rows by observed completion, {committed} rows in {Stopwatch.GetElapsedTime(busy).TotalMilliseconds:F1} ms, {conflicts} write conflicts");
    for (int lane = 0; lane < 4; lane++)
    {
        var key = 1000 + lane * 256;
        var sample = await seed.ExecuteAsync($"select score from graph.ratings where id={key}");
        Check(sample[0].GetProperty("score").GetInt32() == 1700000 + key, "final writer value");
    }
    try { await seed.ExecuteAsync("update graph.ratings set score=1701000 where id=1004"); throw new Exception("late duplicate accepted"); }
    catch (PulseException e) when (e.Code == "DUPLICATE_KEY") { }
    await seed.ExecuteAsync("alter table graph.ratings drop constraint uq_busy");
    try { await db.StartCheckConstraintAsync("graph", "ratings", "ck_bad", "segment >= 0), CHECK(id > 0"); throw new Exception("unbalanced CHECK accepted"); }
    catch (NotSupportedException) { }
    var checkJob = await db.StartCheckConstraintAsync("graph", "ratings", "ck_segment", "segment >= 0");
    Check((await AwaitUnique(checkJob)).State == "completed", "online CHECK");
    try { await seed.ExecuteAsync("update graph.ratings set segment=-1 where id=1000"); throw new Exception("CHECK missing"); }
    catch (PulseException e) when (e.Code == "CHECK_VIOLATION") { }
    await seed.ExecuteAsync("alter table graph.ratings drop check ck_segment");
    var startJob = Stopwatch.GetTimestamp();
    var id = await db.StartVersionBackfillAsync("graph", "ratings", "version", 512, maxBatches: 1);
    async Task<PulseSchemaJob> Wait()
    {
        for (int i = 0; i < 3000; i++)
        {
            var job = await db.GetSchemaJobAsync(id);
            if (job.State != "running") return job;
            await Task.Delay(10);
        }
        throw new TimeoutException("Backfill did not finish");
    }
    Check(await Wait() is { State: "interrupted", Rounds: 1, AutoResume: false }, "paused version migration");
    var saved = await seed.ExecuteAsync("update graph.ratings as r set score=888 where id=99999 and version=0 returning version");
    var token = saved.GetProperty("version").GetInt64();
    await db.ResumeSchemaJobAsync(id);
    var completed = await Wait();
    Check(completed is { State: "completed", Rounds: 196 }, $"backfill status {completed}");
    Console.WriteLine($"EF online 100k backfill with pause and resume {Stopwatch.GetElapsedTime(startJob).TotalMilliseconds:F1} ms");
    var row = (await seed.ExecuteAsync("select score,version from graph.ratings where id=99999"))[0];
    Check(row.GetProperty("version").GetInt64() == token && row.GetProperty("score").GetInt32() == 888, "foreground version preserved");
}

static async Task TestUnique(DbContextOptions<Inventory> settings)
{
    await using var db = new Inventory(settings);
    await using var other = new Inventory(settings);
    var a = new Badge { GroupId = 1, Code = "a" };
    var b = new Badge { GroupId = 1, Code = "b" };
    db.Add(a);
    other.Add(b);
    await db.SaveChangesAsync();
    await other.SaveChangesAsync();
    var start = Stopwatch.GetTimestamp();
    for (int i = 0; i < 20; i++)
    {
        await using var tx = await db.Database.BeginTransactionAsync();
        a.Code = "a" + i;
        await db.SaveChangesAsync();
        b.Code = "b" + i;
        await other.SaveChangesAsync();
        await tx.CommitAsync();
    }
    Console.WriteLine($"EF 20 overlapping unique update pairs {Stopwatch.GetElapsedTime(start).TotalMilliseconds:F1} ms");
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        a.Code = "race";
        await db.SaveChangesAsync();
        b.Code = "race";
        await other.SaveChangesAsync();
        try { await tx.CommitAsync(); throw new Exception("duplicate committed"); }
        catch (PulseException e) when (e.Code == "CONFLICT") { }
    }
    var rows = await other.Set<Badge>().AsNoTracking().ToListAsync();
    Check(rows.Count == 2 && rows.Single(x => x.Id == a.Id).Code == "a19" &&
        rows.Single(x => x.Id == b.Id).Code == "race", "unique race winner");
}

static async Task TestBatches(DbContextOptions<Inventory> settings, PulseClient observer)
{
    async Task<JsonElement> Counters() => (await observer.CommandAsync(new { op = "write_stats" })).GetProperty("writes");
    await using var db = new Inventory(settings);
    foreach (var mode in new[] { AutoTransactionBehavior.Always, AutoTransactionBehavior.WhenNeeded })
    {
        db.Database.AutoTransactionBehavior = mode;
        var beforeGraph = await Counters();
        var times = new List<double>();
        for (int n = 0; n < 10; n++)
        {
            var parents = new[] { new Bin(), new Bin() };
            var children = Enumerable.Range(0, 62).Select(i => new Stock { Bin = parents[i % 2], Qty = i }).ToArray();
            db.AddRange(children);
            var begin = Stopwatch.GetTimestamp();
            Check(await db.SaveChangesAsync() == 64, "graph count");
            times.Add(Stopwatch.GetElapsedTime(begin).TotalMilliseconds);
            Check(parents.All(p => p.Id > 0) && parents[0].Id != parents[1].Id &&
                children.Select(c => c.Id).Distinct().Count() == 62 &&
                children.Select((c, i) => c.Id > 0 && c.BinId == parents[i % 2].Id).All(ok => ok), "generated graph");
            db.ChangeTracker.Clear();
            var bin = parents[0].Id;
            Check(await db.Set<Stock>().Where(s => s.BinId == bin).SumAsync(s => s.Qty) == 930, "stored parent mapping");
        }
        var afterGraph = await Counters();
        var path = mode == AutoTransactionBehavior.Always ? "direct_commits" : "frames";
        Check(afterGraph.GetProperty(path).GetInt64() - beforeGraph.GetProperty(path).GetInt64() == 10, "identity batch path");
        times.Sort();
        Console.WriteLine($"EF identity graph {mode} median={(times[4]+times[5])/2:F2} ms");
    }
    var rows = Enumerable.Range(100, 64).Select(k => new StockLine { Site = k, Code = "batch" }).ToArray();
    db.AddRange(rows);
    Check(await db.SaveChangesAsync() == rows.Length && rows.All(r => r.Version > 0) &&
        rows.Select(r => r.Version).Distinct().Count() == rows.Length, "batch insert versions");
    foreach (var mode in new[] { AutoTransactionBehavior.Always, AutoTransactionBehavior.WhenNeeded })
    {
        db.Database.AutoTransactionBehavior = mode;
        var before = await Counters();
        var times = new double[25];
        for (int n = 0; n < times.Length; n++)
        {
            var previous = rows.Select(r => r.Version).ToArray();
            foreach (var r in rows) r.Qty++;
            var start = Stopwatch.GetTimestamp();
            Check(await db.SaveChangesAsync() == 64, "batch count");
            times[n] = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
            Check(rows.Select((r, i) => r.Version > previous[i]).All(v => v), "version propagation");
        }
        var after = await Counters();
        var counter = mode == AutoTransactionBehavior.Always ? "direct_commits" : "frames";
        Check(after.GetProperty(counter).GetInt64() - before.GetProperty(counter).GetInt64() == times.Length, "one frame per save");
        Array.Sort(times);
        Console.WriteLine($"EF 64 versioned updates {mode} p50={times[12]:F2} p95={times[23]:F2} ms");
    }
    await using var other = new Inventory(settings);
    var lines = other.Set<StockLine>();
    var victim = await lines.SingleAsync(p => p.Site == 163);
    victim.Qty++;
    await other.SaveChangesAsync();
    var baseline = rows[0].Version;
    foreach (var r in rows) r.Qty++;
    try { await db.SaveChangesAsync(); throw new Exception("accepted stale batch"); }
    catch (DbUpdateConcurrencyException ex) { Check(ex.Entries.Single().Entity == rows[^1], "wrong stale entry"); }
    Check(rows[0].Version == baseline && (await lines.AsNoTracking().SingleAsync(p => p.Site == 100)).Qty == 50,
        "stale batch committed partial state");
    db.ChangeTracker.Clear();
    var beforeGroup = await Counters();
    await Task.WhenAll(Enumerable.Range(100, 4).Select(async site =>
    {
        await using var writer = new Inventory(settings);
        var item = await writer.Set<StockLine>().SingleAsync(p => p.Site == site);
        for (int n = 0; n < 50; n++)
        {
            var token = item.Version;
            item.Qty++;
            await writer.SaveChangesAsync();
            Check(item.Version > token, "group token");
        }
        Check((await writer.Set<StockLine>().AsNoTracking().SingleAsync(p => p.Site == site)).Version == item.Version, "stored version");
    }));
    var afterGroup = await Counters();
    long Delta(string key) => afterGroup.GetProperty(key).GetInt64() - beforeGroup.GetProperty(key).GetInt64();
    Check(Delta("frames") == 200 && Delta("direct_commits") == 0, "generated updates bypassed groups");
    Console.WriteLine($"EF single versioned updates frames={Delta("frames")} flushes={Delta("flushes")}");
    var deleting = await db.Set<StockLine>().Where(r => r.Site >= 100).OrderBy(r => r.Site).Take(64).ToListAsync();
    Check(deleting.Count == 64, "delete fixture");
    victim.Qty++;
    await other.SaveChangesAsync();
    db.RemoveRange(deleting);
    try { await db.SaveChangesAsync(); throw new Exception("accepted stale delete"); }
    catch (DbUpdateConcurrencyException ex) { Check(ex.Entries.Single().Entity == deleting[^1], "stale delete entry"); }
    Check(await lines.CountAsync(r => r.Site >= 100) == 64, "partial batch delete");
    db.ChangeTracker.Clear();
    db.RemoveRange(await db.Set<StockLine>().Where(r => r.Site >= 100).Take(64).ToListAsync());
    var beforeDelete = await Counters();
    Check(await db.SaveChangesAsync() == 64 && await lines.CountAsync(r => r.Site >= 100) == 0, "guarded batch delete");
    Check((await Counters()).GetProperty("frames").GetInt64() == beforeDelete.GetProperty("frames").GetInt64()+1, "delete frame");
    db.AddRange(Enumerable.Range(200, 65).Select(k => new StockLine { Site = k, Code = "fallback" }));
    Check(await db.SaveChangesAsync() == 65, "two-frame save");
    db.ChangeTracker.Clear();
    foreach (var count in new[] { 1, 130 })
    {
        var section = new Section { Bin = new Bin(), Number = count };
        var parts = Enumerable.Range(0, count).Select(i => new Part { Section = section }).ToArray();
        db.AddRange(parts);
        Check(await db.SaveChangesAsync() == count + 2 && section.BinId == section.Bin.Id && section.BinId > 0 &&
            parts.All(p => p.Owner == section.BinId && p.SectionNo == count), "generated composite graph");
        db.ChangeTracker.Clear();
        Check(await db.Set<Part>().CountAsync(p => p.Owner == section.BinId && p.SectionNo == count) == count,
            "stored composite references");
    }
    await TestBulk(settings);
    await TestStreaming(settings);
}

static async Task TestBulk(DbContextOptions<Inventory> settings)
{
    await using var db = new Inventory(settings);
    await using var observer = new Inventory(settings);
    var duplicates = Enumerable.Range(1000, 129).Select(i => new StockLine { Site = i, Code = "dup" })
        .Append(new StockLine { Site = 200, Code = "fallback" }).ToArray();
    try { await db.BulkInsertAsync(duplicates); throw new Exception("accepted duplicate in third group"); }
    catch (DbUpdateException) { }
    Check(duplicates.All(d => d.Version == 0) && !db.ChangeTracker.Entries().Any() &&
        await observer.Set<StockLine>().CountAsync(d => d.Site >= 1000) == 0, "insert rollback");
    try { await db.BulkUpdateAsync(new[] { new Stamp() }); throw new Exception("missing update key"); }
    catch (InvalidOperationException) { }
    try { await db.BulkInsertAsync(new[] { new Stamp() }, new CancellationToken(true)); throw new Exception("ignored cancellation"); }
    catch (OperationCanceledException) { }
    var rows = Enumerable.Range(0, 192).Select(i => new Stamp { Qty = i }).ToArray();
    Check(await db.BulkInsertAsync(rows) == rows.Length && rows.All(r => r.Id > 0 && r.Time.Length == 8) &&
        !db.ChangeTracker.Entries().Any(), "bulk insert results");
    var id = rows[0].Id;
    var last = rows[^1].Id;
    var old = rows[0].Time.ToArray();
    var victim = await observer.Set<Stamp>().SingleAsync(p => p.Id == last);
    victim.Qty++;
    await observer.SaveChangesAsync();
    foreach (var r in rows) r.Qty++;
    try { await db.BulkUpdateAsync(rows); throw new Exception("stale bulk update"); }
    catch (DbUpdateConcurrencyException e) { Check(e.Entries.Single().Entity == rows[^1], "third frame stale entry"); }
    Check(rows[0].Time.SequenceEqual(old) && !db.ChangeTracker.Entries().Any() &&
        (await observer.Set<Stamp>().AsNoTracking().SingleAsync(p => p.Id == id)).Qty == 0, "bulk rollback");
    rows[^1].Time = victim.Time;
    Check(db.BulkUpdate(rows) == 192 && !rows[0].Time.SequenceEqual(old), "bulk update retry");
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        foreach (var r in rows) r.Qty++;
        Check(await db.BulkUpdateAsync(rows) == rows.Length, "explicit bulk");
        await tx.RollbackAsync();
    }
    Check((await observer.Set<Stamp>().AsNoTracking().SingleAsync(p => p.Id == id)).Qty == 1, "caller rollback");
    db.Add(new Bin());
    try { db.BulkInsert(new[] { new Bin() }); throw new Exception("flushed unrelated entries"); }
    catch (InvalidOperationException) { Check(db.ChangeTracker.HasChanges(), "pending change lost"); }
    db.ChangeTracker.Clear();
    Check(db.BulkInsert(Array.Empty<Stamp>()) == 0, "empty bulk");
    foreach (var mode in new[] { AutoTransactionBehavior.Always, AutoTransactionBehavior.WhenNeeded })
    {
        db.Database.AutoTransactionBehavior = mode;
        var insert = new double[7];
        var update = new double[7];
        for (int n = 0; n < insert.Length; n++)
        {
            var batch = Enumerable.Range(0, 192).Select(i => new Stamp { Qty = i }).ToArray();
            var start = Stopwatch.GetTimestamp();
            Check(await db.BulkInsertAsync(batch) == batch.Length, "benchmark insert");
            insert[n] = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
            foreach (var r in batch) r.Qty++;
            start = Stopwatch.GetTimestamp();
            Check(await db.BulkUpdateAsync(batch) == batch.Length, "benchmark update");
            update[n] = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        }
        Console.WriteLine($"EF bulk 192 {mode} median insert={insert.Order().ElementAt(3):F2} update={update.Order().ElementAt(3):F2} ms");
    }
}

static async Task TestStreaming(DbContextOptions<Inventory> settings)
{
    await using var db = new Inventory(settings);
    await using var reader = new Inventory(settings);
    var lines = reader.Set<StockLine>().AsNoTracking();
    var tracked = 0;
    db.ChangeTracker.Tracked += (_, _) => tracked++;
    async IAsyncEnumerable<Stamp> Source(int count)
    {
        Stamp? previous = null;
        for (int i = 0; i < count; i++)
        {
            if (i % 64 == 0)
            {
                if (previous != null) Check(previous.Id > 0 && previous.Time.Length == 8, "read past batch boundary");
                await Task.Yield();
            }
            previous = new Stamp { Qty = i };
            yield return previous;
        }
    }
    var start = Stopwatch.GetTimestamp();
    Check(await db.BulkInsertStreamAsync(Source(4097)) == 4097, "stream final partial group");
    Console.WriteLine($"EF stream 4097 rows {Stopwatch.GetElapsedTime(start).TotalMilliseconds:F2} ms");
    // Sample one row per completed request. A materialized stream would
    // retain all 16 samples while enumerating the final batch.
    var samples = new List<WeakReference<Stamp>>();
    async IAsyncEnumerable<Stamp> RetentionProbe()
    {
        await foreach (var row in Source(1089))
        {
            if (row.Qty % 64 == 0 && row.Qty < 1024) samples.Add(new(row));
            if (row.Qty == 1088)
            {
                GC.Collect(2, GCCollectionMode.Forced, blocking: true);
                var live = samples.Count(w => w.TryGetTarget(out _));
                Console.WriteLine($"EF stream retained {live}/{samples.Count} sampled older rows");
                Check(live <= 1, "provider retained completed batches");
            }
            yield return row;
        }
    }
    Check(await db.BulkInsertStreamAsync(RetentionProbe()) == 1089, "retention probe");
    var rows = Enumerable.Range(5000, 130).Select(i => new StockLine { Site = i, Code = "stream" }).ToArray();
    Check(await db.BulkInsertStreamAsync(rows.ToAsyncEnumerable(), 17) == 130, "custom batch");
    foreach (var row in rows) row.Qty = 10;
    var before = rows[0].Version;
    Check(await db.BulkUpdateNativeAsync(rows) == 130 && rows[0].Version > before && tracked == 0, "native composite update");
    Check(await lines.Where(p => p.Site >= 5000).SumAsync(p => p.Qty) == 1300, "stored native updates");
    var rest = Enumerable.Range(6000, 65).Select(i => new StockLine { Site = i, Code = "stream" }).ToArray();
    rest[^1] = new StockLine { Site = 5000, Code = "stream" };
    try { await db.BulkInsertStreamAsync(rest.ToAsyncEnumerable()); throw new Exception("accepted duplicate"); }
    catch (DbUpdateException) { }
    Check(await lines.CountAsync(p => p.Site >= 6000) == 64, "autocommit prefix");
    await using (var tx = await db.Database.BeginTransactionAsync())
    {
        Check(tx.SupportsSavepoints, "EF savepoints unavailable");
        await db.BulkInsertStreamAsync(new[] { new StockLine { Site = 7000, Code = "keep" } }.ToAsyncEnumerable());
        tx.CreateSavepoint("manual");
        await db.BulkInsertStreamAsync(new[] { new StockLine { Site = 7001, Code = "undo" } }.ToAsyncEnumerable());
        await tx.RollbackToSavepointAsync("manual");
        tx.ReleaseSavepoint("manual");
        foreach (var row in rows) row.Qty = 11;
        rows[^1].Version++;
        try { await db.BulkUpdateNativeAsync(rows.ToAsyncEnumerable()); throw new Exception("stale stream"); }
        catch (DbUpdateConcurrencyException e) { Check(e.Message.Contains("129"), "global stale index"); }
        Check(tracked == 0, "stream used change tracker");
        using var cancel = new CancellationTokenSource();
        async IAsyncEnumerable<StockLine> StopEarly()
        {
            for (int i = 0; i < 65; i++)
            {
                if (i == 64) cancel.Cancel();
                await Task.Yield();
                yield return new StockLine { Site = i + 9000, Code = "cancel" };
            }
        }
        try { await db.BulkInsertStreamAsync(StopEarly(), cancellationToken: cancel.Token); throw new Exception("ignored cancellation"); }
        catch (OperationCanceledException) { }
        db.AddRange(Enumerable.Range(8000, 66).Select(i => new StockLine { Site = i, Code = "undo" }));
        db.Add(new StockLine { Site = 5000, Code = "stream" });
        try { await db.SaveChangesAsync(); throw new Exception("duplicate save"); }
        catch (DbUpdateException) { }
        db.ChangeTracker.Clear();
        db.Add(new StockLine { Site = 7002, Code = "after" });
        await db.SaveChangesAsync();
        Check(await lines.CountAsync(p => p.Site >= 7000) == 0, "transaction leaked");
        await tx.CommitAsync();
    }
    Check(await lines.CountAsync(p => p.Site >= 7000) == 2 && await lines.CountAsync(p => p.Site == 7001) == 0 &&
          await lines.Where(p => p.Site >= 5000 && p.Site < 6000).SumAsync(p => p.Qty) == 1300, "savepoint rollback");
    db.ChangeTracker.Clear();
    var sample = Enumerable.Range(0, 192).Select(i => new Stamp { Qty = i }).ToArray();
    await db.BulkInsertStreamAsync(sample.ToAsyncEnumerable());
    var times = new[] { new List<double>(), new List<double>() };
    var bytes = new long[2];
    for (int n = 0; n < 16; n++)
    {
        int mode = n % 2;
        foreach (var row in sample) row.Qty++;
        long allocated = GC.GetTotalAllocatedBytes(true);
        start = Stopwatch.GetTimestamp();
        await using (var tx = await db.Database.BeginTransactionAsync())
        {
            if (mode == 0) await db.BulkUpdateAsync(sample);
            else await db.BulkUpdateNativeAsync(sample);
            await tx.CommitAsync();
        }
        times[mode].Add(Stopwatch.GetElapsedTime(start).TotalMilliseconds);
        bytes[mode] += GC.GetTotalAllocatedBytes(true) - allocated;
    }
    for (int i = 0; i < 2; i++)
    {
        times[i].Sort();
        Console.WriteLine($"EF native={i == 1} 192 updates median={(times[i][3]+times[i][4])/2:F2} ms approx {bytes[i]/8/192} B/row");
    }
    Check((await reader.Set<Stamp>().AsNoTracking().SingleAsync(s => s.Id == sample[0].Id)).Qty == 16, "native version roundtrip");
}

static async Task TestVersions(DbContextOptions<Inventory> settings)
{
    await using var db = new Inventory(settings);
    await using var other = new Inventory(settings);
    var a = new StockLine { Site = 1, Code = "x" };
    var b = new StockLine { Site = 2, Code = "x" };
    var stamp = new Stamp();
    db.AddRange(a, b, stamp);
    await db.SaveChangesAsync();
    Check(a.Version > 0 && b.Version > 0 && a.Version != b.Version, "generated versions");
    Check(stamp.Id > 0 && stamp.Time.Length == 8, "identity plus binary version");
    var old = stamp.Time;
    stamp.Qty++;
    await db.SaveChangesAsync();
    Check(!stamp.Time.SequenceEqual(old) && (await other.Set<Stamp>().SingleAsync()).Time.SequenceEqual(stamp.Time), "binary version roundtrip");
    var stale = await other.Set<StockLine>().SingleAsync(p => p.Site == 1);
    // A correct generated version cannot compensate for a wrong manual token.
    other.Entry(stale).Property(x => x.Manual).OriginalValue = 99;
    stale.Qty++;
    await ExpectConflict(other);
    other.Entry(stale).Property(x => x.Manual).OriginalValue = null;
    a.Manual = 1;
    var times = new List<double>();
    for (int i = -5; i < 30; i++)
    {
        var before = a.Version;
        a.Qty++;
        var start = Stopwatch.GetTimestamp();
        await db.SaveChangesAsync();
        if (i >= 0) times.Add(Stopwatch.GetElapsedTime(start).TotalMicroseconds);
        Check(a.Version > before, "version refresh");
    }
    times.Sort();
    Console.WriteLine($"EF guarded composite save p50={times[14]:F1} us p95={times[28]:F1} us");
    // Hold each guarded write open across an independent commit from a second session.
    var overlap = Stopwatch.GetTimestamp();
    for (int i = 0; i < 20; i++)
    {
        await using var tx = await db.Database.BeginTransactionAsync();
        a.Qty++;
        await db.SaveChangesAsync();
        Check(await other.Set<Stamp>().ExecuteUpdateAsync(s => s.SetProperty(p => p.Qty, p => p.Qty + 1)) == 1, "other commit");
        await tx.CommitAsync();
    }
    Console.WriteLine($"EF unrelated commits 20/20 in {Stopwatch.GetElapsedTime(overlap).TotalMilliseconds:F1} ms");
    Check((await db.Set<Stamp>().AsNoTracking().SingleAsync()).Qty == 21, "unrelated writes persisted");
    overlap = Stopwatch.GetTimestamp();
    for (int i = 0; i < 20; i++)
    {
        await using var tx = await db.Database.BeginTransactionAsync();
        a.Qty++;
        await db.SaveChangesAsync();
        Check(await other.Set<StockLine>().Where(p => p.Site == 2).ExecuteUpdateAsync(s => s.SetProperty(p => p.Qty, p => p.Qty + 1)) == 1, "same table write");
        await tx.CommitAsync();
    }
    Console.WriteLine($"EF disjoint rows 20/20 in {Stopwatch.GetElapsedTime(overlap).TotalMilliseconds:F1} ms");
    var second = await db.Set<StockLine>().AsNoTracking().SingleAsync(p => p.Site == 2);
    Check(second.Qty == 20 && second.Version > a.Version, "independent versions committed out of order");
    async Task ExpectConflict(Inventory context)
    {
        try { await context.SaveChangesAsync(); throw new Exception("accepted stale version"); }
        catch (DbUpdateConcurrencyException e) { Check(e.Entries.Count == 1, "conflict entry"); }
    }
    stale.Qty++;
    await ExpectConflict(other);
    // Now the manual token matches and only the generated version is stale.
    other.Entry(stale).Property(x => x.Manual).OriginalValue = a.Manual;
    other.Remove(stale);
    await ExpectConflict(other);
    var lines = db.Set<StockLine>().AsNoTracking();
    Check(await lines.Where(p => p.Site == 1).ExecuteUpdateAsync(s => s.SetProperty(p => p.Qty, p => p.Qty + 1)) == 1, "set version");
    var current = await lines.SingleAsync(p => p.Site == 1);
    Check(current.Version > a.Version && current.Qty == a.Qty + 1 &&
          (await lines.SingleAsync(p => p.Site == 2)).Version == second.Version, "composite isolation");
    db.Remove(a);
    await ExpectConflict(db);
    db.ChangeTracker.Clear();
    db.Remove(current);
    Check(await db.SaveChangesAsync() == 1 && (await lines.SingleAsync()).Site == 2, "guarded delete");
}

sealed class FlagSample
{
    public int Id { get; set; }
    public int Bucket { get; set; }
    public bool Enabled { get; set; }
}

sealed class Stamp
{
    public int Id { get; set; }
    public int Qty { get; set; }
    public byte[] Time { get; set; } = null!;
}

sealed class StockLine
{
    public int Site { get; set; }
    public required string Code { get; set; }
    public int? Manual { get; set; }
    public int Qty { get; set; }
    public long Version { get; set; }
}

sealed class Section
{
    public required Bin Bin { get; set; }
    public long BinId { get; set; }
    public int Number { get; set; }
}
sealed class Part
{
    public int Id { get; set; }
    public long Owner { get; set; }
    public int SectionNo { get; set; }
    public required Section Section { get; set; }
}

sealed class Bin { public long Id { get; set; } }
sealed class Stock
{
    public int Id { get; set; }
    public long BinId { get; set; }
    public required Bin Bin { get; set; }
    public int Version { get; set; }
    public int Qty { get; set; }
    public decimal Price { get; set; }
}

sealed class Badge
{
    public int Id { get; set; }
    public int GroupId { get; set; }
    public required string Code { get; set; }
    public long Version { get; set; }
}

sealed class Inventory(DbContextOptions<Inventory> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        model.Entity<Badge>().ToTable("badges", "inv").Property(p => p.Version).IsRowVersion();
        model.Entity<Badge>().HasIndex(p => new { p.GroupId, p.Code }).IsUnique();
        model.Entity<FlagSample>().ToTable("flag_samples", "inv").Property(p => p.Id).ValueGeneratedNever();
        model.Entity<Stamp>().ToTable("stamps", "inv").Property(p => p.Time).IsRowVersion().IsRequired();
        model.Entity<StockLine>().ToTable("lines", "inv").HasKey(p => new { p.Site, p.Code });
        model.Entity<StockLine>().Property(p => p.Version).IsRowVersion();
        model.Entity<StockLine>().Property(p => p.Manual).IsConcurrencyToken();
        model.Entity<Section>().ToTable("sections", "inv").HasKey(s => new { s.BinId, s.Number });
        model.Entity<Part>().ToTable("parts", "inv").HasOne(p => p.Section).WithMany()
            .HasForeignKey(p => new { p.Owner, p.SectionNo });
        model.Entity<Bin>().ToTable("bins", "inv");
        model.Entity<Stock>().ToTable("stock", "inv");
        model.Entity<Stock>().Property(p => p.Version).IsConcurrencyToken();
        model.Entity<Stock>().Property(p => p.Price).HasPrecision(18, 2);
    }
}

sealed class LoadOwner { public int Id { get; set; } public int Stamp { get; set; } }
sealed class LoadLink { public int Id { get; set; } public int Owner { get; set; } }
sealed class ReadModel(DbContextOptions<ReadModel> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        model.Entity<LoadOwner>().ToTable("owners", "graph");
        model.Entity<LoadLink>().ToTable("links", "graph");
    }
}

sealed class Parent
{
    public long Id { get; set; }
    public required string Title { get; set; }
    public List<Child> Children { get; } = [];
}

sealed class Child
{
    public long Id { get; set; }
    public long ParentId { get; set; }
    public required Parent Parent { get; set; }
}

sealed class Rating
{
    public long Id { get; set; }
    public int Segment { get; set; }
    public long Score { get; set; }
}

sealed class Relations(DbContextOptions<Relations> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        model.Entity<Rating>().ToTable("ratings", "graph").Property(p => p.Id).ValueGeneratedNever();
        model.Entity<Rating>().HasIndex(p => p.Score);
        model.Entity<Rating>().HasIndex(p => new { p.Segment, p.Score }).IsDescending(false, true);
        model.Entity<Parent>().ToTable("parents", "graph").Property(p => p.Id).ValueGeneratedNever();
        model.Entity<Child>().ToTable("children", "graph").Property(p => p.Id).ValueGeneratedNever();
        model.Entity<Child>().HasOne(c => c.Parent).WithMany(p => p.Children)
            .HasForeignKey(c => c.ParentId).OnDelete(DeleteBehavior.Cascade);
    }
}

[DbContext(typeof(Relations)), Migration("20261218000001_Initial")]
public sealed class Initial : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.EnsureSchema("history");
        migration.CreateTable("events", t => new { id = t.Column<long>(nullable: false) },
            schema: "history", constraints: t => t.PrimaryKey("pk_events", e => e.id));
    }
}

[DbContext(typeof(Relations)), Migration("20261218000002_AddNote")]
public sealed class AddNote : Migration
{
    protected override void Up(MigrationBuilder migration)
        => migration.AddColumn<string>("note", "events", schema: "history", nullable: true);
}

[DbContext(typeof(Relations)), Migration("20261220000003_AddVersion")]
public sealed class AddVersion : Migration
{
    protected override void Up(MigrationBuilder migration)
        => migration.AddColumn<long>("version", "events", schema: "history", rowVersion: true, nullable: false);
}

[DbContext(typeof(Relations)), Migration("20261220000004_UniqueNotes")]
public sealed class UniqueNotes : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.CreateIndex("ix_event_pair", "events", new[] { "note", "id" }, schema: "history", unique: true);
        migration.AddUniqueConstraint("uq_event_note", "events", "note", schema: "history");
    }
}

[DbContext(typeof(Relations)), Migration("20261220000005_InlineKeys")]
public sealed class InlineKeys : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.CreateTable("aliases", t => new { id = t.Column<int>(nullable: false), code = t.Column<int>(nullable: false) },
            schema: "history", constraints: t =>
            {
                t.PrimaryKey("pk_aliases", e => e.id);
                t.UniqueConstraint("uq_alias_code", e => e.code);
            });
    }
}

[DbContext(typeof(Relations)), Migration("20261220000006_RemoveKeys")]
public sealed class RemoveKeys : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.DropIndex("ix_event_pair", "events", "history");
        migration.DropUniqueConstraint("uq_event_note", "events", "history");
        migration.DropUniqueConstraint("uq_alias_code", "aliases", "history");
    }
}

[DbContext(typeof(Relations)), Migration("20261220000007_Rules")]
public sealed class Rules : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.CreateTable("links", t => new { id = t.Column<int>(), parent = t.Column<long>(), n = t.Column<int>() },
            schema: "history", constraints: t =>
            {
                t.PrimaryKey("pk_links", e => e.id);
                t.ForeignKey("fk_link", e => e.parent, "events", "id", principalSchema: "history");
                t.CheckConstraint("ck_low", "n > 0");
            });
    }
}

[DbContext(typeof(Relations)), Migration("20261220000008_ReplaceRules")]
public sealed class ReplaceRules : Migration
{
    protected override void Up(MigrationBuilder migration)
    {
        migration.DropForeignKey("fk_link", "links", "history");
        migration.DropCheckConstraint("ck_low", "links", "history");
        migration.AddForeignKey("fk_new", "links", "parent", "events", schema: "history",
            principalSchema: "history", principalColumn: "id");
        migration.AddCheckConstraint("ck_high", "links", "n < 10", "history");
    }
}

[DbContext(typeof(Relations)), Migration("20261220000009_RemoveRules")]
public sealed class RemoveRules : Migration
{
    public static bool Drift { get; set; }
    protected override void Up(MigrationBuilder migration)
    {
        migration.DropForeignKey("fk_new", "links", "history");
        migration.DropCheckConstraint(Drift ? "changed" : "ck_high", "links", "history");
    }
}

sealed class Store(DbContextOptions<Store> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        var product = model.Entity<Product>();
        product.ToTable("products", "demo");
        product.Property(p => p.Id).ValueGeneratedNever();
        product.Property(p => p.Price).HasPrecision(18, 2);
        product.Property(p => p.Note).IsConcurrencyToken();
    }
}

sealed class Product
{
    public long Id { get; set; }
    public required string Label { get; set; }
    public decimal Price { get; set; }
    public string? Note { get; set; }
}

using System.Diagnostics;
using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;
using PulseDB.EntityFrameworkCore;
using System.Security.Cryptography;
using System.Text.Json;
using PulseDB.Client;

if (args.Length != 1) throw new ArgumentException("Pass the release pulsedb executable");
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
        await Run(pool, port, secret, cert);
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
finally { temp.Delete(true); }

static void Check(bool ok, string detail)
{
    if (!ok) throw new Exception(detail);
}

static async Task Run(PulsePool pool, int port, string secret, byte[] cert)
{
    var relations = new DbContextOptionsBuilder<Relations>().UsePulseDB(pool).Options;
    await using (var graph = new Relations(relations))
    {
        Check(await graph.Database.EnsureCreatedAsync() && !graph.Database.EnsureCreated(), "idempotent schema");
        Check(graph.Database.GenerateCreateScript().Contains("FOREIGN KEY"), "relationship DDL");
        Check((await graph.Database.GetPendingMigrationsAsync()).Count() == 2, "pending migrations");
        await graph.Database.MigrateAsync("Initial");
        Check(graph.Database.GetAppliedMigrations().Count() == 1, "migration target");
        graph.Database.Migrate();
        await graph.Database.MigrateAsync();
        Check(!(await graph.Database.GetPendingMigrationsAsync()).Any(), "migration replay");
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
        await seed.ExecuteAsync("insert into history.events(id,note) values(1,'migrated')");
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
    try { await products.ExecuteDeleteAsync(); throw new Exception("set delete"); }
    catch (NotSupportedException) { }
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
    var joined = await (from c in db.Set<Child>() join p in db.Set<Parent>() on c.ParentId equals p.Id
                        orderby c.Id select new { c.Id, p.Title }).Take(2).ToListAsync();
    Check(joined.Count == 2 && joined[1].Title == "one", "join");
    var first = await db.Set<Child>().Include(c => c.Parent).SingleAsync(c => c.Id == 5);
    Check(first.Parent.Title == "one", "reference include");
    db.ChangeTracker.Clear();
    var roots = await db.Set<Parent>().Include(p => p.Children).OrderBy(p => p.Id).Take(2).ToListAsync();
    Check(roots.Count == 2 && roots[0].Children.Count == 2 && roots[1].Children.Count == 0, "collection include");
    var parents = db.Set<Parent>().AsNoTracking().Include(p => p.Children).OrderBy(p => p.Id);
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

sealed class Relations(DbContextOptions<Relations> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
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

sealed class Store(DbContextOptions<Store> options) : DbContext(options)
{
    protected override void OnModelCreating(ModelBuilder model)
    {
        var product = model.Entity<Product>();
        product.ToTable("products", "demo");
        product.Property(p => p.Id).ValueGeneratedNever();
        product.Property(p => p.Price).HasPrecision(18, 2);
    }
}

sealed class Product
{
    public long Id { get; set; }
    public required string Label { get; set; }
    public decimal Price { get; set; }
    public string? Note { get; set; }
}

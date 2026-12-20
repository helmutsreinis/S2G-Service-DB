using System.Diagnostics;
using Microsoft.EntityFrameworkCore;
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
    try { await products.ToListAsync(); throw new Exception("unbounded query"); }
    catch (NotSupportedException) { }
    async Task<List<Product>> Page(int n) => await products.OrderBy(p => p.Id).Take(n).ToListAsync();
    Check((await Page(10)).Count == 1, "bounded read");
    try { await Page(10001); throw new Exception("silent truncation"); }
    catch (NotSupportedException) { }
    try { await products.OrderBy(p => p.Id).Skip(1).Take(1).ToListAsync(); throw new Exception("offset ignored"); }
    catch (NotSupportedException) { }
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

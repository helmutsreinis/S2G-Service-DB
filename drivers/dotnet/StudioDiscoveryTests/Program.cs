using System.Diagnostics;
using System.Reflection;
using System.Text.Json;
using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;
using PulseDB.Client;
using PulseDB.EntityFrameworkCore;

var package = Path.GetFullPath(args.Single());
var ext = OperatingSystem.IsWindows() ? ".exe" : "";
var server = Path.Combine(package, "pulsedb" + ext);
var manager = Path.Combine(package, "studio-migrations" + ext);
var root = Directory.CreateTempSubdirectory("studio-discovery-");
var folder = Path.Combine(root.FullName, "store");
var password = Guid.NewGuid().ToString("N");
static void Check(bool success, string message)
{
    if (!success) throw new Exception(message);
}
Process Start(string exe, params string[] arguments)
{
    var info = new ProcessStartInfo(exe) {
        UseShellExecute = false, CreateNoWindow = true,
        RedirectStandardInput = true, RedirectStandardOutput = true
    };
    foreach (var a in arguments) info.ArgumentList.Add(a);
    foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PULSE_") || k == "DATABASE_URL").ToArray())
        info.Environment.Remove(key);
    if (exe == server && arguments[0] == "init") info.Environment["PULSE_PASSWORD"] = password;
    if (exe == server && arguments[0] == "serve") info.Environment["PULSE_SHUTDOWN_STDIN"] = "parent";
    return Process.Start(info)!;
}
async Task<JsonElement> Run(string exe, object? input, params string[] arguments)
{
    using var p = Start(exe, arguments);
    if (input != null) await p.StandardInput.WriteAsync(JsonSerializer.Serialize(input));
    p.StandardInput.Close();
    var output = await p.StandardOutput.ReadToEndAsync();
    await p.WaitForExitAsync();
    Check(p.ExitCode == 0, output);
    return JsonSerializer.Deserialize<JsonElement>(output);
}
try
{
    var discovered = await Run("dotnet", null, Path.Combine(package, "EF", "PulseDB.Studio.Discovery.dll"),
        Assembly.GetExecutingAssembly().Location);
    var contexts = discovered.GetProperty("contexts").EnumerateArray().ToArray();
    Check(contexts.Length == 2, "Context count");
    var blocked = contexts.Single(c => c.GetProperty("context").GetString() == nameof(Unsupported)).GetProperty("migrations");
    Check(blocked[0].GetProperty("error").GetString()!.Contains("SqlOperation") &&
        blocked[1].GetProperty("error").GetString() == blocked[0].GetProperty("error").GetString(), "Unsupported prefix");
    var steps = contexts.Single(c => c.GetProperty("context").GetString() == nameof(Orders)).GetProperty("migrations")
        .EnumerateArray().Select(m => new { version = m.GetProperty("version"), name = m.GetProperty("name"),
            statements = m.GetProperty("statements") }).ToArray();
    Check(steps.Length == 2, "Order migrations");
    using (var init = Start(server, "init", folder))
    {
        await init.WaitForExitAsync();
        Check(init.ExitCode == 0, "Initialization");
    }
    Task<JsonElement> Manager(string action, int count, string approval = "") => Run(manager, new {
        folder, password, action, plan = JsonSerializer.Serialize(steps.Take(count)), approval,
        backup = Path.Combine(root.FullName, "baseline")
    });
    var preview = await Manager("simulate", 1);
    await Manager("apply", 1, preview.GetProperty("approval").GetString()!);
    using var process = Start(server, "serve", folder);
    try
    {
        var line = await process.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(30));
        int port = int.Parse(JsonSerializer.Deserialize<JsonElement>(line!).GetProperty("native").GetString()!.Split(':')[1]);
        using var pool = new PulsePool(new PulseOptions(port,"admin",password,File.ReadAllBytes(Path.Combine(folder,"server.der"))), 1);
        await using var db = new Orders(new DbContextOptionsBuilder<Orders>().UsePulseDB(pool).Options);
        Check((await db.Database.GetPendingMigrationsAsync()).Single() == "20260102000000_Note", "EF pending after Studio");
        await db.Database.MigrateAsync();
        Check((await db.Database.GetAppliedMigrationsAsync()).Count() == 2, "EF upgrade");
    }
    finally
    {
        process.StandardInput.Close();
        await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(30));
    }
    var finished = await Manager("preview", 2);
    Check(finished.GetProperty("pending").GetArrayLength() == 0, "Studio pending after EF");
    Console.WriteLine("EF and Studio ledger interoperability, multiple contexts and unsupported operations passed.");
}
finally { root.Delete(true); }

sealed class Orders(DbContextOptions<Orders> options) : DbContext(options);
sealed class Unsupported : DbContext;
// A migrations assembly can also contain application types from the ASP.NET shared framework.
sealed class OrdersController : Microsoft.AspNetCore.Mvc.ControllerBase;

[DbContext(typeof(Orders)), Migration("20260102000000_Note")]
public sealed class Note : Migration
{
    protected override void Up(MigrationBuilder m) => m.AddColumn<string>("note", "orders", schema:"shop", nullable:true);
}

[DbContext(typeof(Orders)), Migration("20260101000000_Create")]
public sealed class Create : Migration
{
    protected override void Up(MigrationBuilder m)
    {
        if (ActiveProvider != "PulseDB.EntityFrameworkCore") throw new Exception("Wrong active provider");
        m.EnsureSchema("shop");
        m.CreateTable("orders", c => new { id = c.Column<int>() }, schema:"shop",
            constraints: t => t.PrimaryKey("pk_orders", x => x.id));
    }
}

[DbContext(typeof(Unsupported)), Migration("20260101000000_Custom")]
public sealed class Custom : Migration
{
    protected override void Up(MigrationBuilder m) => m.Sql("SELECT 1");
}

[DbContext(typeof(Unsupported)), Migration("20260102000000_Later")]
public sealed class Later : Migration
{
    protected override void Up(MigrationBuilder m) => throw new Exception("Blocked migration ran");
}

using System.Diagnostics;
using System.Security.Cryptography;
using System.Text.Json;
using Microsoft.EntityFrameworkCore;
using PulseDB.Client;
using PulseDB.EntityFrameworkCore;
using S2GPulseWeb.Web.Data;
using S2GPulseWeb.Web.Logic;

if (args.Length != 2) throw new ArgumentException("Supply the local release pulsedb executable and PostgreSQL bin directory");
var exe = Path.GetFullPath(args[0]);
var secret = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
var temp = Directory.CreateTempSubdirectory("pulse-automation-");
var path = Path.Combine(temp.FullName, "db");
Process Start(string verb)
{
    var info = new ProcessStartInfo(exe) {
        UseShellExecute = false, CreateNoWindow = true,
        RedirectStandardInput = true, RedirectStandardOutput = true
    };
    info.ArgumentList.Add(verb);
    info.ArgumentList.Add(path);
    foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PULSE_") || k == "DATABASE_URL").ToArray())
        info.Environment.Remove(key);
    if (verb == "init") info.Environment["PULSE_PASSWORD"] = secret;
    else
    {
        info.Environment["PULSE_SHUTDOWN_STDIN"] = "1";
        info.Environment["PULSE_GROUP_ADAPTIVE"] = Environment.GetEnvironmentVariable("BENCH_ADAPTIVE") ?? "1";
    }
    return Process.Start(info)!;
}

try
{
    await using var pg = new PgFixture(Path.GetFullPath(args[1]), temp.FullName);
    var postgres = await pg.Start();
    using (var init = Start("init"))
    {
        await init.WaitForExitAsync();
        if (init.ExitCode != 0) throw new InvalidOperationException("init failed");
    }
    using var server = Start("serve");
    try
    {
        var line = await server.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(30));
        var port = int.Parse(JsonSerializer.Deserialize<JsonElement>(line!).GetProperty("native").GetString()!.Split(':')[1]);
        var cert = await File.ReadAllBytesAsync(Path.Combine(path, "server.der"));
        using var pool = new PulsePool(new PulseOptions(port, "admin", secret, cert), 4);
        var pulse = new ContextFactory(new DbContextOptionsBuilder<ApplicationDbContext>().UsePulseDB(pool).Options);
        var local = new ContextFactory(new DbContextOptionsBuilder<ApplicationDbContext>().UseNpgsql(postgres).Options);
        bool cold = Environment.GetEnvironmentVariable("BENCH_COLD_PERSONAL") == "1";
        bool writesOnly = Environment.GetEnvironmentVariable("BENCH_WRITES_ONLY") == "1";
        var host = OperatingSystem.IsWindows() ? "Windows" : OperatingSystem.IsLinux() ? "Linux" : "other";
        var volume = DriveInfo.GetDrives()
            .Where(d => temp.FullName.StartsWith(d.RootDirectory.FullName, StringComparison.Ordinal))
            .MaxBy(d => d.Name.Length);
        Console.WriteLine($"HOST {host} runtime={Environment.Version} filesystem={volume?.DriveFormat} writes_only={writesOnly} server_gc={System.Runtime.GCSettings.IsServerGC} tiered={AppContext.GetData("System.Runtime.TieredCompilation") ?? "default"}");
        var order = Environment.GetEnvironmentVariable("PULSE_BENCH_FIRST") == "pulse" ? new[] { pulse, local } : new[] { local, pulse };
        foreach (var factory in order)
        {
            var suite = new Workload(factory == local ? "pg" : "pulse", factory, factory == local ? null : pool);
            var initialization = Stopwatch.StartNew();
            await suite.Seed();
            initialization.Stop();
            Console.WriteLine($"INIT {(factory == local ? "pg" : "pulse")} {initialization.Elapsed.TotalMilliseconds:F3} ms");
            if (cold || !writesOnly) suite.InitializePersonal(Environment.GetEnvironmentVariable("BENCH_QUERY_MODE") ?? "linq");
            if (cold)
            {
                await suite.ColdPersonal();
                if (factory == local) await pg.Verify(postgres, "after");
                continue;
            }
            if (!writesOnly)
            {
                await using (var db = factory.CreateDbContext())
                    await db.Database.ExecuteSqlRawAsync("create table flow.items(id text primary key,label text,qty int)");
                await new NodePath(pool, factory == local ? postgres : null).Run(suite);
            }
            await suite.Checks();
            if (writesOnly) await suite.Writes();
            else await suite.Runs();
            if (factory == local) await pg.Verify(postgres, "after");
            if (suite.Failures > 0) Environment.ExitCode = 1;
        }
        // Keep optional experiments after both standard workloads.
        if (!cold && (writesOnly || Environment.GetEnvironmentVariable("BENCH_PROFILE") == "1"))
        {
            foreach (var factory in order)
            {
                var suite = new Workload(factory == local ? "pg" : "pulse", factory, factory == local ? null : pool);
                await suite.ProfileRenewals();
                if (factory == pulse && !writesOnly) await suite.ProfileReads();
                if (suite.Failures > 0) Environment.ExitCode = 1;
            }
        }
    }
    finally
    {
        if (!server.HasExited)
        {
            await server.StandardInput.WriteAsync("shutdown\n");
            await server.StandardInput.FlushAsync();
            if (!server.WaitForExit(10000)) { server.Kill(); server.WaitForExit(); }
        }
        if (server.ExitCode != 0) throw new InvalidOperationException("server failed");
    }
}
finally
{
    if (!File.Exists(Path.Combine(temp.FullName, "pg", "postmaster.pid"))) temp.Delete(true);
}

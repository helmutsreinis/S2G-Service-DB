using System.Data.Common;
using System.Globalization;
using System.Text;
using Npgsql;
using PulseDB.Data;
using System.Diagnostics;
using System.Security.Cryptography;
using System.Text.Json;
using PulseDB.Client;

CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
if (args.Length is < 3 or > 5 || args[2] is not ("pg" or "pulse") || Environment.GetEnvironmentVariable("DATABASE_URL") != null)
    throw new ArgumentException("Supply server executable, PostgreSQL bin directory and first provider (pg or pulse) in an isolated shell.");
bool store = args.Length == 5 && args[4] is "store" or "node-store" or "store-batch" or "node-store-batch";
bool orders = store || args.Length == 5 && args[4] is "orders" or "node-orders";
bool scale = args.Length >= 4 && !orders;
int size = scale ? int.Parse(args[3]) : 32768;
bool node = args.Length == 5 && args[4] is "node" or "node-saturate" or "node-orders" or "node-store" or "node-store-batch";
bool saturation = args.Length == 5 && args[4] is "saturate" or "node-saturate";
bool shared = Environment.GetEnvironmentVariable("BENCH_SHARED_ROW") == "1";
if (shared && !saturation) throw new ArgumentException("Shared row requires saturation");
if (saturation) Console.WriteLine($"keys {(shared ? "shared" : "distinct")}");
bool probe = args.Length == 5 && !saturation && !node && !orders;
if (size is not (32768 or 262144 or 1000000) || (probe && args[4] != "probe"))
    throw new ArgumentException("Expected 32768, 262144 or 1000000 and optional probe, saturate, node or node-saturate");
int calls = size == 1000000 ? 6 : size == 262144 ? 18 : 150;
if (scale) Console.WriteLine($"scale {size} {calls} probe={probe}");
var exe = Path.GetFullPath(args[0]);
var secret = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
var temp = Directory.CreateTempSubdirectory("pulse-analytics-");
var path = Path.Combine(temp.FullName, "db");
var sql = File.ReadAllLines(Path.Combine(AppContext.BaseDirectory, "analytics.sql"))
    .Concat(File.ReadAllLines(Path.Combine(AppContext.BaseDirectory, "analytics-groups.sql"))).ToArray();
var expected = new string?[sql.Length];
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
    foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PULSE_") || k == "DATABASE_URL").ToArray())
        info.Environment.Remove(key);
    if (verb == "init") info.Environment["PULSE_PASSWORD"] = secret;
    else
    {
        info.Environment["PULSE_SHUTDOWN_STDIN"] = "1";
        if ((scale || orders) && !probe) info.Environment["PULSE_SCAN_CACHE_BYTES"] = (256 << 20).ToString();
        info.Environment["PULSE_GROUP_ADAPTIVE"] = Environment.GetEnvironmentVariable("BENCH_ADAPTIVE") ?? "1";
        if (Environment.GetEnvironmentVariable("BENCH_GROUP_MAX") is string group)
            info.Environment["PULSE_GROUP_MAX"] = group;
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
        using var pool = new PulsePool(new PulseOptions(port, "admin", secret, cert, scale ? TimeSpan.FromMinutes(3) : null), saturation || orders ? 65 : 16);
        var cs = new NpgsqlConnectionStringBuilder(postgres) { MaxPoolSize = orders ? 65 : saturation ? 64 : 16 }.ToString();
        Console.WriteLine($"Runtime {Environment.Version} Npgsql {typeof(NpgsqlConnection).Assembly.GetName().Version} PulseDB.Data {typeof(PulseConnection).Assembly.GetName().Version} pinned TLS");
        if (store)
        {
            await StoreBench.Run(pool, cs, pg, node, args[2], int.Parse(args[3]), port, secret, cert, args[4].EndsWith("-batch", StringComparison.Ordinal));
            return;
        }
        if (orders)
        {
            await OrderBench.Run(pool, cs, pg, node, args[2], int.Parse(args[3]), port, secret, cert);
            return;
        }
        using (var seed = await pool.RentAsync())
        {
            await seed.ExecuteAsync("create database bench");
            await seed.ExecuteAsync("create table bench.warmup(id int primary key)");
            await seed.ExecuteAsync("insert into bench.warmup(id) values(1)");
            await seed.ExecuteAsync("create table bench.items(id int primary key, category int, qty int, price int, active boolean)");
            await seed.ExecuteAsync("create table bench.regions(id int primary key, region text, bucket uuid, qty int)");
            for (int i = 0; i < size; i += 512)
            {
                var rows = Enumerable.Range(i, Math.Min(size-i, 512)).Select(x => new object[] { x, x % 16, x / 16 % 32, 100 + x % 256, x % 4 != 0 }).ToArray();
                await seed.ExecuteAsync("bulk insert into bench.items(id,category,qty,price,active) values @rows", new { rows });
                if (i < 8192)
                {
                    var extra = Enumerable.Range(i, 512).Select(x => new object[] { x, $"r{x % 128:D3}", $"00000000-0000-0000-0000-{x / 128 % 16:D12}", x % 31 }).ToArray();
                    await seed.ExecuteAsync("bulk insert into bench.regions(id,region,bucket,qty) values @rows", new { rows = extra });
                }
            }
            if (scale) Console.WriteLine("seeded pulse");
            await seed.CommandAsync(new { op = "checkpoint" });
            if (scale) Console.WriteLine("checkpoint ready");
        }
        await using (var db = new NpgsqlConnection(cs))
        {
            await db.OpenAsync();
            foreach (var text in new[]{
                "create schema bench",
                "create table bench.warmup(id int primary key)",
                "insert into bench.warmup(id) values(1)",
                "create table bench.items(id int primary key, category int, qty int, price int, active boolean)",
                "create table bench.regions(id int primary key, region text, bucket uuid, qty int)",
                $"insert into bench.items select id,id%16,(id/16)%32,100+id%256,id%4<>0 from generate_series(0,{size-1}) id",
                "insert into bench.regions select id,'r'||lpad((id%128)::text,3,'0'),('00000000-0000-0000-0000-'||lpad(((id/128)%16)::text,12,'0'))::uuid,id%31 from generate_series(0,8191) id",
                "vacuum analyze bench.items","vacuum analyze bench.regions"})
            {
                await using var cmd = new NpgsqlCommand(text, db);
                await cmd.ExecuteNonQueryAsync();
            }
        }
        foreach (var provider in args[2] == "pg" ? new[] { "pg", "pulse" } : new[] { "pulse", "pg" })
        {
            DbConnection Connect() => provider == "pg" ? new NpgsqlConnection(cs) : new PulseConnection(pool);
            await using (var first = Connect())
            {
                await first.OpenAsync();
                // Initialize ADO.NET metadata and JIT paths on an unrelated tiny table.
                for (int j = 0; j < 3; j++)
                    await Read(first, "select sum(id) as units,avg(id) as mean,min(id) as low,max(id) as high from bench.warmup");
                for (int k = 0; k < sql.Length; k++)
                {
                    var now = Stopwatch.GetTimestamp();
                    var result = await Read(first, sql[k]);
                    var us = Stopwatch.GetElapsedTime(now).TotalMicroseconds;
                    expected[k] ??= result;
                    if (result != expected[k]) throw new InvalidOperationException($"Mismatch on query {k}");
                    Console.WriteLine($"first {provider} {k} {us:F1} rows={result.Count(c => c == '\n')}");
                }
            }
            if (provider == "pulse")
            {
                using var inspect = await pool.RentAsync();
                foreach (var q in sql)
                {
                    var plan = await inspect.ExecuteAsync("explain analyze " + q);
                    bool cached = plan.TryGetProperty("column_scan", out var flag) && flag.GetBoolean();
                    if (scale) Console.WriteLine($"plan {cached}");
                    if (!cached && !probe) throw new InvalidOperationException("Expected column scan");
                }
                if (scale) await CacheStats(inspect);
            }
            if (probe) continue;
            if (node)
            {
                var pgConfig = new NpgsqlConnectionStringBuilder(postgres);
                var info = new ProcessStartInfo("node")
                {
                    UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true
                };
                info.ArgumentList.Add(Path.GetFullPath("tools/postgresql/node-analytics.mjs"));
                foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PG") || k.StartsWith("PULSE_")).ToArray())
                    info.Environment.Remove(key);
                using var process = Process.Start(info)!;
                await process.StandardInput.WriteAsync(JsonSerializer.Serialize(new {
                    provider, sql, expected, calls, size, saturation, shared,
                    port = provider == "pulse" ? port : pgConfig.Port,
                    password = provider == "pulse" ? secret : pgConfig.Password,
                    certificate = provider == "pulse" ? Convert.ToBase64String(cert) :
                        Convert.ToBase64String(await File.ReadAllBytesAsync(pgConfig.RootCertificate!))
                }));
                process.StandardInput.Close();
                await process.WaitForExitAsync();
                if (process.ExitCode != 0) throw new InvalidOperationException("Node benchmark failed");
                continue;
            }
            if (saturation)
            {
                await Saturate(provider, Connect, pg, postgres, pool, shared);
                continue;
            }
            foreach (int n in new[] { 1, 4, 8, 16 })
            {
                var sessions = Enumerable.Range(0, n).Select(_ => Connect()).ToArray();
                try
                {
                    foreach (var session in sessions)
                    {
                        await session.OpenAsync();
                        if (size == 32768) { foreach (var q in sql) await Read(session, q); }
                        else await Read(session, "select id from bench.warmup");
                    }
                    if (provider == "pg" && n == 16) await pg.Verify(postgres, "loaded");
                    foreach (int part in new[] { 0, 1 })
                    {
                        var start = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                        var tasks = sessions.Select(async (session, lane) =>
                        {
                            var samples = new List<double[]>();
                            await start.Task;
                            for (int i = 0; i < (part == 0 ? calls : 30); i++)
                            {
                                int k = 3 * part + (i + lane) % 3;
                                var t = Stopwatch.GetTimestamp();
                                var result = await Read(session, sql[k]);
                                samples.Add([k, Stopwatch.GetElapsedTime(t).TotalMicroseconds]);
                                if (result != expected[k]) throw new InvalidOperationException($"Result changed on query {k}");
                            }
                            return samples;
                        }).ToArray();
                        var t = Stopwatch.GetTimestamp();
                        start.SetResult();
                        var samples = await Task.WhenAll(tasks);
                        var elapsed = Stopwatch.GetElapsedTime(t).TotalMicroseconds;
                        Console.WriteLine($"run {provider} {part} {n} {elapsed:F1} {JsonSerializer.Serialize(samples.SelectMany(a => a))}");
                    }
                    if (scale && n == 16)
                        await Mixed(provider, sessions, sql, expected);
                }
                finally { foreach (var session in sessions) await session.DisposeAsync(); }
            }
        }
        // Check fixtures after timing. Larger inventories use weighted totals
        // to avoid a quadratic walk through increasing OFFSETs.
        await using (var left = new PulseConnection(pool))
        await using (var right = new NpgsqlConnection(cs))
        {
            await left.OpenAsync();
            await right.OpenAsync();
            foreach (var (table, count) in new[] { ("items", size), ("regions", 8192) })
            {
                if (count > 32768)
                {
                    foreach (var q in sql.Take(3).Append("select category,count(*) as n,sum(id) as ids,sum(price*id) as weighted,sum(qty*id) as stock from bench.items group by category order by category"))
                        if (await Read(left, q) != await Read(right, q)) throw new InvalidOperationException("Post-run totals differ");
                    Console.WriteLine($"verified aggregates {count}");
                    continue;
                }
                for (int offset = 0; offset < count; offset += 512)
                {
                    var q = $"select * from bench.{table} order by id limit 512 offset {offset}";
                    var a = await Read(left, q);
                    if (a.Count(c => c == '\n') != 512 || a != await Read(right, q))
                        throw new InvalidOperationException($"Fixture mismatch {table} {offset}");
                }
                Console.WriteLine($"verified {table} {count}");
            }
        }
        if (scale) { using var inspect = await pool.RentAsync(); await CacheStats(inspect); }
        await pg.Verify(postgres, "after");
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


static async Task<string> Read(DbConnection connection, string query)
{
    await using var cmd = connection.CreateCommand();
    cmd.CommandText = query;
    await using var reader = await cmd.ExecuteReaderAsync();
    var order = Enumerable.Range(0, reader.FieldCount).OrderBy(reader.GetName, StringComparer.Ordinal).ToArray();
    var rows = new StringBuilder();
    while (await reader.ReadAsync())
    {
        foreach (var col in order)
        {
            var v = reader.GetValue(col);
            rows.Append(v switch
            {
                decimal d => d.ToString("G29", CultureInfo.InvariantCulture),
                DBNull => "<null>",
                _ => v.ToString()
            }).Append('|');
        }
        rows.Append('\n');
    }
    return rows.ToString();
}

static async Task CacheStats(PulseClient client)
{
    var pages = (await client.CommandAsync(new { op = "write_stats" })).GetProperty("pages");
    Console.WriteLine($"cache {pages.GetProperty("scan_columns").GetRawText()}");
}

static async Task Mixed(string provider, DbConnection[] sessions, string[] sql, string?[] baseline)
{
    // Four disjoint inactive rows. Each starts at qty=0, price=100, category=0.
    // The filtered query must stay unchanged. Other totals can advance monotonically.
    const int writes = 200, periodMs = 40;
    var start = new TaskCompletionSource<long>(TaskCreationOptions.RunContinuationsAsynchronously);
    int remaining = 4;
    long completed = 0;
    var tasks = sessions.Select(async (session, lane) =>
    {
        var samples = new List<double[]>();
        var epoch = await start.Task;
        if (lane < 4)
        {
            try
            {
                for (int i = 0; i < writes; i++)
                {
                    double delay = i * periodMs - Stopwatch.GetElapsedTime(epoch).TotalMilliseconds;
                    if (delay > 0) await Task.Delay(TimeSpan.FromMilliseconds(delay));
                    await using var cmd = session.CreateCommand();
                    cmd.CommandText = $"update bench.items set qty=qty+1 where id={lane * 512}";
                    var t = Stopwatch.GetTimestamp();
                    int affected = await cmd.ExecuteNonQueryAsync();
                    var end = Stopwatch.GetTimestamp();
                    if (affected != 1) throw new InvalidOperationException($"Affected {affected}");
                    samples.Add([3, Stopwatch.GetElapsedTime(t,end).TotalMicroseconds, Stopwatch.GetElapsedTime(epoch,end).TotalMicroseconds]);
                }
            }
            finally
            {
                if (Interlocked.Decrement(ref remaining) == 0) Interlocked.Exchange(ref completed, Stopwatch.GetTimestamp());
            }
        }
        else
        {
            long last = 0;
            while (Volatile.Read(ref remaining) > 0)
            {
                int k = (samples.Count + lane) % 3;
                var t = Stopwatch.GetTimestamp();
                var result = await Read(session, sql[k]);
                var end = Stopwatch.GetTimestamp();
                samples.Add([k, Stopwatch.GetElapsedTime(t,end).TotalMicroseconds, Stopwatch.GetElapsedTime(epoch,end).TotalMicroseconds]);
                if (k == 1)
                {
                    if (result != baseline[k]) throw new InvalidOperationException("Filtered rows changed");
                    continue;
                }
                // Read() sorts columns by name. Only units, or the first group's high and total, vary.
                var values = result.Split('|');
                var original = baseline[k]!.Split('|');
                int col = k == 0 ? 3 : 5;
                long diff = long.Parse(values[col]) - long.Parse(original[col]);
                long delta = k == 0 ? diff : diff / 100;
                if (delta < last || delta > 4*writes || (k == 2 && diff%100 != 0))
                    throw new InvalidOperationException("Unexpected inventory total");
                last = delta;
                values[col] = original[col];
                if (k == 2)
                {
                    long high = long.Parse(values[1]);
                    if (high < Math.Max(31,(delta+3)/4) || high > Math.Max(31,Math.Min(writes,delta)))
                        throw new InvalidOperationException("Inconsistent category maximum");
                    values[1] = original[1];
                }
                if (!values.SequenceEqual(original)) throw new InvalidOperationException("Unexpected mixed result");
            }
        }
        return samples;
    }).ToArray();
    long epoch = Stopwatch.GetTimestamp();
    start.SetResult(epoch);
    var all = await Task.WhenAll(tasks);
    var us = Stopwatch.GetElapsedTime(epoch, completed).TotalMicroseconds;
    for (int lane = 0; lane < 4; lane++)
        if (await Read(sessions[lane], $"select qty from bench.items where id={lane * 512}") != $"{writes}|\n")
            throw new InvalidOperationException("Lost update");
    Console.WriteLine($"mixed {provider} {us:F1} {JsonSerializer.Serialize(all)}");
}

static async Task Saturate(string provider, Func<DbConnection> connect, PgFixture pg, string postgres, PulsePool pool, bool shared)
{
    foreach (int n in new[] {16,32,64})
    {
        var sessions = Enumerable.Range(0,n).Select(_ => connect()).ToArray();
        try
        {
            foreach (var db in sessions) await db.OpenAsync();
            if (provider == "pg") await pg.Verify(postgres, $"writers{n}");
            using var observer = provider == "pulse" ? await pool.RentAsync() : null;
            async Task Counters(string phase)
            {
                if (observer == null) return;
                var stats = await observer.CommandAsync(new { op = "write_stats" });
                Console.WriteLine($"counters {n} {phase} {stats.GetProperty("writes").GetRawText()}");
            }
            await Counters("before");
            var start = new TaskCompletionSource<long>(TaskCreationOptions.RunContinuationsAsynchronously);
            // Counters start at zero, shared or per connection. One
            // autocommit in flight per connection, no pacing or client retries.
            var tasks = sessions.Select(async (db,lane) =>
            {
                await using var cmd = db.CreateCommand();
                cmd.CommandText = $"update bench.items set qty=qty+1 where id={(shared ? 0 : lane * 512)}";
                var times = new List<double>();
                var epoch = await start.Task;
                while (Stopwatch.GetElapsedTime(epoch).TotalSeconds < 30)
                {
                    long t = Stopwatch.GetTimestamp();
                    int affected = await cmd.ExecuteNonQueryAsync();
                    times.Add(Stopwatch.GetElapsedTime(t).TotalMicroseconds);
                    if (affected != 1) throw new InvalidOperationException($"Affected {affected}");
                }
                return times;
            }).ToArray();
            long epoch = Stopwatch.GetTimestamp();
            start.SetResult(epoch);
            var results = await Task.WhenAll(tasks);
            double us = Stopwatch.GetElapsedTime(epoch).TotalMicroseconds;
            await Counters("after");
            if (results.Any(x => x.Count == 0)) throw new InvalidOperationException("Starved writer");
            for (int lane = 0; lane < (shared ? 1 : n); lane++)
            {
                int id = lane * 512;
                int acknowledged = shared ? results.Sum(x => x.Count) : results[lane].Count;
                if (await Read(sessions[lane], $"select qty from bench.items where id={id}") != $"{acknowledged}|\n")
                    throw new InvalidOperationException($"Counter mismatch in lane {lane}");
                await using var reset = sessions[lane].CreateCommand();
                reset.CommandText = $"update bench.items set qty=0 where id={id}";
                if (await reset.ExecuteNonQueryAsync() != 1) throw new InvalidOperationException("Reset failed");
            }
            Console.WriteLine($"saturation {provider} {n} {us:F1} {JsonSerializer.Serialize(results)}");
        }
        finally { foreach (var db in sessions) await db.DisposeAsync(); }
    }
}

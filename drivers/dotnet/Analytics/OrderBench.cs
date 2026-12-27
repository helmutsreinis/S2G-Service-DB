using Npgsql;
using PulseDB.Client;
using System.Diagnostics;
using System.Text.Json;

internal static class OrderBench
{
    const int Warm = 4;
    internal static async Task Run(PulsePool pool, string cs, PgFixture fixture, bool node,
        string first, int rounds, int port, string secret, byte[] cert)
    {
        if (rounds is < 1 or > 1024) throw new ArgumentOutOfRangeException(nameof(rounds));
        using var admin = await pool.RentAsync();
        await admin.ExecuteAsync("create database bench");
        // Use an independent observer pool so 64 PG writers can all connect.
        await using var control = new NpgsqlConnection(new NpgsqlConnectionStringBuilder(cs) { Pooling = false }.ToString());
        await control.OpenAsync();
        await new NpgsqlCommand("create schema bench", control).ExecuteNonQueryAsync();
        var config = new NpgsqlConnectionStringBuilder(cs);
        var pgCert = Convert.ToBase64String(await File.ReadAllBytesAsync(config.RootCertificate!));
        var modes = first == "pg" ? new[] { "pg", "pulse", "pipeline" } : new[] { "pipeline", "pulse", "pg" };
        foreach (var n in new[] { 16, 32, 64 })
        foreach (var mode in modes)
        {
            bool pg = mode == "pg";
            string prefix = $"bench.b{n}{mode}";
            int total = n * (rounds + Warm);
            async Task Exec(string sql)
            {
                if (pg) await new NpgsqlCommand(sql, control).ExecuteNonQueryAsync();
                else await admin.ExecuteAsync(sql);
            }
            await Exec($"create table {prefix}stock(id int primary key,qty int not null)");
            await Exec($"insert into {prefix}stock(id,qty) values(1,{total}),(2,{total})");
            foreach (var suffix in new[] { "sales", "events" })
                await Exec($"create table {prefix}{suffix}(id int primary key,sku int not null)");
            var reserve = $"update {prefix}stock set qty=qty-1 where id=1 and qty>=1";
            var insert = $"insert into {prefix}events(id,sku) values(@id,1)";
            var order = $"with held as (update {prefix}stock set qty=qty-1 where id=2 and qty>=1 returning id) " +
                        $"insert into {prefix}sales(id,sku) select @id,id from held";
            async Task<long> Scalar(string sql)
            {
                if (pg) return Convert.ToInt64(await new NpgsqlCommand(sql, control).ExecuteScalarAsync());
                var rows = await admin.ExecuteAsync(sql);
                return rows[0].GetProperty("v").GetInt64();
            }
            if (node)
            {
                var info = new ProcessStartInfo("node")
                {
                    UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true
                };
                info.ArgumentList.Add(Path.GetFullPath("tools/postgresql/node-orders.mjs"));
                foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("PG") || k.StartsWith("PULSE_")).ToArray())
                    info.Environment.Remove(key);
                using var process = Process.Start(info)!;
                await process.StandardInput.WriteAsync(JsonSerializer.Serialize(new {
                    n, mode, prefix, rounds, warm = Warm, reserve, insert, order,
                    port = pg ? config.Port : port, password = pg ? config.Password : secret,
                    certificate = pg ? pgCert : Convert.ToBase64String(cert)
                }));
                process.StandardInput.Close();
                await process.WaitForExitAsync();
                if (process.ExitCode != 0) throw new InvalidOperationException("Node order benchmark failed");
            }
            else
            {
                var clients = new List<PulseClient>();
                var connections = new List<NpgsqlConnection>();
                try
                {
                    for (int i = 0; i < n; i++)
                    {
                        if (pg)
                        {
                            var c = new NpgsqlConnection(cs);
                            connections.Add(c);
                            await c.OpenAsync();
                        }
                        else clients.Add(await pool.RentAsync());
                    }
                    if (pg) await fixture.Verify(cs, $"orders{n}");
                    foreach (var kind in new[] { "reserve", "insert", "order" })
                    {
                        int width = mode == "pipeline" ? 16 : 1;
                        var start = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                        async Task<double[]> Lane(int lane, int from, int count)
                        {
                            var times = new double[count];
                            if (from != 0) await start.Task;
                            for (int r = 0; r < count; r++)
                            {
                                int id = (from + r) * n + lane * width + 1;
                                long t = Stopwatch.GetTimestamp();
                                if (pg)
                                {
                                    var sql = kind == "reserve" ? reserve : kind == "order" ? order : insert;
                                    await using var cmd = new NpgsqlCommand(sql, connections[lane]);
                                    if (kind != "reserve") cmd.Parameters.AddWithValue("id", id);
                                    if (await cmd.ExecuteNonQueryAsync() != 1) throw new Exception("PG write mismatch");
                                }
                                else if (width == 1)
                                {
                                    var result = kind switch
                                    {
                                        "reserve" => await clients[lane].ExecuteAsync(reserve),
                                        "insert" => await clients[lane].ExecuteAsync(insert, new { id }),
                                        _ => await clients[lane].CommandAsync(new { op = "atomic", commands = Sale(prefix, id) })
                                    };
                                    Check(result, kind, id);
                                }
                                else
                                {
                                    var writes = new PulseWrite[width];
                                    for (int k = 0; k < width; k++)
                                        writes[k] = kind switch
                                        {
                                            "reserve" => PulseWrite.Sql(reserve),
                                            "insert" => PulseWrite.Sql(insert, new { id = id + k }),
                                            _ => PulseWrite.Atomic(Sale(prefix, id + k))
                                        };
                                    var results = await clients[lane].WritePipelineAsync(writes);
                                    for (int k = 0; k < width; k++)
                                        Check(results[k].Value ?? throw new Exception(results[k].Error), kind, id + k);
                                }
                                times[r] = Stopwatch.GetElapsedTime(t).TotalMilliseconds;
                            }
                            return times;
                        }
                        var lanes = Enumerable.Range(0,n / width);
                        await Task.WhenAll(lanes.Select(i => Lane(i,0,Warm)));
                        var tasks = lanes.Select(i => Lane(i,Warm,rounds)).ToArray();
                        long epoch = Stopwatch.GetTimestamp();
                        start.SetResult();
                        var samples = await Task.WhenAll(tasks);
                        double elapsed = Stopwatch.GetElapsedTime(epoch).TotalSeconds;
                        var sorted = samples.SelectMany(a => a).Order().ToArray();
                        double P(double p) => sorted[(int)Math.Ceiling(p * sorted.Length)-1];
                        Console.WriteLine($"orders net {mode} {kind} {n} {width} {n*rounds} {n*rounds/elapsed:F2} {P(.5):F3} {P(.95):F3} {P(.99):F3}");
                    }
                }
                finally
                {
                    foreach (var client in clients) client.Dispose();
                    foreach (var c in connections) await c.DisposeAsync();
                }
            }
            // Exhausted stock must reject both an extra reservation and order.
            if (pg)
            {
                if (await new NpgsqlCommand(reserve, control).ExecuteNonQueryAsync() != 0 ||
                    await new NpgsqlCommand(order.Replace("@id", "999999"), control).ExecuteNonQueryAsync() != 0)
                    throw new Exception("Oversold");
            }
            else
            {
                var probe = await admin.WritePipelineAsync([
                    PulseWrite.Sql(reserve), PulseWrite.Atomic(Sale(prefix,999999))]);
                if (probe[0].Value?.GetProperty("affected").GetInt32() != 0 || probe[1].Error != "GUARD_FAILED")
                    throw new Exception("Oversold");
            }
            if (await Scalar($"select count(*) as v from {prefix}stock where qty=0") != 2)
                throw new Exception("Stock mismatch");
            foreach (var (suffix,sku) in new[] { ("sales",2), ("events",1) })
            {
                var table = prefix + suffix;
                if (await Scalar($"select count(*) as v from {table}") != total ||
                    await Scalar($"select count(*) as v from {table} where id>=1 and id<={total} and sku={sku}") != total)
                    throw new Exception("Order mismatch");
            }
            Console.WriteLine($"verified {mode} {n} stock=0 orders={total} events={total} oversell=0");
        }
        await fixture.Verify(cs, "after");
    }

    static object[] Sale(string prefix, int id) => [
        new { op="decrement", table=prefix+"stock", id=2, column="qty", amount=1 },
        new { op="insert", table=prefix+"sales", row=new { id, sku=2 } }
    ];

    static void Check(JsonElement result, string kind, int id)
    {
        var key = kind == "reserve" ? "affected" : kind == "order" ? "applied" : "id";
        if (result.GetProperty(key).GetInt32() != (kind == "reserve" ? 1 : kind == "order" ? 2 : id))
            throw new Exception("Pulse write mismatch");
    }
}

using System.Diagnostics;
using System.Data;
using System.Data.Common;
using System.Text;
using PulseDB.Data;
using PulseDB.WebhookExample;
using System.Security.Cryptography;
using System.Text.Json;
using PulseDB.Client;

if (args.Length != 1) throw new ArgumentException("Pass the release pulsedb executable");
var exe = Path.GetFullPath(args[0]);
var secret = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
var temp = Directory.CreateTempSubdirectory("pulsedb-client-");
var path = Path.Combine(temp.FullName, "db");
var inbox = Path.Combine(temp.FullName, "inbox");
var hookKey = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
var receiver = new Receiver(inbox, hookKey);
await using var app = receiver.Build();
await app.StartAsync();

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
        info.Environment["PULSE_FIXTURE_ADDR"] = new Uri(app.Urls.Single()).Authority;
        info.Environment["PULSE_HOOK_KEY"] = hookKey;
    }
    return Process.Start(info)!;
}

try
{
    await Framing.Test();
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
        using var pool = new PulsePool(options, 1);
        using (var db = await pool.RentAsync())
        {
            await db.ExecuteAsync("create database demo");
            await db.ExecuteAsync("create table demo.products(id bigint primary key,label text,price decimal(18,2),note text)");
            await db.ExecuteAsync("insert into demo.products(id,label,price) values(@id,@label,@price)", new { id = 42, label = "O'Neil; --", price = 1.23m });
            await db.UpdateAsync("demo.products", 42, new { price = 19.99m });
            var preview = await db.PreviewDeleteAsync("demo.products", 42);
            Check(preview.Deleted == 1, "preview");
            var product = await db.GetAsync<Product>("demo.products", 42);
            Check(product == new Product(42, "O'Neil; --", 19.99m), "patch preserves other fields");
            Check(await db.GetAsync<Product>("demo.products", 99) == null, "missing");
            var data = await db.QueryAsync<Product>("select * from demo.products where label=@label", new { label = "O'Neil; --" });
            Check(data.Single() == product, "typed query");
            await db.BeginAsync();
            await db.UpdateAsync("demo.products", 42, new { price = 5m });
            await db.RollbackAsync();
            Check((await db.GetAsync<Product>("demo.products", 42))!.Price == 19.99m, "rollback");
            await db.BeginAsync();
            await db.UpdateAsync("demo.products", 42, new { price = 22.01m });
            await db.CommitAsync();
            Check((await db.GetAsync<Product>("demo.products", 42))!.Price == 22.01m, "commit");
            await Expect("SESSION_CONTROL", () => db.ExecuteAsync("  BEGIN;"));
            await Expect("FRAME_LIMIT", () => db.ExecuteAsync("select * from demo.products", new { big = new string('x', 4 << 20) }));
            await db.CommandAsync(new { op = "user", user = "reader", password = secret });
            await db.ExecuteAsync("grant r on demo.products to reader");
            using var timeout = new CancellationTokenSource(30);
            try { using var other = await pool.RentAsync(timeout.Token); throw new Exception("pool overflow"); }
            catch (OperationCanceledException) { }
            await db.BeginAsync();
            await db.UpdateAsync("demo.products", 42, new { price = 77m });
        }
        using (var reader = await PulseClient.ConnectAsync(new PulseOptions(port, "reader", secret, cert)))
        {
            Check((await reader.GetAsync<Product>("demo.products", 42))!.Price == 22.01m, "abandoned transaction");
            await Expect("DENIED", () => reader.UpdateAsync("demo.products", 42, new { price = 5m }));
            await Expect("DENIED", () => reader.PreviewDeleteAsync("demo.products", 42));
        }
        using (var aborted = await pool.RentAsync())
        {
            await aborted.BeginAsync();
            try { await aborted.ExecuteAsync("select invalid from demo.products"); throw new Exception("Expected invalid column"); }
            catch (PulseException) { Check(!aborted.IsOpen, "transaction error must invalidate session"); }
        }
        await Expect("CONNECT_FAILED", () => PulseClient.ConnectAsync(new PulseOptions(port, "admin", secret, [0])));
        using (var db = await pool.RentAsync())
        {
            const string sql = "select price from demo.products where id=@id";
            Check(db.SupportsPreparedSets, "set preparation negotiation");
            const string adjust = "update demo.products as p set price=@price where p.id=@id";
            await db.BeginAsync();
            foreach (var id in new[] { 42, 99, 42 })
            {
                var result = await db.ExecutePreparedAsync(adjust, new { id, price = 3.75m });
                Check(result.GetProperty("affected").GetInt32() == (id == 42 ? 1 : 0), "set rebind");
            }
            await db.RollbackAsync();
            for (int i = 0; i < 16; i++) await db.PrepareAsync($"select price from demo.products where id={i}");
            try { await db.PrepareAsync("select bad syntax"); throw new Exception("Expected prepare error"); }
            catch (PulseException) { }
            await db.PrepareAsync(sql);
            await Bench("typed get", async () => Check((await db.GetAsync<Product>("demo.products", 42))!.Price == 22.01m, "get"));
            await Bench("SQL", async () => Check((await db.ExecuteAsync(sql, new { id = 42 }))[0].GetProperty("price").GetDecimal() == 22.01m, "sql"));
            await Bench("prepared", async () => Check((await db.ExecutePreparedAsync(sql, new { id = 42 }))[0].GetProperty("price").GetDecimal() == 22.01m, "prepared"));
        }
        using (var db = await pool.RentAsync())
        {
            try { await db.TimedCommandAsync(new { op = "begin" }); throw new Exception("timed session control accepted"); }
            catch (PulseException e) when (e.Code == "SESSION_CONTROL") { }
            var (stats, timing) = await db.TimedCommandAsync(new { op = "write_stats" });
            Check(stats.GetProperty("writes").ValueKind == JsonValueKind.Object &&
                timing.HeaderWait > TimeSpan.Zero && timing.BodyRead >= TimeSpan.Zero, "timed exchange");
            var saved = stats.GetRawText();
            try { await db.ExecuteAsync("select * from demo.products", new { invalid = double.NaN }); throw new Exception("invalid number accepted"); }
            catch (ArgumentException) { }
            await Expect("FRAME_LIMIT", () => db.ExecuteAsync(sql: new string('x', 4 << 20)));
            await Expect("SESSION_CONTROL", () => db.CommandAsync(new { op = "sql", sql = " COMMIT" }));
            await db.ExecuteAsync("create table demo.ids(id bigint primary key,n int)");
            await db.ExecuteAsync("create table demo.wide(id int primary key, title text, tag text, n bigint)");
            await db.BulkInsertAsync("demo.wide", ["id","title","tag","n"],
                Enumerable.Range(0, 32).Select(i => new object?[] {
                    i, i / 8 % 2 == 0 ? "Rīga\n✓" : "Order", i % 4 < 2 ? null : "tag", 9007199254740993L + i / 4
                }).ToArray());
            var native = await db.ExecuteAsync("select id,title,tag,n from demo.wide order by id");
            Check(native[31].GetProperty("n").GetInt64() == 9007199254741000L, "native rows stay objects");
            await db.ExecuteAsync("create collection demo.nested");
            await db.CommandAsync(new { op = "insert", table = "demo.nested",
                row = new { id = 1, payload = new { body = new string('ā', 5000) } } });
            await db.ExecuteAsync("create collection demo.sparse");
            await db.CommandAsync(new { op = "insert", table = "demo.sparse", row = new { id = 1, a = 1, b = 2, c = 3 } });
            await db.CommandAsync(new { op = "insert", table = "demo.sparse", row = new { id = 2, a = 4, c = 5, d = 6 } });
            var rows = Enumerable.Range(0, 257).Select(i => new object?[] { 9007199254740993L + i, i }).ToArray();
            for (int i = 0; i < 2; i++)
                await db.BulkInsertAsync("demo.ids", ["id", "n"], rows, operationId: "repeat-load");
            var large = await db.ExecuteAsync("select * from demo.ids limit 257");
            await db.CommandAsync(new { op = "write_stats" });
            Check(large.GetArrayLength() == 257 && stats.GetRawText() == saved, "reply mutated by frame reuse");
        }
        using (var db = await pool.RentAsync())
            await db.ExecuteAsync("create table demo.countertest(id int primary key,n int)");
        var add = PulseWrite.Sql("insert into demo.countertest(id,n) values(1,@n)", new { n = 4 });
        var outcomes = await pool.WritePipelineAsync([
            add, add,
            PulseWrite.Sql("update demo.countertest set n=n*2 where id=1"),
            PulseWrite.Atomic([
                new { op="decrement", table="demo.countertest", id=1, column="n", amount=2 },
                new { op="insert", table="demo.countertest", row=new { id=1, n=0 } }
            ]),
            PulseWrite.Increment("demo.countertest", 1, "n", 1, "last"),
            PulseWrite.Increment("demo.countertest", 1, "n", 1, "last"),
        ]);
        Check(outcomes[0].Succeeded && outcomes[1].Error == "DUPLICATE_KEY" &&
              outcomes[2].Succeeded && outcomes[3].Error == "DUPLICATE_KEY" &&
              outcomes[4].Succeeded && outcomes[5].Succeeded, "pipeline mixed outcomes");
        using (var db = await pool.RentAsync())
            Check((await db.ExecuteAsync("select n from demo.countertest where id=1"))[0]
                .GetProperty("n").GetInt32() == 9, "pipeline rollback and replay");
        int count = 0;
        await foreach (var row in pool.StreamAsync<IdRow>("select id,n from demo.ids order by n", pageSize: 31))
        {
            Check(row.Id == 9007199254740993L + count && row.N == count, "stream order");
            count++;
        }
        Check(count == 257, "bulk retry");
        await foreach (var _ in pool.StreamAsync<IdRow>("select id,n from demo.ids", pageSize: 31)) break;
        Console.WriteLine("Client integration passed");
        await TestProvider(pool, file, secret);
        using (var db = await pool.RentAsync())
        {
            await db.CommandAsync(new { op = "hook", name = "dotnet", table = "demo.products", destination = "fixture" });
            await db.ExecuteAsync("insert into demo.products(id,label,price) values(43,'signed',1.25)");
            for (int i = 0; i < 200 && Directory.GetFiles(inbox, "*.json").Length == 0; i++) await Task.Delay(50);
            var delivery = JsonSerializer.Deserialize<JsonElement>(await File.ReadAllBytesAsync(Directory.GetFiles(inbox, "*.json").Single()));
            Check(delivery.GetProperty("current").GetProperty("id").GetInt32() == 43, "signed Rust delivery");
        }
        await TestWebhook(inbox, hookKey);
        Console.WriteLine("Signed Rust delivery and webhook verification passed");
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
finally { await app.StopAsync(); temp.Delete(true); }

static void Check(bool ok, string name) { if (!ok) throw new Exception(name); }
static async Task Expect(string code, Func<Task> run)
{
    try { await run(); }
    catch (PulseException e) when (e.Code == code) { return; }
    throw new Exception("Expected " + code);
}
static async Task Bench(string name, Func<Task> run)
{
    for (int i = 0; i < 30; i++) await run();
    double[] samples = new double[500];
    var allocated = GC.GetTotalAllocatedBytes(true);
    for (int i = 0; i < samples.Length; i++)
    {
        var start = Stopwatch.GetTimestamp();
        await run();
        samples[i] = Stopwatch.GetElapsedTime(start).TotalMicroseconds;
    }
    Array.Sort(samples);
    Console.WriteLine($"{name}: p50={samples[249]:F1} us p95={samples[474]:F1} us approx {(GC.GetTotalAllocatedBytes(true) - allocated) / samples.Length} B/op");
}
static async Task TestProvider(PulsePool pool, string file, string password)
{
    DbProviderFactories.RegisterFactory("PulseDB.Data", PulseFactory.Instance);
    var factory = DbProviderFactories.GetFactory("PulseDB.Data");
    var settings = new DbConnectionStringBuilder
    {
        ["Port"] = pool.Port,
        ["User"] = "admin",
        ["Password"] = password,
        ["Certificate"] = file
    };
    using (var sync = factory.CreateConnection()!)
    {
        sync.ConnectionString = settings.ConnectionString;
        sync.Open();
        Check(!sync.ConnectionString.Contains(password), "redacted connection");
        using var c = sync.CreateCommand();
        c.CommandText = "select id from demo.products where id=42";
        Check((long)c.ExecuteScalar()! == 42, "scalar");
    }
    await using DbConnection connection = new PulseConnection(pool);
    await connection.OpenAsync();
    using (var probe = connection.CreateCommand())
    {
        probe.CommandText = "select id,n,n as copy1,n as copy2 from demo.ids order by n";
        using (var result = await probe.ExecuteReaderAsync())
        {
            int seen = 0;
            while (await result.ReadAsync())
            {
                Check(result.GetInt32("copy2") == seen && result.GetInt64("id") == 9007199254740993L + seen &&
                    !result.IsDBNull(result.GetOrdinal("n")) && result.GetInt32("copy1") == seen, "wide reader");
                seen++;
            }
            Check(seen == 257, "wide reader count");
        }
        using (var single = await probe.ExecuteReaderAsync(CommandBehavior.SingleRow))
        {
            Check(single.HasRows && single.FieldCount == 4 && single.Read(), "single row");
            var value = single.GetInt64(0);
            Check(single.GetInt64(single.GetName(0)) == value && single.GetInt32(single.GetOrdinal("COPY1")) == 0 &&
                single.GetFieldType(single.GetOrdinal("id")) == typeof(long) && !single.Read(), "single row metadata");
        }
        // Columns 63 and 64 straddle the reuse mask. Mix repeated, changed
        // and null values, and exercise both initial prepare and cache hit.
        probe.CommandText = "select " + string.Join(",", Enumerable.Range(0,65)
            .Select(i => $"{new[] { "title", "tag", "n", "title" }[i % 4]} as p{i:D3}")) +
            ",id as p065 from demo.wide order by id";
        await probe.PrepareAsync();
        for (int pass = 0; pass < 2; pass++)
        {
            using var wide = await probe.ExecuteReaderAsync();
            Check(wide.FieldCount == 66 && wide.GetFieldType(63) == typeof(string) &&
                wide.GetFieldType(64) == typeof(string) && wide.GetFieldType(2) == typeof(long), "compact metadata");
            int i = 0;
            while (await wide.ReadAsync())
            {
                string title = i / 8 % 2 == 0 ? "Rīga\n✓" : "Order";
                Check(wide.GetString(0) == title && wide.GetString(63) == title && wide.GetString(64) == title &&
                    wide.GetInt64(2) == 9007199254740993L + i / 4 && wide.GetInt32(65) == i &&
                    (i % 4 < 2 ? wide.IsDBNull(1) : wide.GetString(1) == "tag"), "compact row reconstruction");
                i++;
            }
            Check(i == 32, "compact row count");
        }
        // Positional joins include projected and hidden sort keys, and
        // a null-extended child. Exercise unprepared and prepared reads.
        var join = "select a.id as p0,a.title as p1,a.id as p2,a.tag as p3,b.id as p4,b.n as p5,b.title as p6,b.tag as p7 " +
            "from demo.wide as a left join demo.wide as b on a.id=b.id and a.n<b.n ";
        probe.CommandText = join + "order by a.n desc,p0 desc";
        for (int pass = 0; pass < 2; pass++)
        {
            if (pass == 1) await probe.PrepareAsync();
            using var joined = await probe.ExecuteReaderAsync();
            int id = 31;
            while (joined.Read())
            {
                Check(joined.FieldCount == 8 && joined.GetName(6) == "p6" &&
                    joined.GetInt32(0) == id && joined.GetInt64(2) == id &&
                    joined.IsDBNull(4) && joined.IsDBNull(7), "ordered positional left join");
                id--;
            }
            Check(id == -1, "left join count");
        }
        probe.CommandText = join + "where a.id=100";
        using (var empty = await probe.ExecuteReaderAsync())
            Check(!empty.HasRows && !empty.Read(), "empty positional reply");

        JsonElement kept;
        probe.CommandText = "select * from demo.nested";
        using (var buffered = await probe.ExecuteReaderAsync())
        {
            Check(buffered.Read(), "nested data");
            kept = (JsonElement)buffered["payload"];
        }
        using (var again = await probe.ExecuteReaderAsync()) Check(again.Read(), "second pooled response");
        Check(kept.GetProperty("body").GetString() == new string('ā', 5000), "retained nested data");
        probe.CommandText = "select * from demo.sparse order by id";
        using var docs = await probe.ExecuteReaderAsync();
        Check(docs.FieldCount == 5 && docs.GetName(4) == "d", "sparse union");
        Check(docs.Read() && docs.IsDBNull(docs.GetOrdinal("d")) && docs.GetInt32("b") == 2, "first document");
        Check(docs.Read() && docs.IsDBNull(docs.GetOrdinal("b")) && docs.GetInt32("d") == 6, "second document");
    }
    using var command = connection.CreateCommand();
    command.CommandText = "select id,label,price,note from demo.products where id=@id";
    var parameter = command.CreateParameter();
    parameter.ParameterName = "@id";
    parameter.Value = 42L;
    command.Parameters.Add(parameter);
    await command.PrepareAsync();
    await using (var rows = await command.ExecuteReaderAsync())
    {
        Check(await rows.ReadAsync() && rows.GetInt64("id") == 42L && rows.GetDecimal("price") == 22.01m &&
            rows.IsDBNull(rows.GetOrdinal("note")) && (string)rows["label"] == "O'Neil; --", "reader");
        Check(!rows.Read() && !rows.NextResult(), "end");
    }
    using (var rows = command.ExecuteReader())
    {
        var table = new DataTable();
        table.Load(rows);
        Check(table.Rows.Count == 1 && (string)table.Rows[0]["label"] == "O'Neil; --", "DataTable load");
    }
    parameter.Value = 99;
    Check(await command.ExecuteScalarAsync() == null, "empty scalar");
    parameter.Value = 42;
    await Bench("ADO.NET reader", async () =>
    {
        using var rows = await command.ExecuteReaderAsync();
        Check(await rows.ReadAsync() && rows.GetDecimal("price") == 22.01m, "provider price");
    });
    foreach (var commit in new[] { false, true })
    {
        await using var tx = await connection.BeginTransactionAsync(IsolationLevel.Snapshot);
        command.Transaction = tx;
        command.CommandText = "update demo.products set price=@amount where id=@id";
        command.Parameters.Add(new PulseParameter("amount", 24.50m));
        Check(await command.ExecuteNonQueryAsync() == 1, "affected");
        if (commit) await tx.CommitAsync(); else await tx.RollbackAsync();
        command.Transaction = null;
        command.Parameters.RemoveAt("amount");
        command.CommandText = "select price from demo.products where id=@id";
        Check(Convert.ToDecimal(await command.ExecuteScalarAsync()) == (commit ? 24.50m : 22.01m), "transaction");
    }
    using (var rows = command.ExecuteReader(CommandBehavior.CloseConnection)) Check(rows.Read(), "sync reader");
    Check(connection.State == ConnectionState.Closed, "close connection");
    Console.WriteLine("ADO.NET integration passed");
}

static async Task TestWebhook(string inbox, string key)
{
    var receiver = new Receiver(inbox, new string('X', 32), key);
    byte[] body = Encoding.UTF8.GetBytes("{\"amount\":19.99}");
    string Sign(string stamp, string id, byte[] content) => Convert.ToHexString(HMACSHA256.HashData(
        Encoding.UTF8.GetBytes(key), Encoding.UTF8.GetBytes($"v1.{stamp}.{id}.").Concat(content).ToArray()));
    var now = DateTimeOffset.UtcNow;
    string time = now.ToUnixTimeSeconds().ToString();
    var sig = Sign(time, "retry", body);
    Check(!receiver.Verify(time, "retry", "xyz", body, now), "malformed signature");
    Check(!new Receiver(inbox, new string('X', 32)).Verify(time, "retry", sig, body, now), "retired key");
    Check(!receiver.Verify(time, "retry", sig, [1], now), "altered");
    Check(!receiver.Verify(time, "retry", sig, body, now.AddSeconds(301)), "expired");
    Check(!receiver.Verify(time, "retry", sig, body, now.AddSeconds(-301)), "future");
    Check(!receiver.Verify(time, "other", sig, body, now), "id");
    Check(await receiver.AcceptAsync(time, "retry", sig, body) == 204, "rotation");
    var reopened = new Receiver(inbox, key);
    Check(await reopened.AcceptAsync(time, "retry", sig, body) == 204, "retry after restart");
    Check(await reopened.AcceptAsync(time, "retry", Sign(time, "retry", [2]), [2]) == 409, "conflicting reuse");
    Check(Directory.GetFiles(inbox, "*.json").Length == 2, "duplicate effect");
    string parallel = Sign(time, "concurrent", body);
    var replies = await Task.WhenAll(Enumerable.Range(0, 8).Select(_ => reopened.AcceptAsync(time, "concurrent", parallel, body)));
    Check(replies.All(status => status == 204) && Directory.GetFiles(inbox, "*.json").Length == 3, "concurrent retry");
}

record IdRow(long Id, int N);
record Product(long Id, string Label, decimal Price);

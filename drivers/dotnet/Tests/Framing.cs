using System.Buffers.Binary;
using System.Net;
using System.Net.Sockets;
using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PulseDB.Client;

internal static class Framing
{
    static async Task<JsonElement> Read(SslStream io, CancellationToken token)
    {
        byte[] prefix = new byte[4];
        await io.ReadExactlyAsync(prefix, token);
        var length = BinaryPrimitives.ReadInt32BigEndian(prefix);
        if (length is < 1 or > 4096) throw new InvalidDataException("Test request");
        byte[] frame = new byte[length];
        await io.ReadExactlyAsync(frame, token);
        return JsonSerializer.Deserialize<JsonElement>(frame);
    }

    static async Task Reply(SslStream io, string json, CancellationToken token)
    {
        byte[] payload = Encoding.UTF8.GetBytes(json);
        byte[] prefix = new byte[4];
        BinaryPrimitives.WriteInt32BigEndian(prefix, payload.Length);
        await io.WriteAsync(prefix.AsMemory(0, 2), token);
        await io.WriteAsync(prefix.AsMemory(2), token);
        await io.WriteAsync(payload.AsMemory(0, 1), token);
        await io.WriteAsync(payload.AsMemory(1), token);
    }

    public static async Task Test()
    {
        using var key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var req = new CertificateRequest("CN=localhost", key, HashAlgorithmName.SHA256);
        var san = new SubjectAlternativeNameBuilder();
        san.AddDnsName("localhost");
        req.CertificateExtensions.Add(san.Build());
        using var generated = req.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddHours(1));
        // Schannel needs a key container for server-side TLS.
        using var cert = X509CertificateLoader.LoadPkcs12(generated.Export(X509ContentType.Pfx), null);
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        var token = timeout.Token;
        var opt = new PulseOptions(((IPEndPoint)listener.LocalEndpoint).Port, "test", "disposable", cert.RawData);
        using var pool = new PulsePool(opt, 1);
        foreach (var mode in new[] { "truncated", "oversized", "wrong-id", "lost-commit", "cancel" })
        {
            using var cancel = CancellationTokenSource.CreateLinkedTokenSource(token);
            async Task Serve()
            {
                using var tcp = await listener.AcceptTcpClientAsync(token);
                using var io = new SslStream(tcp.GetStream());
                await io.AuthenticateAsServerAsync(new SslServerAuthenticationOptions { ServerCertificate = cert }, token);
                await Read(io, token);
                await Reply(io, "{\"ok\":1}", token);
                var first = await Read(io, token);
                if (first.GetProperty("request").GetInt64() != 1) throw new Exception("Sequence");
                await Reply(io, "{\"request\":1,\"ok\":true}", token);
                var last = await Read(io, token);
                if (last.GetProperty("command").GetProperty("op").GetString() != "commit") throw new Exception("Expected COMMIT");
                switch (mode)
                {
                    case "wrong-id": await Reply(io, "{\"request\":3,\"ok\":true}", token); break;
                    case "truncated": await io.WriteAsync(new byte[] { 0, 0, 0, 40, 123 }, token); break;
                    case "oversized": await io.WriteAsync(new byte[] { 0, 64, 0, 1 }, token); break;
                    case "cancel": cancel.Cancel(); await Task.Delay(50, token); break;
                }
            }

            var server = Serve();
            var rent = pool.RentAsync(token);
            if (await Task.WhenAny(rent, server) == server) await server;
            using var db = await rent;
            if (db.SupportsPreparedSets) throw new Exception("Legacy server advertised no set support");
            await db.BeginAsync(token);
            try { await db.CommitAsync(cancel.Token); throw new Exception("Unexpected success " + mode); }
            catch (PulseException e) when (e.OutcomeUnknown && !db.IsOpen) { }
            await server;
        }
        Console.WriteLine("Fragmented frames, broken replies, cancellation and lost COMMIT passed");

        // A malformed compact shape must fail before EF sees even the first row.
        foreach (var bad in new[] {
            """{"row_columns":["x"],"ok":[[1]]}""",
            """{"row_columns":["a","a"],"ok":[[0,1,2]]}""",
            """{"row_columns":["x"],"ok":[[0,1],[2,2]]}""",
            """{"row_columns":["x"],"ok":[[0,1],[0]]}""",
            """{"row_columns":["x"],"ok":[[0,1],[1,2]]}"""
        })
        {
            async Task BadProjection()
            {
                using var tcp = await listener.AcceptTcpClientAsync(token);
                using var io = new SslStream(tcp.GetStream());
                await io.AuthenticateAsServerAsync(new SslServerAuthenticationOptions { ServerCertificate = cert }, token);
                var auth = await Read(io, token);
                if (auth.GetProperty("row_format").GetString() != "reuse64") throw new Exception("Projection negotiation");
                await Reply(io, """{"ok":1,"row_format":"reuse64"}""", token);
                var frame = await Read(io, token);
                if (frame.GetProperty("row_format").GetString() != "reuse64") throw new Exception("Projection request");
                await Reply(io, "{\"request\":" + frame.GetProperty("request").GetRawText() + "," + bad[1..], token);
            }
            var invalid = BadProjection();
            using var db = new PulseDB.Data.PulseConnection(opt);
            await db.OpenAsync(token);
            using var cmd = db.CreateCommand();
            cmd.CommandText = "select x from test.items";
            try { using var reader = await cmd.ExecuteReaderAsync(token); throw new Exception("Bad projection accepted"); }
            catch (PulseException e) when (e.OutcomeUnknown && db.State == System.Data.ConnectionState.Broken) { }
            await invalid;
        }
        Console.WriteLine("Malformed compact projections rejected");

        async Task<(int prepared, int removed, int executed)> CountFrames()
        {
            using var tcp = await listener.AcceptTcpClientAsync(token);
            tcp.NoDelay = true;
            using var io = new SslStream(tcp.GetStream());
            await io.AuthenticateAsServerAsync(new SslServerAuthenticationOptions { ServerCertificate = cert }, token);
            await Read(io, token);
            await Reply(io, "{\"ok\":1}", token);
            int prepared = 0, removed = 0, executed = 0;
            while (true)
            {
                var frame = await Read(io, token);
                var op = frame.GetProperty("command").GetProperty("op").GetString();
                await Reply(io, JsonSerializer.Serialize(new { request = frame.GetProperty("request"), ok = true }), token);
                switch (op)
                {
                    case "prepare": prepared++; break;
                    case "deallocate": removed++; break;
                    case "execute_prepared": executed++; break;
                    case "begin": return (prepared, removed, executed);
                    default: throw new Exception("Unexpected operation " + op);
                }
            }
        }

        // A tracked lookup and two update shapes must stay hot after a full
        // cache turns over. Count real TLS requests, including evictions.
        var frames = CountFrames();
        using var session = await pool.RentAsync(token);
        for (int i = 0; i < 16; i++) await session.PrepareAsync($"select id from demo.rows where id={i}", token);
        for (int i = 0; i < 10; i++)
        {
            await session.ExecutePreparedAsync("select id from demo.rows where id=@id", new { id = i }, token);
            await session.ExecutePreparedAsync(i % 2 == 0 ? "update demo.rows set n=1 where id=@id"
                : "update demo.rows set n=2 where id=@id", new { id = i }, token);
        }
        await session.BeginAsync(token);
        var counts = await frames;
        Console.WriteLine($"Full cache prepares={counts.prepared} evictions={counts.removed} executions={counts.executed}");
        if (counts != (19, 3, 20)) throw new Exception("Hot statements churned in a full cache");
    }
}

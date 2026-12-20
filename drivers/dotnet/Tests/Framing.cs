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
            await db.BeginAsync(token);
            try { await db.CommitAsync(cancel.Token); throw new Exception("Unexpected success " + mode); }
            catch (PulseException e) when (e.OutcomeUnknown && !db.IsOpen) { }
            await server;
        }
        Console.WriteLine("Fragmented frames, broken replies, cancellation and lost COMMIT passed");
    }
}

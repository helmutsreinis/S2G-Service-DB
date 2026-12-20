using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Net;
using Microsoft.AspNetCore.Server.Kestrel.Core;

namespace PulseDB.WebhookExample;

public sealed class Receiver
{
    private readonly string inbox;
    private readonly byte[][] keys;
    public Receiver(string directory, string current, string? previous = null)
    {
        inbox = Directory.CreateDirectory(directory).FullName;
        keys = previous == null ? [Encoding.UTF8.GetBytes(current)] : [Encoding.UTF8.GetBytes(current), Encoding.UTF8.GetBytes(previous)];
        if (keys.Any(k => k.Length < 32)) throw new ArgumentException("Expected at least 32 UTF-8 bytes per signing key");
    }

    public bool Verify(string timestamp, string id, string signature, ReadOnlySpan<byte> body, DateTimeOffset now)
    {
        var seconds = now.ToUnixTimeSeconds();
        if (!long.TryParse(timestamp, NumberStyles.None, CultureInfo.InvariantCulture, out var stamp)
            || stamp < seconds - 300 || stamp > seconds + 300 || signature.Length != 64
            || id.Length is 0 or > 512 || id.Any(c => !char.IsAsciiLetterOrDigit(c) && c != '-' && c != '_')) return false;
        Span<byte> actual = stackalloc byte[32];
        if (Convert.FromHexString(signature, actual, out _, out var n) != System.Buffers.OperationStatus.Done || n != 32) return false;
        var prefix = Encoding.UTF8.GetBytes($"v1.{timestamp}.{id}.");
        bool valid = false;
        foreach (var key in keys)
        {
            using var mac = IncrementalHash.CreateHMAC(HashAlgorithmName.SHA256, key);
            mac.AppendData(prefix);
            mac.AppendData(body);
            valid |= CryptographicOperations.FixedTimeEquals(mac.GetHashAndReset(), actual);
        }
        return valid;
    }

    // The durable inbox entry is the only side effect. A valid duplicate gets
    // the same acknowledgement, even if the first response was lost.
    public async Task<int> AcceptAsync(string timestamp, string id, string signature, byte[] body, CancellationToken token = default)
    {
        if (!Verify(timestamp, id, signature, body, DateTimeOffset.UtcNow)) return 401;
        string target = Path.Combine(inbox, Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(id))) + ".json");
        string temp = Path.Combine(inbox, Guid.NewGuid().ToString("N") + ".tmp");
        try
        {
            await using (var file = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None, 4096, true))
            {
                await file.WriteAsync(body, token);
                file.Flush(true);
            }
            try { File.Move(temp, target, overwrite: false); }
            catch (IOException) when (File.Exists(target))
            {
                var old = await File.ReadAllBytesAsync(target, token);
                if (!old.AsSpan().SequenceEqual(body)) return 409;
            }
            return 204;
        }
        finally { File.Delete(temp); }
    }

    public WebApplication Build(int port = 0)
    {
        var builder = WebApplication.CreateSlimBuilder(new WebApplicationOptions { Args = [] });
        builder.Logging.ClearProviders();
        builder.WebHost.ConfigureKestrel(server =>
        {
            server.Limits.MaxRequestBodySize = 4 << 20;
            server.Listen(IPAddress.Loopback, port, listen => listen.Protocols = HttpProtocols.Http1);
        });
        var app = builder.Build();
        app.MapPost("/events", async (HttpContext http) =>
        {
            var request = http.Request;
            var h = request.Headers;
            using var buffer = new MemoryStream();
            await request.Body.CopyToAsync(buffer, http.RequestAborted);
            http.Response.StatusCode = await AcceptAsync(h["X-PulseDB-Timestamp"].ToString(),
                h["Idempotency-Key"].ToString(), h["X-PulseDB-Signature"].ToString(),
                buffer.ToArray(), http.RequestAborted);
        });
        return app;
    }
}

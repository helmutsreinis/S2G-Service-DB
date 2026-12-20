using System.Buffers.Binary;
using System.Data.Common;
using System.Diagnostics;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Text.Json;

namespace PulseDB.Client;

public sealed class PulseException(string code, string message, Exception? inner = null) : DbException(message, inner)
{
    public string Code { get; } = code;
    public int? Step { get; init; }
    public bool? Missing { get; init; }
    public bool OutcomeUnknown => Code == "UNKNOWN";
}

public sealed class PulseOptions
{
    internal readonly byte[] Pin;
    internal readonly string Password;
    public int Port { get; }
    public string User { get; }
    public TimeSpan Timeout { get; }

    public PulseOptions(int port, string user, string password, byte[] certificate, TimeSpan? timeout = null)
    {
        if (port is < 1 or > 65535) throw new ArgumentOutOfRangeException(nameof(port));
        ArgumentException.ThrowIfNullOrEmpty(user);
        ArgumentException.ThrowIfNullOrEmpty(password);
        if (certificate is not { Length: > 0 }) throw new ArgumentException("Expected server.der");
        Timeout = timeout ?? TimeSpan.FromSeconds(15);
        if (Timeout <= TimeSpan.Zero || Timeout > TimeSpan.FromDays(1)) throw new ArgumentOutOfRangeException(nameof(timeout));
        Port = port;
        User = user;
        Password = password;
        Pin = certificate.ToArray();
    }
}

/// <summary>Local elapsed times for one successful native command. Header wait includes server work.</summary>
public readonly record struct PulseExchangeTiming(TimeSpan Encode, TimeSpan Write, TimeSpan HeaderWait,
    TimeSpan BodyRead, TimeSpan Decode);

internal sealed class ExchangeProbe
{
    internal long Started = Stopwatch.GetTimestamp();
    internal long Encoded, Written, Header, Body;

    internal PulseExchangeTiming Finish() => new(
        Stopwatch.GetElapsedTime(Started, Encoded), Stopwatch.GetElapsedTime(Encoded, Written),
        Stopwatch.GetElapsedTime(Written, Header), Stopwatch.GetElapsedTime(Header, Body),
        Stopwatch.GetElapsedTime(Body));
}

internal sealed class Wire : IDisposable
{
    private readonly TcpClient socket;
    private readonly SslStream tls;
    private readonly TimeSpan timeout;
    private long next;
    internal long NextStatement;
    internal readonly Dictionary<string, string> Statements = new();
    internal bool Broken { get; private set; }
    internal long Created { get; } = Environment.TickCount64;
    internal long LastUsed { get; private set; } = Environment.TickCount64;

    private Wire(TcpClient tcp, PulseOptions options)
    {
        socket = tcp;
        timeout = options.Timeout;
        tls = new SslStream(socket.GetStream(), false, (_, cert, _, errors) =>
            cert is System.Security.Cryptography.X509Certificates.X509Certificate2 leaf &&
            (errors & ~SslPolicyErrors.RemoteCertificateChainErrors) == 0 &&
            leaf.RawDataMemory.Span.SequenceEqual(options.Pin) &&
            leaf.NotBefore.ToUniversalTime() <= DateTime.UtcNow && DateTime.UtcNow <= leaf.NotAfter.ToUniversalTime());
    }

    internal static async Task<Wire> Open(PulseOptions options, CancellationToken token)
    {
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(token);
        limit.CancelAfter(options.Timeout);
        var tcp = new TcpClient { NoDelay = true };
        try
        {
            await tcp.ConnectAsync(IPAddress.Loopback, options.Port, limit.Token).ConfigureAwait(false);
            var wire = new Wire(tcp, options);
            await wire.tls.AuthenticateAsClientAsync(new SslClientAuthenticationOptions
            {
                TargetHost = "localhost",
                EnabledSslProtocols = SslProtocols.Tls12 | SslProtocols.Tls13,
                AllowTlsResume = false
            }, limit.Token).ConfigureAwait(false);
            var auth = new { version = 1, user = options.User, password = options.Password };
            var reply = await wire.Exchange(auth, null, limit.Token).ConfigureAwait(false);
            if (reply.GetInt32() != 1) throw new PulseException("VERSION", "Protocol version mismatch");
            return wire;
        }
        catch (Exception e)
        {
            tcp.Dispose();
            token.ThrowIfCancellationRequested();
            if (e is PulseException) throw;
            throw new PulseException("CONNECT_FAILED", "Could not open trusted PulseDB session", e);
        }
    }

    internal Task<JsonElement> Send(object command, CancellationToken token, ExchangeProbe? probe = null)
    {
        var request = ++next;
        return Exchange(new { request, command }, request, token, probe);
    }

    private async Task<JsonElement> Exchange(object envelope, long? request, CancellationToken token, ExchangeProbe? probe = null)
    {
        token.ThrowIfCancellationRequested();
        var body = JsonSerializer.SerializeToUtf8Bytes(envelope);
        if (body.Length > (request == null ? 4096 : 4 << 20))
            throw new PulseException("FRAME_LIMIT", "Request exceeds frame budget");
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(token);
        limit.CancelAfter(timeout);
        var packet = new byte[4 + body.Length];
        BinaryPrimitives.WriteInt32BigEndian(packet, body.Length);
        body.CopyTo(packet, 4);
        var prefix = packet.AsMemory(0, 4);
        token.ThrowIfCancellationRequested();
        try
        {
            if (probe != null) probe.Encoded = Stopwatch.GetTimestamp();
            await tls.WriteAsync(packet, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Written = Stopwatch.GetTimestamp();
            await tls.ReadExactlyAsync(prefix, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Header = Stopwatch.GetTimestamp();
            int length = BinaryPrimitives.ReadInt32BigEndian(prefix.Span);
            if (length is <= 0 or > (4 << 20)) throw new InvalidDataException("Invalid PulseDB frame");
            byte[] data = new byte[length];
            await tls.ReadExactlyAsync(data, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Body = Stopwatch.GetTimestamp();
            using var doc = JsonDocument.Parse(data, new JsonDocumentOptions { AllowDuplicateProperties = false });
            var root = doc.RootElement;
            if (request.HasValue ? root.GetProperty("request").GetInt64() != request : root.TryGetProperty("request", out _))
                throw new InvalidDataException("Unexpected request ID");
            var success = root.TryGetProperty("ok", out var ok);
            if (success == root.TryGetProperty("error", out var error)) throw new InvalidDataException("Invalid reply");
            LastUsed = Environment.TickCount64;
            if (success) return ok.Clone();
            var code = error.GetString();
            if (string.IsNullOrEmpty(code)) throw new InvalidDataException("Missing error code");
            throw new PulseException(code, root.GetProperty("message").GetString() ?? code)
            {
                Step = root.TryGetProperty("step", out var step) ? step.GetInt32() : null,
                Missing = root.TryGetProperty("missing", out var missing) ? missing.GetBoolean() : null
            };
        }
        catch (PulseException e) when (!e.OutcomeUnknown) { throw; }
        catch (Exception e)
        {
            Dispose();
            if (request == null) throw;
            throw new PulseException("UNKNOWN", "No definitive reply. Reconcile before retrying.", e);
        }
    }

    public void Dispose()
    {
        Broken = true;
        socket.Dispose();
        tls.Dispose();
    }
}

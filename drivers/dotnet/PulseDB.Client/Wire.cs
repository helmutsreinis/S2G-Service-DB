using System.Buffers;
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
    public bool RejectedBeforeSend { get; internal init; }
    public bool RollbackRequired { get; internal init; }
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
    TimeSpan BodyRead, TimeSpan Decode)
{
    public TimeSpan Parse { get; init; }
    public TimeSpan Validate { get; init; }
    public TimeSpan Completion { get; init; }
}

internal sealed class ExchangeProbe
{
    internal long Started = Stopwatch.GetTimestamp();
    internal long Encoded, Written, Header, Body, Parsed, Validated;

    internal PulseExchangeTiming Finish()
    {
        var end = Stopwatch.GetTimestamp();
        return new(
            Stopwatch.GetElapsedTime(Started, Encoded), Stopwatch.GetElapsedTime(Encoded, Written),
            Stopwatch.GetElapsedTime(Written, Header), Stopwatch.GetElapsedTime(Header, Body),
            Stopwatch.GetElapsedTime(Body, end))
        {
            Parse = Stopwatch.GetElapsedTime(Body, Parsed),
            Validate = Stopwatch.GetElapsedTime(Parsed, Validated),
            Completion = Stopwatch.GetElapsedTime(Validated, end)
        };
    }
}

// Per command, never shared by leases. Only ADO readers opt in.
internal sealed class ReaderProjection : IDisposable
{
    internal string[]? Names;
    internal JsonElement[]? Rows;
    private byte[]? buffer;
    private JsonDocument? document;

    // A buffered reader can outlive the connection lease. Never parse
    // against the wire's reusable frame, even when the lease is pooled.
    internal Memory<byte> Rent(int length)
    {
        buffer = ArrayPool<byte>.Shared.Rent(length);
        return buffer.AsMemory(0, length);
    }

    internal JsonElement Parse(ReadOnlyMemory<byte> data, JsonDocumentOptions options)
    {
        document = JsonDocument.Parse(data, options);
        return document.RootElement;
    }

    public void Dispose()
    {
        document?.Dispose();
        document = null;
        if (buffer != null) ArrayPool<byte>.Shared.Return(buffer, clearArray: true);
        buffer = null;
    }

    internal void Bind(JsonElement columns, JsonElement rows)
    {
        if (columns.ValueKind != JsonValueKind.Array || columns.GetArrayLength() == 0 ||
            rows.ValueKind != JsonValueKind.Array || rows.GetArrayLength() == 0)
            throw new InvalidDataException("Invalid projection");
        var names = new string[columns.GetArrayLength()];
        var seen = new HashSet<string>(StringComparer.Ordinal);
        int i = 0;
        foreach (var column in columns.EnumerateArray())
        {
            if (column.GetString() is not string name || !seen.Add(name))
                throw new InvalidDataException("Invalid projection column");
            names[i++] = name;
        }
        var validated = new JsonElement[rows.GetArrayLength()];
        int index = 0;
        foreach (var row in rows.EnumerateArray())
        {
            if (row.ValueKind != JsonValueKind.Array || row.GetArrayLength() < 1 ||
                !row[0].TryGetUInt64(out ulong reused) || (names.Length < 64 && (reused >> names.Length) != 0) ||
                (index == 0 && reused != 0) || row.GetArrayLength() != names.Length - System.Numerics.BitOperations.PopCount(reused) + 1)
                throw new InvalidDataException("Invalid projection row");
            validated[index++] = row;
        }
        Rows = validated;
        Names = names;
    }
}

internal sealed class Wire : IDisposable
{
    private readonly TcpClient socket;
    private readonly SslStream tls;
    private readonly TimeSpan timeout;
    // Each lease permits one exchange at a time. Reserve the length prefix
    // before encoding so the entire frame can go to TLS in one write.
    private sealed class Frame : IBufferWriter<byte>
    {
        private byte[] bytes = new byte[4096];
        private int used;
        internal Memory<byte> Packet => bytes.AsMemory(0, used);

        public void Advance(int count)
        {
            if ((uint)count > bytes.Length - used) throw new ArgumentOutOfRangeException(nameof(count));
            used += count;
        }

        public Memory<byte> GetMemory(int sizeHint = 0)
        {
            int required = checked(used + Math.Max(1, sizeHint));
            if (required > bytes.Length)
            {
                var larger = new byte[Math.Max(required, bytes.Length * 2)];
                Packet.CopyTo(larger);
                Array.Clear(bytes);
                bytes = larger;
            }
            return bytes.AsMemory(used);
        }

        public Span<byte> GetSpan(int sizeHint = 0) => GetMemory(sizeHint).Span;

        internal void Clear(bool incomplete = false)
        {
            // A failed converter may have written bytes without calling Advance.
            if (incomplete) Array.Clear(bytes);
            else Packet.Span.Clear();
            used = 0;
            if (bytes.Length > 65536) bytes = new byte[4096];
        }
    }

    private readonly Frame frame = new();
    private readonly Utf8JsonWriter writer;
    private long next;
    internal long NextStatement;
    // Eviction depends on insertion order. Dictionary can reuse the first
    // removed slot and repeatedly evict the statement we just prepared.
    internal readonly OrderedDictionary<string, string> Statements = new();
    internal bool Broken { get; private set; }
    internal bool PreparedSets { get; private set; }
    private const string DeltaRows = "reuse64";
    private bool deltaRows;
    internal long Created { get; } = Environment.TickCount64;
    internal long LastUsed { get; private set; } = Environment.TickCount64;

    private Wire(TcpClient tcp, PulseOptions options)
    {
        socket = tcp;
        writer = new Utf8JsonWriter(frame);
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
            var auth = new { version = 1, user = options.User, password = options.Password, prepare_sets = true, row_format = DeltaRows };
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

    internal Task<JsonElement> Send(object command, CancellationToken token, ExchangeProbe? probe = null, Action<JsonElement>? validate = null,
        ReaderProjection? projection = null)
    {
        var request = ++next;
        if (deltaRows && projection != null)
            return Exchange(new { request, command, row_format = DeltaRows }, request, token, probe, validate, projection);
        return Exchange(new { request, command }, request, token, probe, validate);
    }

    private async Task<JsonElement> Exchange(object envelope, long? request, CancellationToken token,
        ExchangeProbe? probe = null, Action<JsonElement>? validate = null, ReaderProjection? projection = null)
    {
        token.ThrowIfCancellationRequested();
        bool sending = false;
        try
        {
            frame.Advance(4);
            JsonSerializer.Serialize(writer, envelope);
            writer.Flush();
            var packet = frame.Packet;
            if (packet.Length - 4 > (request == null ? 4096 : 4 << 20))
                throw new PulseException("FRAME_LIMIT", "Request exceeds frame budget") { RejectedBeforeSend = true };
            if (validate != null)
            {
                // Check the exact bytes that will be sent, even for custom converters.
                using var outgoing = JsonDocument.Parse(packet[4..], new JsonDocumentOptions { AllowDuplicateProperties = false });
                validate(outgoing.RootElement.GetProperty("command"));
            }
            BinaryPrimitives.WriteInt32BigEndian(packet.Span, packet.Length - 4);
            using var limit = token.CanBeCanceled ? CancellationTokenSource.CreateLinkedTokenSource(token) : new CancellationTokenSource();
            limit.CancelAfter(timeout);
            var prefix = packet[..4];
            token.ThrowIfCancellationRequested();
            sending = true;
            if (probe != null) probe.Encoded = Stopwatch.GetTimestamp();
            await tls.WriteAsync(packet, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Written = Stopwatch.GetTimestamp();
            await tls.ReadExactlyAsync(prefix, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Header = Stopwatch.GetTimestamp();
            int length = BinaryPrimitives.ReadInt32BigEndian(prefix.Span);
            if (length is <= 0 or > (4 << 20)) throw new InvalidDataException("Invalid PulseDB frame");
            frame.Clear();
            var owner = length >= 4096 ? projection : null;
            var data = owner == null ? frame.GetMemory(length)[..length] : owner.Rent(length);
            if (owner == null) frame.Advance(length);
            await tls.ReadExactlyAsync(data, limit.Token).ConfigureAwait(false);
            if (probe != null) probe.Body = Stopwatch.GetTimestamp();
            var options = new JsonDocumentOptions { AllowDuplicateProperties = false };
            var root = owner == null ? JsonElement.Parse(data.Span, options) : owner.Parse(data, options);
            if (probe != null) probe.Parsed = Stopwatch.GetTimestamp();
            if (request.HasValue ? root.GetProperty("request").GetInt64() != request : root.TryGetProperty("request", out _))
                throw new InvalidDataException("Unexpected request ID");
            var success = root.TryGetProperty("ok", out var ok);
            if (success == root.TryGetProperty("error", out var error)) throw new InvalidDataException("Invalid reply");
            LastUsed = Environment.TickCount64;
            if (success)
            {
                if (!request.HasValue)
                {
                    PreparedSets = root.TryGetProperty("prepare_sets", out var sets) && sets.ValueKind == JsonValueKind.True;
                    deltaRows = root.TryGetProperty("row_format"u8, out var format) && format.ValueEquals(DeltaRows);
                }
                if (root.TryGetProperty("row_columns"u8, out var columns))
                {
                    if (projection == null) throw new InvalidDataException("Unexpected projection");
                    projection.Bind(columns, ok);
                }
                if (probe != null) probe.Validated = Stopwatch.GetTimestamp();
                return ok;
            }
            var code = error.GetString();
            if (string.IsNullOrEmpty(code)) throw new InvalidDataException("Missing error code");
            throw new PulseException(code, root.GetProperty("message").GetString() ?? code)
            {
                RollbackRequired = root.TryGetProperty("rollback_required", out var rollback) && rollback.GetBoolean(),
                Step = root.TryGetProperty("step", out var step) ? step.GetInt32() : null,
                Missing = root.TryGetProperty("missing", out var missing) ? missing.GetBoolean() : null
            };
        }
        catch (PulseException e) when (!e.OutcomeUnknown) { throw; }
        catch (Exception e) when (sending)
        {
            Dispose();
            if (request == null) throw;
            throw new PulseException("UNKNOWN", "No definitive reply. Reconcile before retrying.", e);
        }
        finally
        {
            writer.Reset(frame);
            frame.Clear(incomplete: !sending);
        }
    }

    public void Dispose()
    {
        Broken = true;
        socket.Dispose();
        tls.Dispose();
    }
}

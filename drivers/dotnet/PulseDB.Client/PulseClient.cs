using System.Text.Json;

namespace PulseDB.Client;

public sealed record DeletePreview(int Deleted, int Updated, string Fingerprint);

/// <summary>One exclusive native session. Dispose to release the lease.</summary>
public sealed class PulseClient : IDisposable, IAsyncDisposable
{
    private readonly Wire wire;
    private readonly PulsePool? pool;
    private readonly object gate = new();
    private bool disposed, busy;
    public bool InTransaction { get; private set; }
    public bool IsOpen => !disposed && !wire.Broken;
    public bool SupportsPreparedSets => wire.PreparedSets;
    internal static readonly JsonSerializerOptions Records = new() { PropertyNameCaseInsensitive = true };

    internal PulseClient(Wire wire, PulsePool? pool) => (this.wire, this.pool) = (wire, pool);
    public static async Task<PulseClient> ConnectAsync(PulseOptions options, CancellationToken token = default) =>
        new(await Wire.Open(options, token).ConfigureAwait(false), null);

    private async Task<JsonElement> Run(Func<Task<JsonElement>> action, bool? transaction = null)
    {
        lock (gate)
        {
            ObjectDisposedException.ThrowIf(!IsOpen, this);
            if (busy) throw new InvalidOperationException("Only one outstanding operation per lease");
            if (transaction == InTransaction) throw new InvalidOperationException("Invalid transaction state");
            busy = true;
        }
        try
        {
            var result = await action().ConfigureAwait(false);
            if (transaction.HasValue) InTransaction = transaction.Value;
            return result;
        }
        catch (PulseException e) when (transaction == null && InTransaction && e.RollbackRequired && !e.OutcomeUnknown)
        {
            // The server explicitly retained a failed transaction for ROLLBACK TO.
            throw;
        }
        catch (PulseException e) when (transaction == null && e.RejectedBeforeSend && e.Code == "FRAME_LIMIT")
        {
            // No bytes left the process. The transaction can still accept smaller commands.
            throw;
        }
        catch
        {
            // A failed command can discard the transaction on the server.
            // Never let subsequent statements escape into autocommit.
            if (InTransaction || transaction.HasValue) wire.Dispose();
            throw;
        }
        finally
        {
            lock (gate)
            {
                busy = false;
                if (disposed) Release();
            }
        }
    }

    public Task BeginAsync(CancellationToken token = default) => Run(() => wire.Send(new { op = "begin" }, token), true);
    public Task CommitAsync(CancellationToken token = default) => Run(() => wire.Send(new { op = "commit" }, token), false);
    public Task RollbackAsync(CancellationToken token = default) => Run(() => wire.Send(new { op = "rollback" }, token), false);

    private static void CheckSql(string sql)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sql);
        var text = sql.AsSpan().TrimStart();
        int n = 0;
        while (n < text.Length && char.IsAsciiLetter(text[n])) n++;
        var verb = text[..n];
        if (verb.Equals("begin", StringComparison.OrdinalIgnoreCase) || verb.Equals("commit", StringComparison.OrdinalIgnoreCase) ||
            verb.Equals("rollback", StringComparison.OrdinalIgnoreCase) || verb.Equals("use", StringComparison.OrdinalIgnoreCase))
            throw new PulseException("SESSION_CONTROL", "Use transaction methods and qualified table names");
    }

    public Task<JsonElement> ExecuteAsync(string sql, object? parameters = null, CancellationToken token = default) =>
        Run(() =>
        {
            CheckSql(sql);
            return wire.Send(new { op = "sql", sql, @params = parameters }, token);
        });

    public Task<JsonElement> CommandAsync(object command, CancellationToken token = default)
        => Command(command, token, null);

    /// <summary>Measure a single exchange without storing a command or timing on the pooled session.</summary>
    public async Task<(JsonElement Result, PulseExchangeTiming Timing)> TimedCommandAsync(object command,
        CancellationToken token = default)
    {
        var probe = new ExchangeProbe();
        var result = await Command(command, token, probe).ConfigureAwait(false);
        return (result, probe.Finish());
    }

    private Task<JsonElement> Command(object command, CancellationToken token, ExchangeProbe? probe) =>
        Run(() => wire.Send(command, token, probe, ValidateCommand));

    private static void ValidateCommand(JsonElement q)
    {
        if (q.ValueKind != JsonValueKind.Object || !q.TryGetProperty("op", out var op) ||
            op.GetString() is "begin" or "commit" or "rollback" or "use" or "prepare" or "execute_prepared" or "deallocate")
            throw new PulseException("SESSION_CONTROL", "Reserved native command");
        if (op.GetString() == "sql") CheckSql(q.GetProperty("sql").GetString()!);
    }

    public async Task<T[]> QueryAsync<T>(string sql, object? parameters = null, CancellationToken token = default) =>
        (await ExecuteAsync(sql, parameters, token).ConfigureAwait(false)).Deserialize<T[]>(Records)!;

    public async Task<T?> GetAsync<T>(string table, object id, CancellationToken token = default) where T : class =>
        (await Run(() => wire.Send(new { op = "get", table, id }, token)).ConfigureAwait(false)).Deserialize<T>(Records);

    public Task<JsonElement> UpdateAsync(string table, object id, object patch, CancellationToken token = default, string? operationId = null) =>
        CommandAsync(operationId == null ? new { op = "update", table, id, row = patch } :
            (object)new { op = "update", table, id, row = patch, operation_id = operationId }, token);

    public async Task<DeletePreview> PreviewDeleteAsync(string table, object id, CancellationToken token = default) =>
        (await CommandAsync(new { op = "preview", table, id }, token).ConfigureAwait(false)).Deserialize<DeletePreview>(Records)!;

    public Task<JsonElement> BulkInsertAsync(string table, string[] columns, object?[][] rows, bool upsert = false,
        string? operationId = null, CancellationToken token = default) =>
        Run(() => wire.Send(operationId == null ? new { op = "bulk_insert", table, columns, rows, upsert } :
            (object)new { op = "bulk_insert", table, columns, rows, upsert, operation_id = operationId }, token));

    private async Task<string> Prepare(string sql, CancellationToken token)
    {
        CheckSql(sql);
        var cache = wire.Statements;
        if (cache.TryGetValue(sql, out var saved)) return saved;
        string name = "stmt_" + (++wire.NextStatement).ToString(System.Globalization.CultureInfo.InvariantCulture);
        if (cache.Count == 16)
        {
            var oldest = cache.GetAt(0);
            await wire.Send(new { op = "deallocate", name = oldest.Value }, token).ConfigureAwait(false);
            cache.RemoveAt(0);
        }
        await wire.Send(new { op = "prepare", name, sql }, token).ConfigureAwait(false);
        cache.Add(sql, name);
        return name;
    }

    public Task PrepareAsync(string sql, CancellationToken token = default) =>
        Run(async () => { await Prepare(sql, token).ConfigureAwait(false); return default; });

    internal Task<JsonElement> ExecuteReaderAsync(string sql, object? parameters, bool prepared, ReaderProjection projection, CancellationToken token) =>
        prepared ? Prepared(sql, parameters, token, projection) : Run(() =>
        {
            CheckSql(sql);
            return wire.Send(new { op = "sql", sql, @params = parameters }, token, projection: projection);
        });

    public Task<JsonElement> ExecutePreparedAsync(string sql, object? parameters = null, CancellationToken token = default) =>
        Prepared(sql, parameters, token, null);

    private Task<JsonElement> Prepared(string sql, object? parameters, CancellationToken token, ReaderProjection? projection) =>
        // Only validated SQL enters the per-wire cache. Look up inside the
        // exclusive lease and skip both async preparation steps on a hit.
        Run(() => wire.Statements.TryGetValue(sql, out var name)
            ? wire.Send(new { op = "execute_prepared", name, @params = parameters }, token, projection: projection)
            : PrepareAndSend(sql, parameters, token, projection));

    private async Task<JsonElement> PrepareAndSend(string sql, object? parameters, CancellationToken token, ReaderProjection? projection)
    {
        var name = await Prepare(sql, token).ConfigureAwait(false);
        return await wire.Send(new { op = "execute_prepared", name, @params = parameters }, token, projection: projection).ConfigureAwait(false);
    }

    private void Release()
    {
        if (InTransaction || pool == null) wire.Dispose();
        pool?.Release(wire);
    }
    public void Dispose()
    {
        lock (gate)
        {
            if (disposed) return;
            disposed = true;
            if (!busy) Release();
        }
    }
    public ValueTask DisposeAsync() { Dispose(); return default; }
}

public sealed class PulsePool : IDisposable
{
    internal PulseOptions Options { get; }
    public int Port => Options.Port;
    private readonly SemaphoreSlim slots;
    private readonly Stack<Wire> idle = new();
    private int waiting;
    private bool disposed;
    public PulsePool(PulseOptions options, int size = 4)
    {
        if (size is < 1 or > 128) throw new ArgumentOutOfRangeException(nameof(size));
        Options = options;
        slots = new(size, size);
    }

    public async Task<PulseClient> RentAsync(CancellationToken token = default)
    {
        if (!slots.Wait(0, token))
        {
            try
            {
                if (Interlocked.Increment(ref waiting) > 128) throw new PulseException("POOL_BUSY", "Too many waiting callers");
                if (!await slots.WaitAsync(Options.Timeout, token).ConfigureAwait(false))
                    throw new PulseException("POOL_TIMEOUT", "Timed out waiting for a connection");
            }
            finally { Interlocked.Decrement(ref waiting); }
        }
        try
        {
            lock (idle)
            {
                ObjectDisposedException.ThrowIf(disposed, this);
                while (idle.TryPop(out var cached))
                {
                    if (Environment.TickCount64 - cached.LastUsed < 240000 && Environment.TickCount64 - cached.Created < 3000000) return new(cached, this);
                    cached.Dispose();
                }
            }
            var wire = await Wire.Open(Options, token).ConfigureAwait(false);
            lock (idle)
            {
                if (disposed) { wire.Dispose(); throw new ObjectDisposedException(nameof(PulsePool)); }
                return new(wire, this);
            }
        }
        catch { slots.Release(); throw; }
    }

    public async IAsyncEnumerable<T> StreamAsync<T>(string sql, object? parameters = null, int pageSize = 512,
        [System.Runtime.CompilerServices.EnumeratorCancellation] CancellationToken token = default)
    {
        if (pageSize is < 1 or > 1000) throw new ArgumentOutOfRangeException(nameof(pageSize));
        var args = JsonSerializer.SerializeToElement(parameters);
        using var db = await RentAsync(token).ConfigureAwait(false);
        await db.BeginAsync(token).ConfigureAwait(false);
        try
        {
            JsonElement? cursor = null;
            do
            {
                object page = cursor.HasValue ? new { size = pageSize, cursor } : new { size = pageSize };
                var result = await db.CommandAsync(new { op = "stream_page", sql, @params = args, page }, token).ConfigureAwait(false);
                var next = result.GetProperty("next");
                cursor = next.ValueKind == JsonValueKind.Null ? null : next;
                foreach (var row in result.GetProperty("rows").EnumerateArray())
                {
                    token.ThrowIfCancellationRequested();
                    yield return row.Deserialize<T>(PulseClient.Records)!;
                }
            } while (cursor.HasValue);
        }
        finally
        {
            if (db.IsOpen) await db.RollbackAsync().ConfigureAwait(false);
        }
    }

    internal void Release(Wire wire)
    {
        lock (idle)
        {
            if (disposed || wire.Broken) wire.Dispose();
            else idle.Push(wire);
        }
        slots.Release();
    }

    public void Dispose()
    {
        lock (idle)
        {
            disposed = true;
            while (idle.TryPop(out var wire)) wire.Dispose();
        }
    }
}

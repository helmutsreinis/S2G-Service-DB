using PulseDB.Client;
using System.Data;
using System.Data.Common;
using System.Diagnostics.CodeAnalysis;
using System.Text.Json;

namespace PulseDB.Data;

public sealed class PulseCommand : DbCommand
{
    private readonly Parameters args = new();
    private CancellationTokenSource? active;
    private string? prepared;
    private PulseConnection? connection;
    private int timeout = 30;
    [AllowNull] public override string CommandText { get; set; } = "";
    public override int CommandTimeout { get => timeout; set => timeout = value >= 0 ? value : throw new ArgumentOutOfRangeException(nameof(value)); }
    public override CommandType CommandType { get => CommandType.Text; set { if (value != CommandType.Text) throw new NotSupportedException("Text commands only"); } }
    public bool PrepareOnExecute { get; set; }
    /// <summary>Automatically prepare generated set writes only on supporting servers.</summary>
    public bool PrepareSetOnExecute { get; set; }
    /// <summary>Reject buffered results above this size before returning a reader.</summary>
    public int? MaximumRows { get; set; }
    public override bool DesignTimeVisible { get; set; }
    public override UpdateRowSource UpdatedRowSource { get; set; }
    protected override DbConnection? DbConnection { get => connection; set => connection = (PulseConnection?)value; }
    protected override DbTransaction? DbTransaction { get; set; }
    protected override DbParameterCollection DbParameterCollection => args;
    protected override DbParameter CreateDbParameter() => new PulseParameter();
    public override void Cancel()
    {
        try { Volatile.Read(ref active)?.Cancel(); }
        catch (ObjectDisposedException) { } // Completed concurrently.
    }
    public override void Prepare() => PrepareAsync().GetAwaiter().GetResult();
    public override Task PrepareAsync(CancellationToken cancellationToken = default) => Execute(true, cancellationToken);
    private async Task<JsonElement> Execute(bool prepare, CancellationToken token, ReaderProjection? projection = null)
    {
        var db = connection ?? throw new InvalidOperationException("Set Connection");
        if (db.Transaction != DbTransaction || DbTransaction != null && DbTransaction.Connection != db)
            throw new InvalidOperationException("Assign the active transaction");
        using var limit = token.CanBeCanceled ? CancellationTokenSource.CreateLinkedTokenSource(token) : new CancellationTokenSource();
        if (timeout > 0) limit.CancelAfter(TimeSpan.FromSeconds(timeout));
        if (Interlocked.CompareExchange(ref active, limit, null) != null) throw new InvalidOperationException("Command already running");
        try
        {
            var sql = CommandText;
            if (prepare)
            {
                await db.Client.PrepareAsync(sql, limit.Token).ConfigureAwait(false);
                prepared = sql;
                return default;
            }
            bool auto = PrepareOnExecute || (PrepareSetOnExecute && db.Client.SupportsPreparedSets);
            bool usePrepared = sql == prepared || (auto && sql.Length <= 8192);
            if (projection != null)
                return await db.Client.ExecuteReaderAsync(sql, args.Bind(), usePrepared, projection, limit.Token).ConfigureAwait(false);
            return usePrepared
                ? await db.Client.ExecutePreparedAsync(sql, args.Bind(), limit.Token).ConfigureAwait(false)
                : await db.Client.ExecuteAsync(sql, args.Bind(), limit.Token).ConfigureAwait(false);
        }
        finally { Interlocked.Exchange(ref active, null); }
    }
    internal static int Affected(JsonElement result)
    {
        if (result.ValueKind != JsonValueKind.Object) return -1;
        if (result.TryGetProperty("inserted", out var inserts)) return inserts.GetInt32() + result.GetProperty("updated").GetInt32();
        if (result.TryGetProperty("affected"u8, out var count) && count.TryGetInt32(out var n)) return n;
        if (result.TryGetProperty("deleted"u8, out count) && count.TryGetInt32(out n)) return n;
        if (result.TryGetProperty("action", out var action) && action.GetString() == "skip") return 0;
        return result.TryGetProperty("id", out _) ? 1 : -1;
    }
    /// <summary>Execute a single INSERT and return the server's primary key.</summary>
    public async Task<JsonElement> ExecuteInsertAsync(CancellationToken cancellationToken = default)
    {
        var result = await Execute(false, cancellationToken).ConfigureAwait(false);
        return result.GetProperty("id");
    }

    /// <summary>Execute a single write with RETURNING and retrieve its generated values.</summary>
    public async Task<(int Affected, JsonElement Id, long? Version)> ExecuteReturningAsync(CancellationToken cancellationToken = default)
    {
        var result = await Execute(false, cancellationToken).ConfigureAwait(false);
        result.TryGetProperty("id", out var id);
        return (Affected(result), id, result.TryGetProperty("version", out var v) ? v.GetInt64() : null);
    }

    public override int ExecuteNonQuery() => ExecuteNonQueryAsync().GetAwaiter().GetResult();
    public override async Task<int> ExecuteNonQueryAsync(CancellationToken cancellationToken) =>
        Affected(await Execute(false, cancellationToken).ConfigureAwait(false));
    public override object? ExecuteScalar() => ExecuteScalarAsync().GetAwaiter().GetResult();
    public override async Task<object?> ExecuteScalarAsync(CancellationToken cancellationToken)
    {
        using var reader = await ExecuteDbDataReaderAsync(CommandBehavior.SingleRow, cancellationToken).ConfigureAwait(false);
        return reader.Read() && reader.FieldCount > 0 ? reader.GetValue(0) : null;
    }
    protected override DbDataReader ExecuteDbDataReader(CommandBehavior behavior) =>
        ExecuteDbDataReaderAsync(behavior, default).GetAwaiter().GetResult();
    protected override async Task<DbDataReader> ExecuteDbDataReaderAsync(CommandBehavior behavior, CancellationToken cancellationToken)
    {
        if ((behavior & (CommandBehavior.SchemaOnly | CommandBehavior.KeyInfo)) != 0) throw new NotSupportedException("Schema-only requests unavailable");
        var projection = new ReaderProjection();
        try
        {
            var result = await Execute(false, cancellationToken, projection).ConfigureAwait(false);
            if (MaximumRows is int max && result.ValueKind == JsonValueKind.Array && result.GetArrayLength() > max)
                throw new InvalidOperationException("Result may be truncated. Reduce the query size or use snapshot streaming.");
            return new PulseReader(result, behavior, connection!, projection);
        }
        catch
        {
            projection.Dispose();
            throw;
        }
    }
}

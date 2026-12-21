using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;
using PulseDB.Data;
using System.Security.Cryptography;
using System.Text.Json;

namespace PulseDB.EntityFrameworkCore;

public sealed record PulseImportCheckpoint(Guid ImportId, long Rows = 0, long Inserted = 0, long Updated = 0,
    long Skipped = 0, string? Prefix = null, ulong? PendingSequence = null, string? PendingDigest = null)
{
    [System.Text.Json.Serialization.JsonIgnore(Condition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull)]
    public string? SourceBinding { get; init; }
}

public sealed record PulseBulkResult(long Rows, long Inserted, long Updated, long Skipped);

public static class PulseImportExtensions
{
    public static Task<PulseBulkResult> BulkUpsertAsync<T>(this DbContext db, IEnumerable<T> rows,
        int batchSize = 512, CancellationToken cancellationToken = default) where T : class =>
        db.BulkUpsertAsync(rows.ToAsyncEnumerable(), batchSize, cancellationToken);

    public static async Task<PulseBulkResult> BulkUpsertAsync<T>(this DbContext db, IAsyncEnumerable<T> rows,
        int batchSize = 512, CancellationToken cancellationToken = default) where T : class
    {
        var result = await Import(db, rows, true, new(Guid.NewGuid()), null, batchSize, cancellationToken).ConfigureAwait(false);
        return new(result.Rows, result.Inserted, result.Updated, result.Skipped);
    }

    /// <summary>Replay a stable source from its beginning. Persist each checkpoint before returning from save.</summary>
    public static Task<PulseImportCheckpoint> ResumeBulkImportAsync<T>(this DbContext db, IAsyncEnumerable<T> rows,
        PulseImportCheckpoint checkpoint, Func<PulseImportCheckpoint, Task> save, bool upsert = false,
        int batchSize = 512, CancellationToken cancellationToken = default) where T : class =>
        Import(db, rows, upsert, checkpoint, save ?? throw new ArgumentNullException(nameof(save)), batchSize, cancellationToken);

    private static string CheckpointTable<T>(DbContext db) where T : class
    {
        if (db.Database.GetDbConnection() is not PulseConnection || db.Database.CurrentTransaction != null)
            throw new InvalidOperationException("Database-managed imports require an independent PulseDB connection");
        var type = db.Model.FindEntityType(typeof(T)) ?? throw new InvalidOperationException("Unknown entity");
        var ledger = Identifiers.Table("pulse_import_checkpoints", type.GetSchema());
        if (ledger == Identifiers.Table(type.GetTableName()!, type.GetSchema()))
            throw new InvalidOperationException("Cannot import into the checkpoint table");
        return ledger;
    }

    /// <summary>Provision once with a schema administrator in the target database.</summary>
    public static async Task EnsureImportCheckpointsAsync<T>(this DbContext db, CancellationToken token = default) where T : class
    {
        var ledger = CheckpointTable<T>(db);
        await db.Database.OpenConnectionAsync(token).ConfigureAwait(false);
        try
        {
            using var command = db.Database.GetDbConnection().CreateCommand();
            command.CommandText = $"CREATE TABLE IF NOT EXISTS {ledger} (id text primary key, payload text not null)";
            await command.ExecuteNonQueryAsync(token).ConfigureAwait(false);
        }
        finally { await db.Database.CloseConnectionAsync().ConfigureAwait(false); }
    }

    public static async Task<PulseImportCheckpoint> ReadImportCheckpointAsync<T>(this DbContext db, Guid importId,
        CancellationToken token = default) where T : class
    {
        if (importId == Guid.Empty) throw new ArgumentException("Expected a stable import identifier");
        var ledger = CheckpointTable<T>(db);
        await db.Database.OpenConnectionAsync(token).ConfigureAwait(false);
        try
        {
            using var command = db.Database.GetDbConnection().CreateCommand();
            command.CommandText = $"SELECT payload FROM {ledger} WHERE id=@id";
            command.Parameters.Add(new PulseParameter("id", importId.ToString("N")));
            var stored = await command.ExecuteScalarAsync(token).ConfigureAwait(false);
            if (stored == null) return new(importId);
            if (stored is not string payload || JsonSerializer.Deserialize<PulseImportCheckpoint>(payload) is not { } checkpoint ||
                checkpoint.ImportId != importId || checkpoint.PendingSequence != null || checkpoint.Rows <= 0)
                throw new InvalidOperationException("Invalid stored checkpoint");
            return checkpoint;
        }
        finally { await db.Database.CloseConnectionAsync().ConfigureAwait(false); }
    }

    /// <summary>Import from the beginning with a durable checkpoint in each batch transaction.</summary>
    public static async Task<PulseImportCheckpoint> ResumeBulkImportAsync<T>(this DbContext db, IAsyncEnumerable<T> rows,
        Guid importId, bool upsert = false, int batchSize = 512, CancellationToken cancellationToken = default) where T : class
    {
        var checkpoint = await db.ReadImportCheckpointAsync<T>(importId, cancellationToken).ConfigureAwait(false);
        return await Import(db, rows, upsert, checkpoint, null, batchSize, cancellationToken, CheckpointTable<T>(db))
            .ConfigureAwait(false);
    }

    /// <summary>Resume an immutable source at the next zero-based row. Change sourceVersion whenever the data or order changes.</summary>
    public static async Task<PulseImportCheckpoint> ResumeSeekableImportAsync<T>(this DbContext db, Guid importId,
        string sourceVersion, long totalRows, Func<long, CancellationToken, IAsyncEnumerable<T>> readFrom,
        bool upsert = false, int batchSize = 512, CancellationToken cancellationToken = default) where T : class
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourceVersion);
        ArgumentNullException.ThrowIfNull(readFrom);
        if (totalRows < 0) throw new ArgumentOutOfRangeException(nameof(totalRows));
        var checkpoint = await db.ReadImportCheckpointAsync<T>(importId, cancellationToken).ConfigureAwait(false);
        return await Import<T>(db, null, upsert, checkpoint, null, batchSize, cancellationToken, CheckpointTable<T>(db),
            readFrom, sourceVersion, totalRows).ConfigureAwait(false);
    }

    private static async Task<PulseImportCheckpoint> Import<T>(DbContext db, IAsyncEnumerable<T>? rows, bool upsert,
        PulseImportCheckpoint progress, Func<PulseImportCheckpoint, Task>? save, int batchSize, CancellationToken token, string? ledger = null,
        Func<long, CancellationToken, IAsyncEnumerable<T>>? readFrom = null, string? sourceVersion = null, long totalRows = 0) where T : class
    {
        ArgumentNullException.ThrowIfNull(progress);
        token.ThrowIfCancellationRequested();
        if (batchSize is < 1 or > 8192) throw new ArgumentOutOfRangeException(nameof(batchSize));
        if (progress.ImportId == Guid.Empty || progress.Rows < 0 || progress.Inserted < 0 || progress.Updated < 0 ||
            progress.Skipped < 0 || checked(progress.Inserted + progress.Updated + progress.Skipped) != progress.Rows ||
            (progress.Rows == 0) != (progress.Prefix == null) || (progress.PendingSequence == null) != (progress.PendingDigest == null))
            throw new ArgumentException("Invalid checkpoint");
        if (db.Database.GetDbConnection() is not PulseConnection connection || db.ChangeTracker.Entries().Any())
            throw new InvalidOperationException("Use an empty PulseDB context");
        var tx = db.Database.CurrentTransaction?.GetDbTransaction();
        if (save != null && tx != null) throw new InvalidOperationException("Recovery requires autocommit");
        var type = db.Model.FindEntityType(typeof(T)) ?? throw new InvalidOperationException("Unknown entity");
        var key = type.FindPrimaryKey() ?? throw new NotSupportedException("Expected a primary key");
        if (type.IsOwned() || type.BaseType != null || type.GetDerivedTypes().Any() || type.GetComplexProperties().Any() ||
            type.GetSkipNavigations().Any() || type.GetProperties().Any(p => p.IsShadowProperty() ||
            (p.ValueGenerated != ValueGenerated.Never && !Schema.Identity(p) && !Schema.RowVersion(p))))
            throw new NotSupportedException("Expected flat rows with explicit scalar properties");
        var fields = type.GetProperties().Where(p => !Schema.RowVersion(p)).ToArray();
        var table = Identifiers.Table(type.GetTableName()!, type.GetSchema());
        var columns = fields.Select(p => Identifiers.Name(p.GetColumnName())).ToArray();
        var identity = key.Properties.SingleOrDefault(Schema.Identity);
        var batch = new List<object?[]>(batchSize);
        // Preserve byte-based batch boundaries for replay checkpoints from earlier versions.
        int budget = (4 << 20) - (readFrom == null ? 1024 : 2048) - JsonSerializer.SerializeToUtf8Bytes(columns).Length;
        int bytes = 0;
        long offset = 0;
        string? prefix = null;
        if (readFrom != null)
        {
            var binding = Convert.ToHexString(SHA256.HashData(JsonSerializer.SerializeToUtf8Bytes(
                new { sourceVersion, totalRows, table, columns, upsert, batchSize })));
            if (progress.Rows > totalRows || progress.Rows > 0 && progress.SourceBinding != binding)
                throw new InvalidOperationException("Seekable source or import settings changed");
            if (progress.Rows == totalRows && totalRows > 0) return progress;
            progress = progress with { SourceBinding = binding };
            offset = progress.Rows;
            prefix = progress.Prefix;
            rows = readFrom(offset, token);
        }
        else if (progress.SourceBinding != null) throw new InvalidOperationException("Expected a seekable source");
        ArgumentNullException.ThrowIfNull(rows);
        var point = tx != null && db.Database.AutoSavepointsEnabled ? "bulk_" + Guid.NewGuid().ToString("N") : null;
        await db.Database.OpenConnectionAsync(token).ConfigureAwait(false);
        try
        {
            if (point != null) await tx!.SaveAsync(point, token).ConfigureAwait(false);
            try
            {
                await foreach (var row in rows.WithCancellation(token).ConfigureAwait(false))
                {
                    token.ThrowIfCancellationRequested();
                    if (readFrom != null && batch.Count >= totalRows - offset)
                        throw new InvalidOperationException("Source exceeds declared length");
                    if (row == null || row.GetType() != typeof(T) ||
                        (identity != null && Equals(identity.GetGetter().GetClrValue(row), identity.Sentinel)))
                        throw new InvalidOperationException("Supply an explicit key for every import row");
                    foreach (var nav in type.GetNavigations())
                        if (nav.GetGetter().GetClrValue(row) is { } related &&
                            (!nav.IsCollection || ((System.Collections.IEnumerable)related).Cast<object>().Any()))
                            throw new InvalidOperationException("Supply scalar foreign keys only");
                    var values = new object?[fields.Length];
                    int remaining = budget;
                    for (int i = 0; i < fields.Length; i++)
                    {
                        var field = fields[i];
                        var value = field.GetGetter().GetClrValue(row);
                        values[i] = field.GetTypeMapping().Converter is { } converter ? converter.ConvertToProvider(value) : value;
                        if (values[i] is string s && (remaining -= s.Length) < 0)
                            throw new InvalidOperationException("Row exceeds batch budget");
                    }
                    int size = JsonSerializer.SerializeToUtf8Bytes(values).Length + 1;
                    if (size > budget) throw new InvalidOperationException("Row exceeds batch budget");
                    if (bytes + size > budget) await Flush().ConfigureAwait(false);
                    batch.Add(values);
                    bytes += size;
                    if (batch.Count == batchSize && (readFrom == null || batch.Count < totalRows - offset)) await Flush().ConfigureAwait(false);
                }
                if (readFrom != null && batch.Count != totalRows - offset)
                    throw new InvalidOperationException("Source ended before declared length");
                if (batch.Count > 0) await Flush().ConfigureAwait(false);
                if (offset != progress.Rows || progress.PendingSequence != null)
                    throw new InvalidOperationException("Source ended before checkpoint");
            }
            catch
            {
                if (point != null && connection.State == System.Data.ConnectionState.Open)
                {
                    await tx!.RollbackAsync(point, CancellationToken.None).ConfigureAwait(false);
                    await tx.ReleaseAsync(point, CancellationToken.None).ConfigureAwait(false);
                }
                throw;
            }
            if (point != null) await tx!.ReleaseAsync(point, CancellationToken.None).ConfigureAwait(false);
            return progress;
        }
        finally { await db.Database.CloseConnectionAsync().ConfigureAwait(false); }

        async Task Flush()
        {
            token.ThrowIfCancellationRequested();
            var data = batch.ToArray();
            long end = checked(offset + batch.Count);
            batch.Clear();
            bytes = 0;
            string? operation = null;
            if (save != null || ledger != null)
            {
                prefix = Convert.ToHexString(SHA256.HashData(JsonSerializer.SerializeToUtf8Bytes(
                    new { progress.ImportId, prefix, table, columns, upsert, batchSize, data })));
                if (offset < progress.Rows)
                {
                    if (end > progress.Rows || (end == progress.Rows && prefix != progress.Prefix))
                        throw new InvalidOperationException("Confirmed source prefix changed");
                    offset = end;
                    return;
                }
            }
            if (save != null)
            {
                if (progress.PendingSequence == null)
                {
                    var sequence = await connection.GetOperationSequenceAsync(token).ConfigureAwait(false);
                    progress = progress with { PendingSequence = sequence, PendingDigest = prefix };
                    await save(progress).ConfigureAwait(false);
                }
                if (progress.PendingDigest != prefix) throw new InvalidOperationException("Pending batch changed");
                operation = FormattableString.Invariant($"import-{progress.ImportId:N}-{offset}");
            }
            JsonElement result;
            if (ledger == null)
                result = await connection.ExecuteBulkAsync(table, columns, data, upsert, tx, operation,
                    progress.PendingSequence, token).ConfigureAwait(false);
            else
            {
                try
                {
                    result = await connection.ExecuteImportBatchAsync(table, columns, data, upsert, progress.ImportId,
                        progress.Rows == 0 ? null : JsonSerializer.Serialize(progress), prefix!, progress.SourceBinding, token)
                        .ConfigureAwait(false);
                }
                catch (PulseDB.Client.PulseException e) when (e.Code == "GUARD_FAILED")
                {
                    throw new DbUpdateConcurrencyException("Another writer advanced this import", e);
                }
            }
            long inserted = result.GetProperty("inserted").GetInt64();
            long updated = result.GetProperty("updated").GetInt64();
            long skipped = result.GetProperty("skipped").GetInt64();
            if (inserted + updated + skipped != data.Length) throw new DbUpdateException("Unexpected bulk counts");
            offset = end;
            progress = progress with { Rows = end, Prefix = prefix, PendingSequence = null, PendingDigest = null,
                Inserted = progress.Inserted + inserted, Updated = progress.Updated + updated, Skipped = progress.Skipped + skipped };
            if (save != null) await save(progress).ConfigureAwait(false);
        }
    }
}

using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;
using PulseDB.Data;
using System.Security.Cryptography;
using System.Text.Json;

namespace PulseDB.EntityFrameworkCore;

public sealed record PulseImportCheckpoint(Guid ImportId, long Rows = 0, long Inserted = 0, long Updated = 0,
    long Skipped = 0, string? Prefix = null, ulong? PendingSequence = null, string? PendingDigest = null);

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

    private static async Task<PulseImportCheckpoint> Import<T>(DbContext db, IAsyncEnumerable<T> rows, bool upsert,
        PulseImportCheckpoint progress, Func<PulseImportCheckpoint, Task>? save, int batchSize, CancellationToken token) where T : class
    {
        ArgumentNullException.ThrowIfNull(rows);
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
        int budget = (4 << 20) - 1024 - JsonSerializer.SerializeToUtf8Bytes(columns).Length;
        int bytes = 0;
        long offset = 0;
        string? prefix = null;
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
                    if (batch.Count == batchSize) await Flush().ConfigureAwait(false);
                }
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
            if (save != null)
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
                if (progress.PendingSequence == null)
                {
                    var sequence = await connection.GetOperationSequenceAsync(token).ConfigureAwait(false);
                    progress = progress with { PendingSequence = sequence, PendingDigest = prefix };
                    await save(progress).ConfigureAwait(false);
                }
                if (progress.PendingDigest != prefix) throw new InvalidOperationException("Pending batch changed");
                operation = FormattableString.Invariant($"import-{progress.ImportId:N}-{offset}");
            }
            var result = await connection.ExecuteBulkAsync(table, columns, data, upsert, tx, operation,
                progress.PendingSequence, token).ConfigureAwait(false);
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

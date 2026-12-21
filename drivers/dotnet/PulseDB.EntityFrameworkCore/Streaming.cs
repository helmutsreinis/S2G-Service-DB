using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;
using PulseDB.Data;
using System.Data.Common;
using System.Text.Json;

namespace PulseDB.EntityFrameworkCore;

/// <summary>Bounded native writes. Without an explicit transaction each batch commits independently.</summary>
public static class PulseStreamingExtensions
{
    public static Task<long> BulkInsertStreamAsync<T>(this DbContext db, IAsyncEnumerable<T> rows,
        int batchSize = 64, CancellationToken cancellationToken = default) where T : class =>
        Write(db, rows, true, batchSize, cancellationToken);

    public static Task<long> BulkUpdateNativeAsync<T>(this DbContext db, IAsyncEnumerable<T> rows,
        int batchSize = 64, CancellationToken cancellationToken = default) where T : class =>
        Write(db, rows, false, batchSize, cancellationToken);

    public static Task<long> BulkUpdateNativeAsync<T>(this DbContext db, IEnumerable<T> rows,
        int batchSize = 64, CancellationToken cancellationToken = default) where T : class =>
        Write(db, rows.ToAsyncEnumerable(), false, batchSize, cancellationToken);

    private static async Task<long> Write<T>(DbContext db, IAsyncEnumerable<T> rows, bool insert,
        int batchSize, CancellationToken token) where T : class
    {
        ArgumentNullException.ThrowIfNull(rows);
        if (batchSize is < 1 or > 64) throw new ArgumentOutOfRangeException(nameof(batchSize));
        token.ThrowIfCancellationRequested();
        if (db.Database.GetDbConnection() is not PulseConnection connection || db.ChangeTracker.Entries().Any())
            throw new InvalidOperationException("Use an empty PulseDB context for native writes");
        var type = db.Model.FindEntityType(typeof(T)) ?? throw new InvalidOperationException("Unknown entity");
        var key = type.FindPrimaryKey()?.Properties ?? throw new NotSupportedException("Expected a primary key");
        var fields = type.GetProperties().ToArray();
        if (type.IsOwned() || type.BaseType != null || type.GetDerivedTypes().Any() || type.GetComplexProperties().Any() ||
            type.GetSkipNavigations().Any() || fields.Any(p => p.IsShadowProperty() ||
            (p.ValueGenerated != ValueGenerated.Never && !Schema.Identity(p) && !Schema.RowVersion(p))))
            throw new NotSupportedException("Use flat rows with explicit scalar properties");
        var identity = fields.SingleOrDefault(Schema.Identity);
        var version = fields.SingleOrDefault(Schema.RowVersion);
        if ((insert && identity != null && identity.PropertyInfo?.SetMethod == null) ||
            (version != null && version.PropertyInfo?.SetMethod == null))
            throw new NotSupportedException("Generated values require writable properties");
        var table = Identifiers.Table(type.GetTableName()!, type.GetSchema());
        var names = fields.ToDictionary(p => p, p => Identifiers.Name(p.GetColumnName()));
        var keyColumns = string.Join(",", key.Select(p => names[p]));
        var guards = fields.Where(p => p.IsConcurrencyToken && !key.Contains(p)).ToArray();
        var writable = fields.Where(p => !Schema.RowVersion(p) && (insert || !key.Contains(p))).ToArray();
        if (!insert && (guards.Length > 32 || writable.Length == 0))
            throw new NotSupportedException("Expected mutable properties and at most 32 concurrency tokens");
        var transaction = db.Database.CurrentTransaction?.GetDbTransaction();
        var point = transaction != null && db.Database.AutoSavepointsEnabled ? "stream_" + Guid.NewGuid().ToString("N") : null;
        var batch = new List<(T Row, bool Generate, object Command)>(batchSize);
        const int budget = (4 << 20) - 1024;
        int bytes = 0;
        long count = 0;
        await db.Database.OpenConnectionAsync(token).ConfigureAwait(false);
        try
        {
            if (point != null) await transaction!.SaveAsync(point, token).ConfigureAwait(false);
            try
            {
                await foreach (var row in rows.WithCancellation(token).ConfigureAwait(false))
                {
                    token.ThrowIfCancellationRequested();
                    ArgumentNullException.ThrowIfNull(row);
                    if (row.GetType() != typeof(T)) throw new InvalidOperationException("Unexpected row type");
                    foreach (var nav in type.GetNavigations())
                        if (nav.GetGetter().GetClrValue(row) is { } value &&
                            (!nav.IsCollection || ((System.Collections.IEnumerable)value).Cast<object>().Any()))
                            throw new InvalidOperationException("Supply foreign keys without navigation objects");
                    int remaining = budget;
                    object? Read(IProperty p)
                    {
                        var v = p.GetGetter().GetClrValue(row);
                        var mapped = p.GetTypeMapping().Converter is { } c ? c.ConvertToProvider(v) : v;
                        if (mapped is string s && (remaining -= s.Length) < 0)
                            throw new InvalidOperationException("Single row exceeds native batch budget");
                        return mapped;
                    }
                    bool generate = identity != null && Equals(identity.GetGetter().GetClrValue(row), identity.Sentinel);
                    if (generate && !insert) throw new InvalidOperationException("Missing identity key");
                    var data = new Dictionary<string, object?>();
                    foreach (var field in writable)
                        if (!generate || field != identity) data.Add(names[field], Read(field));
                    var command = new Dictionary<string, object?> {
                        ["op"] = insert ? "insert" : "update", ["table"] = table, ["row"] = data
                    };
                    if (generate)
                    {
                        command["identity"] = names[identity!];
                        command["identity_type"] = identity!.ClrType == typeof(int) ? "int" : "bigint";
                    }
                    if (!insert)
                    {
                        var id = key.Select(Read).ToArray();
                        command["id"] = id.Length == 1 ? id[0] : id;
                        command["key_columns"] = keyColumns;
                        command["equals"] = guards.ToDictionary(p => names[p], Read);
                    }
                    if (version != null) command["returning"] = names[version];
                    int size = JsonSerializer.SerializeToUtf8Bytes(command).Length + 1;
                    if (size > budget) throw new InvalidOperationException("Single row exceeds native batch budget");
                    if (bytes + size > budget) await Flush().ConfigureAwait(false);
                    batch.Add((row, generate, command));
                    bytes += size;
                    if (batch.Count == batchSize) await Flush().ConfigureAwait(false);
                }
                if (batch.Count > 0) await Flush().ConfigureAwait(false);
            }
            catch
            {
                if (point != null && connection.State == System.Data.ConnectionState.Open)
                {
                    await transaction!.RollbackAsync(point, CancellationToken.None).ConfigureAwait(false);
                    await transaction.ReleaseAsync(point, CancellationToken.None).ConfigureAwait(false);
                }
                throw;
            }
            if (point != null) await transaction!.ReleaseAsync(point, CancellationToken.None).ConfigureAwait(false);
            return count;
        }
        finally { await db.Database.CloseConnectionAsync().ConfigureAwait(false); }

        async Task Flush()
        {
            JsonElement reply;
            try
            {
                reply = await connection.ExecuteVersionedBatchAsync(batch.Select(b => b.Command).ToArray(), transaction, token)
                    .ConfigureAwait(false);
            }
            catch (PulseDB.Client.PulseException e) when (e.Code == "GUARD_FAILED" && e.Step is int step)
            {
                throw new DbUpdateConcurrencyException($"Stale or missing row at zero-based input position {count + step}", e);
            }
            catch (DbException e) { throw new DbUpdateException($"Native batch starting at {count} failed", e); }
            if (reply.GetProperty("applied").GetInt32() != batch.Count)
                throw new DbUpdateException("Unexpected native write count");
            for (int i = 0; i < batch.Count; i++)
            {
                var item = batch[i];
                if (item.Generate)
                {
                    var id = reply.GetProperty("identities")[i];
                    identity!.PropertyInfo!.SetValue(item.Row, identity.ClrType == typeof(int) ? (object)id.GetInt32() : id.GetInt64());
                }
                if (version != null)
                {
                    long number = reply.GetProperty("versions")[i].GetInt64();
                    version.PropertyInfo!.SetValue(item.Row, version.GetTypeMapping().Converter?.ConvertFromProvider(number) ?? number);
                }
            }
            count += batch.Count;
            batch.Clear();
            bytes = 0;
        }
    }
}

using System.Security.Cryptography;
using System.Text.Encodings.Web;
using System.Text.Json;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;
using Microsoft.EntityFrameworkCore.Storage;

namespace PulseDB.EntityFrameworkCore;

// Maintain inline key mappings across Up operations in both EF and Studio.
internal sealed class MigrationSeries
{
    private readonly Dictionary<(string Table, string Label), string> foreign = new();
    private readonly Dictionary<(string Table, string Label), string?> unique = new();

    internal (string name, string[] statements) Append(string id, Migration migration) =>
        (Ledger.Label(id), Schema.Translate(migration.UpOperations, unique: unique, foreign: foreign));
}

// The engine serializes migrations, checks each DDL checksum and commits the
// history row in the same WAL transaction. Never maintain a second SQL ledger.
internal sealed class Ledger(IMigrationsAssembly assembly, IRelationalConnection connection, IDbContextOptions options) : IMigrator
{
    internal static string Label(string id)
    {
        if (id.Length > 97) throw new NotSupportedException("Migration ID exceeds 97 characters");
        return "ef_" + Identifiers.Name("_" + id)[1..];
    }

    private (string name, string[] statements)[] Plan(string? target)
    {
        var ids = assembly.Migrations.Keys.Order(StringComparer.Ordinal).ToList();
        if (target != null)
        {
            var id = assembly.FindMigrationId(target) ?? throw new InvalidOperationException("Unknown target migration");
            ids = ids.Take(ids.IndexOf(id) + 1).ToList();
        }
        var series = new MigrationSeries();
        return ids.Select(id => series.Append(id,
            assembly.CreateMigration(assembly.Migrations[id], "PulseDB.EntityFrameworkCore"))).ToArray();
    }

    // The engine hashes the compact JSON array of SQL strings. A positive
    // match on the append-only ledger avoids an extra command per version.
    // Different escaping or a changed migration falls back to native validation.
    private static readonly JsonSerializerOptions LedgerJson = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    private static bool Matches(JsonElement row, int version, string name, string[] statements)
    {
        if (!row.TryGetProperty("version", out var v) || !v.TryGetInt32(out var actual) || actual != version ||
            !row.TryGetProperty("name", out var n) || n.GetString() != name ||
            !row.TryGetProperty("checksum", out var checksum)) return false;
        var encoded = JsonSerializer.SerializeToUtf8Bytes(statements, LedgerJson);
        return checksum.GetString() == Convert.ToHexStringLower(SHA256.HashData(encoded));
    }

    public void Migrate(string? targetMigration = null) => MigrateAsync(targetMigration).GetAwaiter().GetResult();

    public async Task MigrateAsync(string? targetMigration = null, CancellationToken cancellationToken = default)
    {
        var plan = Plan(targetMigration);
        using var db = await Schema.Rent(connection, options, cancellationToken).ConfigureAwait(false);
        var rows = await db.ExecuteAsync("SHOW MIGRATIONS", null, cancellationToken).ConfigureAwait(false);
        if (rows.GetArrayLength() > plan.Length)
            throw new NotSupportedException("Store is ahead of target. Downgrades are unsupported");
        var history = rows.EnumerateArray();
        for (int i = 0; i < plan.Length; i++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var (name, statements) = plan[i];
            if (history.MoveNext() && Matches(history.Current, i + 1, name, statements)) continue;
            await db.CommandAsync(new { op = "migrate", version = i + 1, name, statements }, cancellationToken).ConfigureAwait(false);
        }
    }

    public string GenerateScript(string? fromMigration = null, string? toMigration = null,
        MigrationsSqlGenerationOptions options = MigrationsSqlGenerationOptions.Default)
        => throw new NotSupportedException("Apply migrations through the PulseDB ledger");
    public bool HasPendingModelChanges() => throw new NotSupportedException("Model snapshot comparison unavailable");
}

internal sealed class History(IMigrationsAssembly assembly, IRelationalConnection connection, IDbContextOptions options) : IHistoryRepository
{
    public IReadOnlyList<HistoryRow> GetAppliedMigrations() => GetAppliedMigrationsAsync().GetAwaiter().GetResult();
    public async Task<IReadOnlyList<HistoryRow>> GetAppliedMigrationsAsync(CancellationToken cancellationToken = default)
    {
        using var db = await Schema.Rent(connection, options, cancellationToken).ConfigureAwait(false);
        var result = await db.ExecuteAsync("SHOW MIGRATIONS", null, cancellationToken).ConfigureAwait(false);
        var known = assembly.Migrations.Keys.Order(StringComparer.Ordinal).ToList();
        var applied = new List<HistoryRow>();
        foreach (var row in result.EnumerateArray())
        {
            if (applied.Count >= known.Count || row.GetProperty("name").GetString() != Ledger.Label(known[applied.Count]))
                throw new InvalidOperationException("Store migration history differs from this assembly");
            applied.Add(new HistoryRow(known[applied.Count], "PulseDB"));
        }
        return applied;
    }

    public bool Exists() => true;
    public Task<bool> ExistsAsync(CancellationToken cancellationToken = default) => Task.FromResult(true);
    public LockReleaseBehavior LockReleaseBehavior => LockReleaseBehavior.Transaction;
    private static NotSupportedException Native() => new("History is managed by the native migration command");
    public void Create() => throw Native();
    public Task CreateAsync(CancellationToken cancellationToken = default) => throw Native();
    public IMigrationsDatabaseLock AcquireDatabaseLock() => throw Native();
    public Task<IMigrationsDatabaseLock> AcquireDatabaseLockAsync(CancellationToken cancellationToken = default) => throw Native();
    public string GetCreateScript() => throw Native();
    public string GetCreateIfNotExistsScript() => throw Native();
    public string GetInsertScript(HistoryRow row) => throw Native();
    public string GetDeleteScript(string migrationId) => throw Native();
    public string GetBeginIfNotExistsScript(string migrationId) => throw Native();
    public string GetBeginIfExistsScript(string migrationId) => throw Native();
    public string GetEndIfScript() => throw Native();
}

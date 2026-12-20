using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Storage;
using Microsoft.EntityFrameworkCore.Migrations;
using Microsoft.EntityFrameworkCore.Migrations.Operations;
using System.Text.Json;

namespace PulseDB.EntityFrameworkCore;

public sealed record PulseSchemaJob(ulong Id, string State, uint Rounds, string? Error)
{
    public bool AutoResume { get; init; }
}

public static class SchemaJobs
{
    private static async Task<JsonElement> Send(DatabaseFacade database, object command, CancellationToken token)
    {
        using var session = await Schema.Rent(database.GetService<IRelationalConnection>(),
            database.GetService<IDbContextOptions>(), token).ConfigureAwait(false);
        return await session.CommandAsync(command, token).ConfigureAwait(false);
    }

    /// <summary>Check a unique tuple on a snapshot, or install it after checking concurrent writes.</summary>
    public static async Task<ulong> StartUniqueConstraintAsync(this DatabaseFacade database,
        string schema, string table, string name, IReadOnlyList<string> columns, bool validateOnly = false,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(columns);
        if (columns.Count is < 1 or > 32) throw new ArgumentOutOfRangeException(nameof(columns));
        var fields = columns.Select(Identifiers.Name).ToArray();
        if (fields.Distinct().Count() != fields.Length) throw new ArgumentException("Repeated column", nameof(columns));
        var sql = $"ALTER TABLE {Identifiers.Table(table, schema)} ADD CONSTRAINT {Identifiers.Name(name)} UNIQUE({string.Join(",", fields)})";
        var job = await Send(database, new { op = validateOnly ? "start_validation" : "start_alter", sql }, cancellationToken)
            .ConfigureAwait(false);
        return job.GetProperty("job").GetUInt64();
    }

    /// <summary>Check an FK on a snapshot or install it after reconciling parent and child writes.</summary>
    public static async Task<ulong> StartForeignKeyAsync(this DatabaseFacade database,
        string schema, string table, string name, IReadOnlyList<string> columns,
        string principalSchema, string principalTable, IReadOnlyList<string> principalColumns,
        bool validateOnly = false, ReferentialAction onDelete = ReferentialAction.Restrict,
        ReferentialAction onUpdate = ReferentialAction.Restrict, CancellationToken cancellationToken = default)
    {
        static string[] Names(IReadOnlyList<string> keys)
        {
            ArgumentNullException.ThrowIfNull(keys);
            if (keys.Count is < 1 or > 32) throw new ArgumentOutOfRangeException(nameof(keys));
            var names = keys.Select(Identifiers.Name).ToArray();
            if (names.Distinct().Count() != names.Length) throw new ArgumentException("Repeated key column");
            return names;
        }
        var fk = new AddForeignKeyOperation
        {
            Name = Identifiers.Name(name), Table = Identifiers.Name(table), Schema = Identifiers.Name(schema),
            Columns = Names(columns), PrincipalSchema = Identifiers.Name(principalSchema),
            PrincipalTable = Identifiers.Name(principalTable), PrincipalColumns = Names(principalColumns),
            OnDelete = onDelete, OnUpdate = onUpdate
        };
        if (fk.Columns.Length != fk.PrincipalColumns.Length) throw new ArgumentException("Key lengths differ");
        var sql = $"ALTER TABLE {Identifiers.Table(fk.Table, fk.Schema)} ADD CONSTRAINT {fk.Name} {Schema.ForeignKey(fk)}";
        var job = await Send(database, new { op = validateOnly ? "start_validation" : "start_alter", sql }, cancellationToken)
            .ConfigureAwait(false);
        return job.GetProperty("job").GetUInt64();
    }

    /// <summary>Validate a CHECK expression on a snapshot or install it after reconciling writes.</summary>
    public static async Task<ulong> StartCheckConstraintAsync(this DatabaseFacade database,
        string schema, string table, string name, string expression, bool validateOnly = false,
        CancellationToken cancellationToken = default)
    {
        var sql = $"ALTER TABLE {Identifiers.Table(table, schema)} ADD {Schema.CheckClause(name, expression)}";
        var job = await Send(database, new { op = validateOnly ? "start_validation" : "start_alter", sql }, cancellationToken)
            .ConfigureAwait(false);
        return job.GetProperty("job").GetUInt64();
    }

    /// <summary>Request cancellation. A job that has already committed remains applied.</summary>
    public static async Task<bool> CancelSchemaJobAsync(this DatabaseFacade database, ulong id,
        CancellationToken cancellationToken = default)
        => (await Send(database, new { op = "cancel_schema", job = id }, cancellationToken)
            .ConfigureAwait(false)).GetProperty("cancelled").GetBoolean();

    /// <summary>Install a version column and return its durable job ID. Old rows read as zero until stamped.</summary>
    public static async Task<ulong> StartVersionBackfillAsync(this DatabaseFacade database,
        string schema, string table, string column, int batchSize = 128, int? maxBatches = null,
        CancellationToken cancellationToken = default)
    {
        if (batchSize is < 1 or > 512) throw new ArgumentOutOfRangeException(nameof(batchSize));
        if (maxBatches is <= 0) throw new ArgumentOutOfRangeException(nameof(maxBatches));
        var sql = $"ALTER TABLE {Identifiers.Table(table, schema)} ADD COLUMN IF NOT EXISTS {Identifiers.Name(column)} BIGINT GENERATED ALWAYS AS ROWVERSION";
        object command = maxBatches is int count
            ? new { op = "start_alter", sql, online = true, batch_size = batchSize, max_batches = count }
            : new { op = "start_alter", sql, online = true, batch_size = batchSize };
        var result = await Send(database, command, cancellationToken).ConfigureAwait(false);
        return result.GetProperty("job").GetUInt64();
    }

    public static async Task<PulseSchemaJob> GetSchemaJobAsync(this DatabaseFacade database, ulong id,
        CancellationToken cancellationToken = default)
    {
        var result = await Send(database, new { op = "schema_job", job = id }, cancellationToken).ConfigureAwait(false);
        return new(id, result.GetProperty("state").GetString()!, result.GetProperty("catch_up_rounds").GetUInt32(),
            result.GetProperty("error").GetString())
        {
            AutoResume = result.TryGetProperty("auto_resume", out var enabled) && enabled.GetBoolean()
        };
    }

    public static async Task ResumeSchemaJobAsync(this DatabaseFacade database, ulong id,
        CancellationToken cancellationToken = default)
        => await Send(database, new { op = "resume_job", job = id }, cancellationToken).ConfigureAwait(false);
}

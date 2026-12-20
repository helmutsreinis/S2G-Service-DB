using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Storage;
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

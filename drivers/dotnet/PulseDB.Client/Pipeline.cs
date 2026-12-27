using System.Text.Json;

namespace PulseDB.Client;

/// <summary>One independently committed member of a write pipeline.</summary>
public sealed class PulseWrite
{
    internal object Command { get; }
    private PulseWrite(object command) => Command = command;

    public static PulseWrite Sql(string sql, object? parameters = null, string? operationId = null) =>
        new(operationId is null ? new { op = "sql", sql, @params = parameters } :
            (object)new { op = "sql", sql, @params = parameters, operation_id = operationId });

    public static PulseWrite Increment(string table, object id, string column, long amount = 1, string? operationId = null) =>
        new(operationId is null ? new { op = "increment", table, id, column, amount } :
            (object)new { op = "increment", table, id, column, amount, operation_id = operationId });

    public static PulseWrite Atomic(IReadOnlyList<object> commands, string? operationId = null) =>
        new(operationId is null ? new { op = "atomic", commands } :
            (object)new { op = "atomic", commands, operation_id = operationId });
}

public sealed record PulseWriteResult(JsonElement? Value, string? Error)
{
    public bool Succeeded => Error is null;
    public bool OutcomeUnknown => Error == "UNKNOWN";
}

public static class PulsePipeline
{
    /// <summary>Send one ready batch. Inspect each outcome, including failures between successes.</summary>
    public static async Task<PulseWriteResult[]> WritePipelineAsync(this PulseClient client,
        IReadOnlyList<PulseWrite> writes, CancellationToken token = default)
    {
        if (writes.Count is < 1 or > 32) throw new ArgumentOutOfRangeException(nameof(writes));
        if (client.InTransaction) throw new InvalidOperationException("Pipelines require autocommit");
        var commands = writes.Select(w => w.Command).ToArray();
        var reply = await client.CommandAsync(new { op = "write_pipeline", commands }, token).ConfigureAwait(false);
        static PulseException Unknown() => new("UNKNOWN", "Invalid pipeline response. Reconcile before retrying.");
        if (reply.ValueKind != JsonValueKind.Array || reply.GetArrayLength() != commands.Length)
            throw Unknown();
        var results = new PulseWriteResult[commands.Length];
        int i = 0;
        foreach (var item in reply.EnumerateArray())
        {
            if (item.ValueKind != JsonValueKind.Object || item.GetPropertyCount() != 1) throw Unknown();
            if (item.TryGetProperty("ok", out var value)) results[i++] = new(value, null);
            else if (item.TryGetProperty("error", out var error) && error.ValueKind == JsonValueKind.String)
                results[i++] = new(null, error.GetString());
            else throw Unknown();
        }
        return results;
    }

    public static async Task<PulseWriteResult[]> WritePipelineAsync(this PulsePool pool,
        IReadOnlyList<PulseWrite> writes, CancellationToken token = default)
    {
        using var client = await pool.RentAsync(token).ConfigureAwait(false);
        return await client.WritePipelineAsync(writes, token).ConfigureAwait(false);
    }
}

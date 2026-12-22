using System.Data;
using System.Data.Common;
using System.Diagnostics.CodeAnalysis;
using PulseDB.Client;

namespace PulseDB.Data;

public sealed class PulseFactory : DbProviderFactory
{
    public static readonly PulseFactory Instance = new();
    private PulseFactory() { }
    public override DbConnection CreateConnection() => new PulseConnection();
    public override DbCommand CreateCommand() => new PulseCommand();
    public override DbParameter CreateParameter() => new PulseParameter();
    public override DbConnectionStringBuilder CreateConnectionStringBuilder() => new();
}

public sealed class PulseConnection : DbConnection
{
    private readonly PulsePool? pool;
    private readonly PulseOptions? options;
    private DbConnectionStringBuilder settings = new();
    private PulseClient? lease;
    private bool opened;
    internal PulseTransaction? Transaction;
    internal PulseClient Client => lease is { IsOpen: true } ? lease : throw new InvalidOperationException("Connection is not open");

    public PulseConnection() { }
    public PulseConnection(string connectionString) => ConnectionString = connectionString;
    public PulseConnection(PulseOptions options) => this.options = options;
    public PulseConnection(PulsePool pool) => this.pool = pool;
    protected override DbProviderFactory DbProviderFactory => PulseFactory.Instance;
    public override string Database => string.Empty;
    public override string ServerVersion => "1";
    public override string DataSource => "127.0.0.1:" + (options?.Port.ToString() ?? pool?.Port.ToString() ?? Get("Port"));
    public override ConnectionState State => lease == null ? ConnectionState.Closed : lease.IsOpen ? ConnectionState.Open : ConnectionState.Broken;
    private string Get(string key) => settings.TryGetValue(key, out var value) ? value.ToString()! : string.Empty;

    [AllowNull]
    public override string ConnectionString
    {
        get
        {
            if (!opened || !settings.ContainsKey("Password")) return settings.ConnectionString;
            var copy = new DbConnectionStringBuilder { ConnectionString = settings.ConnectionString };
            copy.Remove("Password");
            return copy.ConnectionString;
        }
        set
        {
            if (lease != null || pool != null || options != null) throw new InvalidOperationException("Configuration is fixed");
            var parsed = new DbConnectionStringBuilder { ConnectionString = value ?? "" };
            foreach (string k in parsed.Keys)
                if (k.ToLowerInvariant() is not ("port" or "user" or "password" or "certificate" or "timeout"))
                    throw new ArgumentException("Unsupported connection option");
            settings = parsed;
            opened = false;
        }
    }

    public override void Open() => OpenAsync().GetAwaiter().GetResult();
    public override async Task OpenAsync(CancellationToken cancellationToken)
    {
        if (lease != null) throw new InvalidOperationException("Connection already opened");
        var cfg = options;
        if (pool == null && cfg == null)
            cfg = new PulseOptions(int.Parse(Get("Port")), Get("User"), Get("Password"), File.ReadAllBytes(Get("Certificate")),
                Get("Timeout") == "" ? null : TimeSpan.FromSeconds(int.Parse(Get("Timeout"))));
        lease = pool != null ? await pool.RentAsync(cancellationToken).ConfigureAwait(false)
            : await PulseClient.ConnectAsync(cfg!, cancellationToken).ConfigureAwait(false);
        opened = true;
        OnStateChange(new(ConnectionState.Closed, ConnectionState.Open));
    }

    /// <summary>Execute a single atomic set of bound inserts, guarded updates and guarded deletes.</summary>
    public Task<System.Text.Json.JsonElement> ExecuteVersionedBatchAsync(object[] commands, CancellationToken token = default)
        => ExecuteVersionedBatchAsync(commands, null, token);

    public Task<System.Text.Json.JsonElement> ExecuteVersionedBatchAsync(object[] commands, DbTransaction? transaction, CancellationToken token)
    {
        if (transaction != Transaction) throw new InvalidOperationException("Expected the current transaction");
        if (commands.Length is < 1 or > 64) throw new ArgumentOutOfRangeException(nameof(commands));
        return Client.CommandAsync(new { op = "atomic", versions = true, commands }, token);
    }

    public async Task<ulong> GetOperationSequenceAsync(CancellationToken token = default)
    {
        if (Transaction != null) throw new InvalidOperationException("Receipts require autocommit");
        return (await Client.CommandAsync(new { op = "operation_window" }, token).ConfigureAwait(false))
            .GetProperty("seq").GetUInt64();
    }

    public Task<System.Text.Json.JsonElement> ExecuteBulkAsync(string table, string[] columns, object?[][] rows,
        bool upsert, DbTransaction? transaction, string? operationId, ulong? sequence, CancellationToken token)
    {
        if (transaction != Transaction || (operationId == null) != (sequence == null) ||
            (operationId != null && transaction != null))
            throw new InvalidOperationException("Assign the active transaction or an autocommit receipt");
        return Client.CommandAsync(operationId == null ? new { op = "bulk_insert", table, columns, rows, upsert } :
            (object)new { op = "bulk_insert", table, columns, rows, upsert, operation_id = operationId, operation_seq = sequence }, token);
    }

    public Task<System.Text.Json.JsonElement> ExecuteImportBatchAsync(string table, string[] columns, object?[][] rows,
        bool upsert, Guid importId, string? prior, string prefix, string? binding, CancellationToken token)
    {
        if (Transaction != null) throw new InvalidOperationException("Import batches require autocommit");
        return Client.CommandAsync(new { op = "import_batch", table, columns, rows, upsert,
            import_id = importId, prior, prefix, binding }, token);
    }

    public override void Close()
    {
        var before = State;
        if (lease == null) return;
        Transaction?.Detach();
        lease.Dispose();
        lease = null;
        OnStateChange(new(before, ConnectionState.Closed));
    }
    protected override void Dispose(bool disposing) { if (disposing) Close(); base.Dispose(disposing); }
    public override void ChangeDatabase(string databaseName) => throw new NotSupportedException("Use qualified table names");
    protected override DbCommand CreateDbCommand() => new PulseCommand { Connection = this };
    protected override DbTransaction BeginDbTransaction(IsolationLevel isolationLevel) =>
        BeginDbTransactionAsync(isolationLevel, default).AsTask().GetAwaiter().GetResult();
    protected override async ValueTask<DbTransaction> BeginDbTransactionAsync(IsolationLevel isolationLevel, CancellationToken token)
    {
        if (isolationLevel is not (IsolationLevel.Unspecified or IsolationLevel.Snapshot)) throw new NotSupportedException("Snapshot isolation only");
        if (Transaction != null) throw new InvalidOperationException("Transaction already open");
        await Client.BeginAsync(token).ConfigureAwait(false);
        return Transaction = new PulseTransaction(this);
    }
}

public sealed class PulseTransaction : DbTransaction
{
    private PulseConnection? owner;
    internal PulseTransaction(PulseConnection connection) => owner = connection;
    public override IsolationLevel IsolationLevel => IsolationLevel.Snapshot;
    protected override DbConnection? DbConnection => owner;
    internal void Detach()
    {
        if (owner != null) owner.Transaction = null;
        owner = null;
    }
    public override bool SupportsSavepoints => true;
    public override void Save(string savepointName) => SaveAsync(savepointName).GetAwaiter().GetResult();
    public override void Rollback(string savepointName) => RollbackAsync(savepointName).GetAwaiter().GetResult();
    public override void Release(string savepointName) => ReleaseAsync(savepointName).GetAwaiter().GetResult();
    public override Task SaveAsync(string savepointName, CancellationToken cancellationToken = default) =>
        Point("savepoint", savepointName, cancellationToken);
    public override Task RollbackAsync(string savepointName, CancellationToken cancellationToken = default) =>
        Point("rollback_to", savepointName, cancellationToken);
    public override Task ReleaseAsync(string savepointName, CancellationToken cancellationToken = default) =>
        Point("release_savepoint", savepointName, cancellationToken);

    private Task Point(string op, string name, CancellationToken token)
    {
        if (string.IsNullOrEmpty(name) || name.Length > 100 || name.Any(c => !char.IsAsciiLetterOrDigit(c) && c != '_'))
            throw new ArgumentException("Expected a simple savepoint name", nameof(name));
        var connection = owner ?? throw new InvalidOperationException("Transaction finished");
        return connection.Client.CommandAsync(new { op, name }, token);
    }

    public override void Commit() => CommitAsync().GetAwaiter().GetResult();
    public override void Rollback() => RollbackAsync().GetAwaiter().GetResult();
    public override Task CommitAsync(CancellationToken token = default) => Finish(true, token);
    public override Task RollbackAsync(CancellationToken token = default) => Finish(false, token);
    private async Task Finish(bool commit, CancellationToken token)
    {
        var connection = owner ?? throw new InvalidOperationException("Transaction finished");
        try
        {
            if (commit) await connection.Client.CommitAsync(token).ConfigureAwait(false);
            else await connection.Client.RollbackAsync(token).ConfigureAwait(false);
        }
        finally { if (connection.State != ConnectionState.Open || !connection.Client.InTransaction) Detach(); }
    }
    protected override void Dispose(bool disposing)
    {
        if (disposing && owner != null)
        {
            if (owner.State == ConnectionState.Open) Rollback();
            else Detach();
        }
        base.Dispose(disposing);
    }
}

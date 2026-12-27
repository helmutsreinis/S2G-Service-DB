using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Migrations;
using Microsoft.EntityFrameworkCore.Diagnostics;
using Microsoft.EntityFrameworkCore.Metadata.Conventions.Infrastructure;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.Storage;
using Microsoft.EntityFrameworkCore.Update;
using Microsoft.Extensions.DependencyInjection;
using PulseDB.Client;
using PulseDB.Data;
using System.Data;
using System.Data.Common;
using System.Buffers.Binary;
using Microsoft.EntityFrameworkCore.Storage.ValueConversion;

namespace PulseDB.EntityFrameworkCore;

public static class PulseExtensions
{
    public static DbContextOptionsBuilder UsePulseDB(this DbContextOptionsBuilder options, PulsePool pool)
    {
        ArgumentNullException.ThrowIfNull(pool);
        ((IDbContextOptionsBuilderInfrastructure)options).AddOrUpdateExtension(new PulseExtension(pool));
        return options;
    }

    public static DbContextOptionsBuilder<T> UsePulseDB<T>(this DbContextOptionsBuilder<T> options, PulsePool pool) where T : DbContext
    {
        UsePulseDB((DbContextOptionsBuilder)options, pool);
        return options;
    }
}

internal sealed class PulseExtension : RelationalOptionsExtension
{
    internal PulsePool Pool { get; }
    public PulseExtension(PulsePool pool) => Pool = pool;
    private PulseExtension(PulseExtension other) : base(other) => Pool = other.Pool;
    protected override RelationalOptionsExtension Clone() => new PulseExtension(this);
    public override DbContextOptionsExtensionInfo Info => new ProviderInfo(this);
    private sealed class ProviderInfo(PulseExtension extension) : RelationalExtensionInfo(extension)
    {
        public override void PopulateDebugInfo(IDictionary<string, string> debugInfo) => debugInfo["PulseDB"] = "1";
    }

    public override void ApplyServices(IServiceCollection services)
        => new EntityFrameworkRelationalServicesBuilder(services)
            .TryAdd<LoggingDefinitions, Logging>()
            .TryAdd<IProviderConventionSetBuilder, Conventions>()
            .TryAdd<IMigrator, Ledger>()
            .TryAdd<IHistoryRepository, History>()
            .TryAdd<IRelationalDatabaseCreator, Creator>()
            .TryAdd<IDatabaseProvider, DatabaseProvider<PulseExtension>>()
            .TryAdd<IRelationalConnection, Connection>()
            .TryAdd<IRelationalTransactionFactory, TransactionFactory>()
            .TryAdd<IRelationalTypeMappingSource, Mappings>()
            .AddPulseFixup()
            .TryAdd<IQueryContextFactory, PulseQueryFactory>()
            .TryAdd<IShapedQueryCompilingExpressionVisitorFactory, ShaperFactory>()
            .TryAdd<IQuerySqlGeneratorFactory, GeneratorFactory>()
            .TryAdd<IAggregateMethodCallTranslatorProvider, AggregateProvider>()
            .TryAdd<ISqlGenerationHelper, Identifiers>()
            .TryAdd<IUpdateSqlGenerator, Updates>()
            .TryAdd<IModificationCommandBatchFactory, Batches>()
            .TryAdd<IDatabase, PulseDatabase>()
            .TryAddCoreServices();
}

internal sealed class Connection(RelationalConnectionDependencies dependencies) : RelationalConnection(dependencies)
{
    protected override DbConnection CreateDbConnection() =>
        new PulseConnection(Dependencies.ContextOptions.FindExtension<PulseExtension>()!.Pool);
}

internal sealed class TransactionFactory(RelationalTransactionFactoryDependencies dependencies)
    : RelationalTransactionFactory(dependencies)
{
    public override RelationalTransaction Create(IRelationalConnection connection, DbTransaction transaction,
        Guid transactionId, IDiagnosticsLogger<DbLoggerCategory.Database.Transaction> logger, bool transactionOwned)
        => new PulseRelationalTransaction(connection, transaction, transactionId, logger, transactionOwned, Dependencies.SqlGenerationHelper);
}

internal sealed class PulseRelationalTransaction(IRelationalConnection connection, DbTransaction transaction,
    Guid id, IDiagnosticsLogger<DbLoggerCategory.Database.Transaction> logger, bool owned, ISqlGenerationHelper sql)
    : RelationalTransaction(connection, transaction, id, logger, owned, sql)
{
    private DbTransaction Native => this.GetDbTransaction();
    public override bool SupportsSavepoints => Native.SupportsSavepoints;
    public override void CreateSavepoint(string name) => Native.Save(name);
    public override void RollbackToSavepoint(string name) => Native.Rollback(name);
    public override void ReleaseSavepoint(string name) => Native.Release(name);
    public override Task CreateSavepointAsync(string name, CancellationToken token = default) => Native.SaveAsync(name, token);
    public override Task RollbackToSavepointAsync(string name, CancellationToken token = default) => Native.RollbackAsync(name, token);
    public override Task ReleaseSavepointAsync(string name, CancellationToken token = default) => Native.ReleaseAsync(name, token);
}

internal sealed class Logging : RelationalLoggingDefinitions;
internal sealed class Conventions(ProviderConventionSetBuilderDependencies dependencies,
    RelationalConventionSetBuilderDependencies relational) : RelationalConventionSetBuilder(dependencies, relational);

internal sealed class Updates(UpdateSqlGeneratorDependencies dependencies) : UpdateSqlGenerator(dependencies);
internal sealed class Batches : IModificationCommandBatchFactory
{
    public ModificationCommandBatch Create() => throw new NotSupportedException("Use tracked SaveChanges");
}

internal sealed class Mappings(TypeMappingSourceDependencies dependencies, RelationalTypeMappingSourceDependencies relational)
    : RelationalTypeMappingSource(dependencies, relational)
{
    private static long Decode(byte[] value) => value.Length == sizeof(long)
        ? BinaryPrimitives.ReadInt64BigEndian(value) : throw new ArgumentException("Expected an eight-byte version");
    private static byte[] Encode(long value)
    {
        var bytes = new byte[sizeof(long)];
        BinaryPrimitives.WriteInt64BigEndian(bytes, value);
        return bytes;
    }
    private static readonly RelationalTypeMapping VersionMapping = (RelationalTypeMapping)
        new LongTypeMapping("bigint").WithComposedConverter(new ValueConverter<byte[], long>(v => Decode(v), v => Encode(v)));

    protected override RelationalTypeMapping? FindMapping(in RelationalTypeMappingInfo info)
        => info.ClrType switch
        {
            Type t when t == typeof(byte[]) && info.IsRowVersion == true => VersionMapping,
            Type t when t == typeof(int) => new IntTypeMapping("int"),
            Type t when t == typeof(long) => new LongTypeMapping("bigint"),
            Type t when t == typeof(bool) => new BoolTypeMapping("bool"),
            Type t when t == typeof(string) => new StringTypeMapping("text", DbType.String),
            Type t when t == typeof(double) => new DoubleTypeMapping("double"),
            Type t when t == typeof(decimal) => new DecimalTypeMapping("decimal", DbType.Decimal, info.Precision, info.Scale),
            _ => base.FindMapping(info)
        };
}

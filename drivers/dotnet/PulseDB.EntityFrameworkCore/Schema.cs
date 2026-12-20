using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Migrations;
using Microsoft.EntityFrameworkCore.Migrations.Operations;
using Microsoft.EntityFrameworkCore.Storage;
using PulseDB.Client;
using System.Data;
using System.Globalization;
using static PulseDB.EntityFrameworkCore.Identifiers;

namespace PulseDB.EntityFrameworkCore;

internal static class Schema
{
    internal static Task<PulseClient> Rent(IRelationalConnection connection, IDbContextOptions options, CancellationToken token)
    {
        if (connection.DbConnection.State != ConnectionState.Closed || connection.CurrentTransaction != null)
            throw new InvalidOperationException("Run schema operations on a closed context outside a transaction");
        return options.FindExtension<PulseExtension>()!.Pool.RentAsync(token);
    }

    private static string Fields(string[] names) => "(" + string.Join(",", names.Select(Name)) + ")";
    private static string Column(ColumnOperation c)
    {
        if (c.ComputedColumnSql != null || c.DefaultValueSql != null || c.Collation != null || c.IsRowVersion)
            throw new NotSupportedException($"Unsupported column options on {c.Name}");
        var type = c.ClrType switch
        {
            Type t when t == typeof(int) => "int",
            Type t when t == typeof(long) => "bigint",
            Type t when t == typeof(bool) => "bool",
            Type t when t == typeof(string) => c.MaxLength is int length ? $"varchar({length})" : "text",
            Type t when t == typeof(decimal) => $"decimal({c.Precision ?? 18},{c.Scale ?? 2})",
            _ => throw new NotSupportedException($"Unsupported column type {c.ClrType}")
        };
        var suffix = c.DefaultValue switch
        {
            null => "",
            bool b => b ? " DEFAULT true" : " DEFAULT false",
            string s => " DEFAULT '" + s.Replace("'", "''") + "'",
            int or long or decimal => " DEFAULT " + Convert.ToString(c.DefaultValue, CultureInfo.InvariantCulture),
            _ => throw new NotSupportedException("Unsupported default")
        };
        return Name(c.Name) + " " + type + (c.IsNullable ? "" : " NOT NULL") + suffix;
    }

    private static string ForeignKey(AddForeignKeyOperation fk)
    {
        var delete = fk.OnDelete switch
        {
            ReferentialAction.Cascade => "CASCADE",
            ReferentialAction.SetNull => "SET NULL",
            ReferentialAction.NoAction or ReferentialAction.Restrict => "RESTRICT",
            _ => throw new NotSupportedException("Unsupported delete behavior")
        };
        if (fk.OnUpdate is not (ReferentialAction.NoAction or ReferentialAction.Restrict or ReferentialAction.Cascade))
            throw new NotSupportedException("Unsupported update behavior");
        return $"FOREIGN KEY{Fields(fk.Columns)} REFERENCES {Table(fk.PrincipalTable, fk.PrincipalSchema ?? fk.Schema)}" +
            Fields(fk.PrincipalColumns ?? throw new NotSupportedException("Specify referenced columns")) +
            " ON DELETE " + delete + (fk.OnUpdate == ReferentialAction.Cascade ? " ON UPDATE CASCADE" : "");
    }

    internal static string[] Translate(IReadOnlyList<MigrationOperation> operations, bool ensure = false)
    {
        var sql = new List<string>();
        var guard = ensure ? "IF NOT EXISTS " : "";
        foreach (var op in operations)
        {
            sql.Add(op switch
            {
                EnsureSchemaOperation db => "CREATE DATABASE IF NOT EXISTS " + Name(db.Name),
                CreateTableOperation t when t.PrimaryKey != null && t.CheckConstraints.Count == 0 =>
                    $"CREATE TABLE {guard}{Table(t.Name, t.Schema)} (" + string.Join(",",
                        t.Columns.Select(Column).Append("PRIMARY KEY" + Fields(t.PrimaryKey.Columns))
                        .Concat(t.UniqueConstraints.Select(u => "UNIQUE" + Fields(u.Columns)))
                        .Concat(t.ForeignKeys.Select(ForeignKey))) + ")",
                CreateIndexOperation i when !i.IsUnique && i.Filter == null && i.IsDescending == null =>
                    $"CREATE INDEX {guard}{Name(i.Name)} ON {Table(i.Table, i.Schema)}{Fields(i.Columns)}",
                AddColumnOperation c => $"ALTER TABLE {Table(c.Table, c.Schema)} ADD COLUMN {Column(c)}",
                RenameColumnOperation c => $"ALTER TABLE {Table(c.Table, c.Schema)} RENAME COLUMN {Name(c.Name)} TO {Name(c.NewName)}",
                DropColumnOperation c => $"ALTER TABLE {Table(c.Table, c.Schema)} DROP COLUMN {Name(c.Name)}",
                DropIndexOperation i => $"DROP INDEX {Name(i.Name)} ON {Table(i.Table!, i.Schema)}",
                DropTableOperation t => $"DROP TABLE {Table(t.Name, t.Schema)}",
                _ => throw new NotSupportedException($"Unsupported PulseDB migration operation {op.GetType().Name}")
            });
        }
        return sql.ToArray();
    }
}

internal sealed class Creator(RelationalDatabaseCreatorDependencies dependencies, IDesignTimeModel design)
    : RelationalDatabaseCreator(dependencies)
{
    private string[] Plan()
    {
        var model = design.Model;
        if (model.GetEntityTypes().SelectMany(t => t.GetProperties()).Any(p => p.ValueGenerated != ValueGenerated.Never))
            throw new NotSupportedException("Use ValueGeneratedNever and supply explicit keys");
        return Schema.Translate(Dependencies.ModelDiffer.GetDifferences(null, model.GetRelationalModel()), true);
    }
    public override string GenerateCreateScript() => string.Join(";\n", Plan()) + ";";
    public override bool EnsureCreated() => EnsureCreatedAsync().GetAwaiter().GetResult();
    public override async Task<bool> EnsureCreatedAsync(CancellationToken cancellationToken = default)
    {
        var plan = Plan();
        using var db = await Schema.Rent(Dependencies.Connection, Dependencies.ContextOptions, cancellationToken).ConfigureAwait(false);
        await db.BeginAsync(cancellationToken).ConfigureAwait(false);
        bool changed = false;
        foreach (var sql in plan)
            changed |= (await db.ExecuteAsync(sql, null, cancellationToken).ConfigureAwait(false)).GetBoolean();
        await db.CommitAsync(cancellationToken).ConfigureAwait(false);
        return changed;
    }
    public override void CreateTables() => EnsureCreated();
    public override Task CreateTablesAsync(CancellationToken cancellationToken = default) => EnsureCreatedAsync(cancellationToken);
    public override bool Exists() => throw new NotSupportedException("Use EnsureCreated");
    public override bool HasTables() => throw new NotSupportedException("Use EnsureCreated");
    public override void Create() => EnsureCreated();
    public override void Delete() => throw new NotSupportedException("Use explicit PulseDB DDL");
}

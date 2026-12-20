using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;
using Microsoft.EntityFrameworkCore.Update;
using PulseDB.Data;
using System.Data.Common;

namespace PulseDB.EntityFrameworkCore;

internal sealed class PulseDatabase(DatabaseDependencies dependencies, IRelationalConnection connection, IUpdateAdapterFactory adapters) : Database(dependencies)
{
    public override int SaveChanges(IList<IUpdateEntry> entries) =>
        SaveChangesAsync(entries).GetAwaiter().GetResult();

    public override async Task<int> SaveChangesAsync(IList<IUpdateEntry> entries, CancellationToken cancellationToken = default)
    {
        var ordered = Ordered(entries).ToArray();
        bool guarded = ordered.Any(e => e.EntityState != EntityState.Added && e.EntityType.GetProperties().Any(p => p.IsConcurrencyToken));
        await connection.OpenAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            bool native = ordered.Length is >= 1 and <= 64 && connection.CurrentTransaction == null &&
                connection.Context.Database.AutoTransactionBehavior == AutoTransactionBehavior.WhenNeeded &&
                ordered.All(CanGroup);
            if (native && ordered.Length > 1)
            {
                var commands = ordered.Select(BatchCommand).ToArray();
                try
                {
                    var result = await ((PulseConnection)connection.DbConnection)
                        .ExecuteVersionedBatchAsync(commands, cancellationToken).ConfigureAwait(false);
                    var versions = result.GetProperty("versions");
                    if (versions.GetArrayLength() != ordered.Length || result.GetProperty("applied").GetInt32() != ordered.Length)
                        throw new DbUpdateException("Unexpected committed batch reply");
                    for (int i = 0; i < ordered.Length; i++)
                        if (ordered[i].EntityType.GetProperties().SingleOrDefault(Schema.RowVersion) is { } property)
                            SetVersion(ordered[i], property, versions[i].GetInt64());
                    return ordered.Length;
                }
                catch (PulseDB.Client.PulseException e) when (e.RejectedBeforeSend && e.Code == "FRAME_LIMIT")
                {
                    // Nothing reached the server. Keep one transaction for the entire save.
                    native = false;
                }
            }
            await using var owned = !native && connection.CurrentTransaction == null
                ? await connection.BeginTransactionAsync(cancellationToken).ConfigureAwait(false) : null;
            foreach (var entry in ordered)
            {
                // Earlier identity values must propagate before binding dependents.
                using var command = (PulseCommand)connection.DbConnection.CreateCommand();
                var generated = Bind(command, entry);
                command.Transaction = connection.CurrentTransaction?.GetDbTransaction();
                var version = entry.EntityState == EntityState.Deleted ? null :
                    entry.EntityType.GetProperties().SingleOrDefault(Schema.RowVersion);
                if (version != null)
                {
                    command.CommandText += " RETURNING " + Identifiers.Name(version.GetColumnName());
                    var result = await command.ExecuteReturningAsync(cancellationToken).ConfigureAwait(false);
                    if (result.Affected == 0)
                        throw new DbUpdateConcurrencyException("The row was removed or its version changed", new[] { entry });
                    if (result.Affected != 1 || result.Version is not long value)
                        throw new DbUpdateException("Expected a single generated version");
                    if (generated != null) SetIdentity(entry, generated, result.Id);
                    SetVersion(entry, version, value);
                }
                else if (generated != null)
                {
                    var id = await command.ExecuteInsertAsync(cancellationToken).ConfigureAwait(false);
                    SetIdentity(entry, generated, id);
                }
                else if (await command.ExecuteNonQueryAsync(cancellationToken).ConfigureAwait(false) < 1)
                    throw new DbUpdateConcurrencyException("The row was removed or its original concurrency token changed", new[] { entry });
            }
            if (owned != null) await owned.CommitAsync(cancellationToken).ConfigureAwait(false);
            return entries.Count;
        }
        catch (PulseDB.Client.PulseException error) when (error.Code == "GUARD_FAILED" &&
            error.Step is int step && (uint)step < ordered.Length)
        {
            throw new DbUpdateConcurrencyException("A batch row was removed or its original token changed", error, new[] { ordered[step] });
        }
        catch (PulseDB.Client.PulseException error) when (guarded && error.Code == "CONFLICT")
        {
            throw new DbUpdateConcurrencyException("Concurrent transaction conflict", error, ordered);
        }
        catch (DbException error)
        {
            throw new DbUpdateException("PulseDB write failed", error, ordered);
        }
        finally { await connection.CloseAsync().ConfigureAwait(false); }
    }

    private static bool CanGroup(IUpdateEntry entry)
    {
        if (entry.EntityState is not (EntityState.Added or EntityState.Modified)) return false;
        var properties = entry.EntityType.GetProperties();
        return properties.Count(p => p.IsConcurrencyToken) <= 32 &&
            properties.All(p => p.ValueGenerated == ValueGenerated.Never ||
                (Schema.RowVersion(p) && p.GetValueConverter() == null) ||
                (entry.EntityState == EntityState.Modified && Schema.Identity(p)));
    }

    private static void SetVersion(IUpdateEntry entry, IProperty property, long value) =>
        entry.SetStoreGeneratedValue(property, property.GetTypeMapping().Converter?.ConvertFromProvider(value) ?? value);

    private static object? ProviderValue(IUpdateEntry entry, IProperty p, bool original)
    {
        var value = original ? entry.GetOriginalValue(p) : entry.GetCurrentValue(p);
        return p.GetTypeMapping().Converter is { } converter ? converter.ConvertToProvider(value) : value;
    }

    private static IProperty[] Properties(IEntityType type)
    {
        var props = type.GetProperties().ToArray();
        if (type.BaseType != null || type.IsOwned() || type.GetComplexProperties().Any() ||
            props.Any(p => p.ValueGenerated != ValueGenerated.Never && !Schema.Identity(p) && !Schema.RowVersion(p)))
            throw new NotSupportedException("Use flat entities with explicit values or generated integer primary keys");
        return props;
    }

    private static object BatchCommand(IUpdateEntry entry)
    {
        var type = entry.EntityType;
        var properties = Properties(type);
        var key = type.FindPrimaryKey()!.Properties;
        var insert = entry.EntityState == EntityState.Added;
        static string Column(IProperty p) => Identifiers.Name(p.GetColumnName());
        var row = properties.Where(p => !Schema.RowVersion(p) && (insert || (!key.Contains(p) && entry.IsModified(p))))
            .ToDictionary(Column, p => ProviderValue(entry, p, false));
        if (!insert && row.Count == 0) throw new NotSupportedException("Expected modified scalar properties");
        var cmd = new Dictionary<string, object?>
        {
            ["op"] = insert ? "insert" : "update",
            ["table"] = Identifiers.Table(type.GetTableName()!, type.GetSchema()),
            ["row"] = row
        };
        if (properties.SingleOrDefault(Schema.RowVersion) is { } version) cmd["returning"] = Column(version);
        if (!insert)
        {
            var id = key.Select(p => ProviderValue(entry, p, true)).ToArray();
            cmd["id"] = id.Length == 1 ? id[0] : id;
            cmd["key_columns"] = string.Join(",", key.Select(Column));
            cmd["equals"] = properties.Where(p => p.IsConcurrencyToken && !key.Contains(p))
                .ToDictionary(Column, p => ProviderValue(entry, p, true));
        }
        return cmd;
    }

    private static void SetIdentity(IUpdateEntry entry, IProperty generated, System.Text.Json.JsonElement id)
    {
        object value = generated.ClrType == typeof(int) ? (object)id.GetInt32() : id.GetInt64();
        entry.SetStoreGeneratedValue(generated, value);
    }

    // Constraints are immediate. Parents precede inserts and follow deletes.
    private IEnumerable<IUpdateEntry> Ordered(IList<IUpdateEntry> entries)
    {
        if (entries.Count < 2) return entries;
        var adapter = adapters.Create();
        var pending = entries.ToDictionary(e => e, _ => 0);
        var successors = new Dictionary<IUpdateEntry, List<IUpdateEntry>>();
        void Before(IUpdateEntry? first, IUpdateEntry? second)
        {
            if (first == null || second == null || first == second ||
                !pending.ContainsKey(first) || !pending.ContainsKey(second)) return;
            if (!successors.TryGetValue(first, out var edges)) successors[first] = edges = [];
            edges.Add(second);
            pending[second]++;
        }
        foreach (var entry in entries)
        {
            foreach (var fk in entry.EntityType.GetForeignKeys())
            {
                if (entry.EntityState != EntityState.Deleted &&
                    adapter.FindPrincipal(entry, fk) is { EntityState: EntityState.Added } parent)
                    Before(parent, entry);
                if (entry.EntityState != EntityState.Added)
                {
                    var values = fk.Properties.Select(p => entry.GetOriginalValue(p)).ToArray();
                    if (!values.Contains(null) && adapter.TryGetEntry(fk.PrincipalKey, values) is { EntityState: EntityState.Deleted } old)
                        Before(entry, old);
                }
            }
        }
        var ready = new Queue<IUpdateEntry>(entries.Where(e => pending[e] == 0));
        var result = new List<IUpdateEntry>();
        while (ready.TryDequeue(out var next))
        {
            result.Add(next);
            if (successors.TryGetValue(next, out var edges))
                foreach (var edge in edges) if (--pending[edge] == 0) ready.Enqueue(edge);
        }
        if (result.Count != entries.Count) throw new NotSupportedException("Cyclic foreign key changes");
        return result;
    }

    private static IProperty? Bind(DbCommand command, IUpdateEntry entry)
    {
        var type = entry.EntityType;
        var table = Identifiers.Table(type.GetTableName()!, type.GetSchema());
        var props = Properties(type);
        var key = type.FindPrimaryKey()!.Properties;
        string Column(IProperty p) => Identifiers.Name(p.GetColumnName());
        string BindValue(IProperty p, bool original = false)
        {
            var name = "@v" + command.Parameters.Count;
            var value = ProviderValue(entry, p, original);
            command.Parameters.Add(new PulseParameter(name, value ?? DBNull.Value));
            return name;
        }

        if (entry.EntityState == EntityState.Added)
        {
            var identity = props.SingleOrDefault(p => Schema.Identity(p) && (entry.HasTemporaryValue(p) || entry.IsStoreGenerated(p)));
            props = props.Where(p => p != identity && !Schema.RowVersion(p)).ToArray();
            command.CommandText = props.Length == 0 ? $"INSERT INTO {table} DEFAULT VALUES" : $"INSERT INTO {table} ({string.Join(",", props.Select(Column))}) VALUES ({string.Join(",", props.Select(p => BindValue(p)))})";
            return identity;
        }
        var where = string.Join(" AND ", key.Select(p => Column(p) + "=" + BindValue(p, true)));
        var tokens = props.Where(p => p.IsConcurrencyToken && !key.Contains(p)).ToArray();
        if (tokens.Length > 0 || key.Count > 1)
        {
            table += " AS target";
            foreach (var token in tokens)
                where += " AND " + Column(token) + (entry.GetOriginalValue(token) == null ? " IS NULL" : "=" + BindValue(token, true));
        }
        if (entry.EntityState == EntityState.Deleted)
            command.CommandText = $"DELETE FROM {table} WHERE {where}";
        else
        {
            var modified = props.Where(p => !key.Contains(p) && !Schema.RowVersion(p) && entry.IsModified(p));
            var assignments = string.Join(",", modified.Select(p => Column(p) + "=" + BindValue(p)));
            if (assignments.Length == 0) throw new NotSupportedException("Expected modified scalar properties");
            command.CommandText = $"UPDATE {table} SET {assignments} WHERE {where}";
        }
        return null;
    }
}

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
            // A standalone INSERT or UPDATE without generated results can use
            // native group commit. Token predicates remain part of the UPDATE.
            bool singleWrite = ordered.Length == 1 &&
                ordered[0].EntityState is EntityState.Added or EntityState.Modified &&
                connection.CurrentTransaction == null &&
                connection.Context.Database.AutoTransactionBehavior == AutoTransactionBehavior.WhenNeeded &&
                ordered[0].EntityType.GetProperties().All(p => !Schema.RowVersion(p) &&
                    (p.ValueGenerated == ValueGenerated.Never ||
                     (ordered[0].EntityState == EntityState.Modified && Schema.Identity(p))));
            await using var owned = !singleWrite && connection.CurrentTransaction == null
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
                    var mapped = version.GetTypeMapping().Converter?.ConvertFromProvider(value) ?? value;
                    entry.SetStoreGeneratedValue(version, mapped);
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
        var props = type.GetProperties().ToArray();
        if (type.BaseType != null || type.IsOwned() || type.GetComplexProperties().Any() ||
            props.Any(p => p.ValueGenerated != ValueGenerated.Never && !Schema.Identity(p) && !Schema.RowVersion(p)))
            throw new NotSupportedException("Use flat entities with explicit values or generated integer primary keys");
        var key = type.FindPrimaryKey()!.Properties;
        string Column(IProperty p) => Identifiers.Name(p.GetColumnName());
        string BindValue(IProperty p, bool original = false)
        {
            var name = "@v" + command.Parameters.Count;
            var value = original ? entry.GetOriginalValue(p) : entry.GetCurrentValue(p);
            if (p.GetTypeMapping().Converter is { } converter) value = converter.ConvertToProvider(value);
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

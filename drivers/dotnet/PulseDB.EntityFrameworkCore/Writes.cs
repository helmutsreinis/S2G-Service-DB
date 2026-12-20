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
        var commands = new List<DbCommand>();
        try
        {
            foreach (var entry in Ordered(entries))
            {
                var command = connection.DbConnection.CreateCommand();
                commands.Add(command);
                Bind(command, entry);
            }
            await connection.OpenAsync(cancellationToken).ConfigureAwait(false);
            try
            {
                await using var owned = connection.CurrentTransaction == null
                    ? await connection.BeginTransactionAsync(cancellationToken).ConfigureAwait(false) : null;
                foreach (var command in commands)
                {
                    command.Transaction = connection.CurrentTransaction!.GetDbTransaction();
                    if (await command.ExecuteNonQueryAsync(cancellationToken).ConfigureAwait(false) < 1)
                        throw new DbUpdateConcurrencyException("Expected a matching primary key", entries.ToArray());
                }
                if (owned != null) await owned.CommitAsync(cancellationToken).ConfigureAwait(false);
                return entries.Count;
            }
            catch (DbException error)
            {
                throw new DbUpdateException("PulseDB write failed", error, entries.ToArray());
            }
            finally { await connection.CloseAsync().ConfigureAwait(false); }
        }
        finally { foreach (var command in commands) command.Dispose(); }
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

    private static void Bind(DbCommand command, IUpdateEntry entry)
    {
        var type = entry.EntityType;
        var table = Identifiers.Table(type.GetTableName()!, type.GetSchema());
        var props = type.GetProperties().ToArray();
        if (type.BaseType != null || type.IsOwned() || type.GetComplexProperties().Any() ||
            props.Any(p => p.IsConcurrencyToken || p.ValueGenerated != ValueGenerated.Never))
            throw new NotSupportedException("Use flat entities with explicit values and no concurrency tokens");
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
            command.CommandText = $"INSERT INTO {table} ({string.Join(",", props.Select(Column))}) VALUES ({string.Join(",", props.Select(p => BindValue(p)))})";
            return;
        }
        var where = string.Join(" AND ", key.Select(p => Column(p) + "=" + BindValue(p, true)));
        if (entry.EntityState == EntityState.Deleted)
            command.CommandText = $"DELETE FROM {table} WHERE {where}";
        else
        {
            var modified = props.Where(p => !key.Contains(p) && entry.IsModified(p));
            var assignments = string.Join(",", modified.Select(p => Column(p) + "=" + BindValue(p)));
            if (assignments.Length == 0) throw new NotSupportedException("Expected modified scalar properties");
            command.CommandText = $"UPDATE {table} SET {assignments} WHERE {where}";
        }
    }
}

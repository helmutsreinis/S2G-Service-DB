using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;
using Microsoft.EntityFrameworkCore.Update;
using PulseDB.Data;
using System.Data.Common;
using System.Runtime.CompilerServices;

namespace PulseDB.EntityFrameworkCore;

internal sealed class PulseDatabase(DatabaseDependencies dependencies, IRelationalConnection connection, IUpdateAdapterFactory adapters) : Database(dependencies)
{
    public override int SaveChanges(IList<IUpdateEntry> entries) =>
        SaveChangesAsync(entries).GetAwaiter().GetResult();

    public override async Task<int> SaveChangesAsync(IList<IUpdateEntry> entries, CancellationToken cancellationToken = default)
    {
        if (connection.CurrentTransaction is { } tx && connection.Context.Database.AutoSavepointsEnabled)
        {
            var name = "ef_" + Guid.NewGuid().ToString("N");
            await tx.CreateSavepointAsync(name, cancellationToken).ConfigureAwait(false);
            int saved;
            try { saved = await SaveCore(entries, cancellationToken).ConfigureAwait(false); }
            catch
            {
                if (connection.DbConnection.State == System.Data.ConnectionState.Open)
                {
                    await tx.RollbackToSavepointAsync(name, CancellationToken.None).ConfigureAwait(false);
                    await tx.ReleaseSavepointAsync(name, CancellationToken.None).ConfigureAwait(false);
                }
                throw;
            }
            await tx.ReleaseSavepointAsync(name, CancellationToken.None).ConfigureAwait(false);
            return saved;
        }
        return await SaveCore(entries, cancellationToken).ConfigureAwait(false);
    }

    private async Task<int> SaveCore(IList<IUpdateEntry> entries, CancellationToken cancellationToken)
    {
        var ordered = Ordered(entries).ToArray();
        var update = ordered is [{ EntityState: EntityState.Modified } single] &&
            connection.CurrentTransaction == null &&
            connection.Context.Database.AutoTransactionBehavior == AutoTransactionBehavior.WhenNeeded
            ? Updates.GetValue(single.EntityType, static type => new UpdateMap(type)) : null;
        bool guarded = update?.Key == null && ordered.Any(e => e.EntityState != EntityState.Added &&
            e.EntityType.GetProperties().Any(p => p.IsConcurrencyToken));
        await connection.OpenAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            if (update?.Key != null)
            {
                using var command = (PulseCommand)connection.DbConnection.CreateCommand();
                update.BindUpdate(command, ordered[0]);
                if (await command.ExecuteNonQueryAsync(cancellationToken).ConfigureAwait(false) < 1)
                    throw new DbUpdateConcurrencyException("The row was removed", ordered);
                return 1;
            }
            bool batch = connection.Context.Database.AutoTransactionBehavior == AutoTransactionBehavior.WhenNeeded &&
                ordered.Length > 0 && ordered.All(CanGroup);
            if (batch && connection.CurrentTransaction == null && ordered.Length <= 64)
            {
                if (ordered.Length == 1 && ordered[0].EntityState != EntityState.Deleted && GeneratedKey(ordered[0]) == null)
                {
                    await WriteOne(ordered[0]).ConfigureAwait(false);
                    return 1;
                }
                if (await TryBatch(ordered).ConfigureAwait(false)) return ordered.Length;
                batch = false;
            }
            await using var owned = connection.CurrentTransaction == null
                ? await connection.BeginTransactionAsync(cancellationToken).ConfigureAwait(false) : null;
            foreach (var group in ordered.Chunk(64))
            {
                cancellationToken.ThrowIfCancellationRequested();
                if (batch && await TryBatch(group).ConfigureAwait(false)) continue;
                foreach (var entry in group) await WriteOne(entry).ConfigureAwait(false);
            }
            if (owned != null) await owned.CommitAsync(cancellationToken).ConfigureAwait(false);
            return entries.Count;

            async Task<bool> TryBatch(IUpdateEntry[] group)
            {
                var keys = group.Select(GeneratedKey).ToArray();
                var commands = BuildBatch(group, keys);
                if (commands == null) return false;
                try
                {
                    var result = await ((PulseConnection)connection.DbConnection)
                        .ExecuteVersionedBatchAsync(commands, connection.CurrentTransaction?.GetDbTransaction(), cancellationToken).ConfigureAwait(false);
                    var versions = result.GetProperty("versions");
                    if (versions.GetArrayLength() != group.Length || result.GetProperty("applied").GetInt32() != group.Length)
                        throw new DbUpdateException("Unexpected batch reply");
                    for (int i = 0; i < group.Length; i++)
                    {
                        if (keys[i] is { } key)
                            SetIdentity(group[i], key, result.GetProperty("identities")[i]);
                        if (group[i].EntityState != EntityState.Deleted &&
                            group[i].EntityType.GetProperties().SingleOrDefault(Schema.RowVersion) is { } property)
                            SetVersion(group[i], property, versions[i].GetInt64());
                    }
                    return true;
                }
                catch (PulseDB.Client.PulseException e) when (e.RejectedBeforeSend && e.Code == "FRAME_LIMIT")
                {
                    return false;
                }
                catch (PulseDB.Client.PulseException error) when (error.Code == "GUARD_FAILED" &&
                    error.Step is int step && (uint)step < group.Length)
                {
                    throw new DbUpdateConcurrencyException("A batch row was removed or its original token changed", error, new[] { group[step] });
                }
            }

            async Task WriteOne(IUpdateEntry entry)
            {
                // Earlier identity values must propagate before binding dependents.
                using var command = (PulseCommand)connection.DbConnection.CreateCommand();
                var generated = Bind(command, entry);
                command.PrepareSetOnExecute = entry.EntityState is EntityState.Modified or EntityState.Deleted;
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

    // Keep at most two common column sets per EF model type. Neither a
    // context nor any entity/parameter values can outlive a save here.
    private static readonly ConditionalWeakTable<IEntityType, UpdateMap> Updates = new();
    private sealed class UpdateMap
    {
        private sealed record Shape(ulong Mask, string Sql, IProperty[] Fields);
        private readonly IProperty[] fields = [];
        private readonly string[] names = [];
        private readonly string table = "";
        private Shape? first, second;
        internal IProperty? Key { get; }

        internal UpdateMap(IEntityType type)
        {
            if (type.FindPrimaryKey()?.Properties is not [var key] ||
                type.BaseType != null || type.IsOwned() || type.GetComplexProperties().Any()) return;
            var props = type.GetProperties().ToArray();
            if (props.Length > 65 || !props.Contains(key) || props.Any(p => p.IsConcurrencyToken ||
                (p.ValueGenerated != ValueGenerated.Never && !Schema.Identity(p)))) return;
            Key = key;
            table = Identifiers.Table(type.GetTableName()!, type.GetSchema());
            fields = props.Where(p => p != key).ToArray();
            names = Enumerable.Range(0, fields.Length + 1).Select(i => "@v" + i).ToArray();
        }

        internal void BindUpdate(PulseCommand command, IUpdateEntry entry)
        {
            ulong mask = 0;
            for (int i = 0; i < fields.Length; i++)
                if (entry.IsModified(fields[i])) mask |= 1UL << i;
            if (mask == 0) throw new NotSupportedException("Expected modified scalar properties");
            var shape = Volatile.Read(ref first);
            if (shape?.Mask != mask) shape = Volatile.Read(ref second);
            if (shape?.Mask != mask)
            {
                var changed = fields.Where((_, i) => (mask & (1UL << i)) != 0).ToArray();
                var assignments = string.Join(",", changed.Select((p, i) =>
                    Identifiers.Name(p.GetColumnName()) + "=" + names[i + 1]));
                shape = new(mask, $"UPDATE {table} SET {assignments} WHERE {Identifiers.Name(Key!.GetColumnName())}=@v0", changed);
                Volatile.Write(ref second, Interlocked.Exchange(ref first, shape));
            }
            command.CommandText = shape.Sql;
            command.PrepareSetOnExecute = true;
            command.Parameters.Add(new PulseParameter(names[0], ProviderValue(entry, Key!, true) ?? DBNull.Value));
            for (int i = 0; i < shape.Fields.Length; i++)
                command.Parameters.Add(new PulseParameter(names[i + 1], ProviderValue(entry, shape.Fields[i], false) ?? DBNull.Value));
        }
    }

    private static bool CanGroup(IUpdateEntry entry)
    {
        if (entry.EntityState is not (EntityState.Added or EntityState.Modified or EntityState.Deleted)) return false;
        var properties = entry.EntityType.GetProperties();
        return properties.Count(p => p.IsConcurrencyToken) <= 32 &&
            properties.All(p => p.ValueGenerated == ValueGenerated.Never ||
                (Schema.RowVersion(p) && p.GetValueConverter() == null) ||
                Schema.Identity(p));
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

    private static IProperty? GeneratedKey(IUpdateEntry entry) => entry.EntityState == EntityState.Added
        ? entry.EntityType.GetProperties().SingleOrDefault(p => Schema.Identity(p) &&
            (entry.HasTemporaryValue(p) || entry.IsStoreGenerated(p))) : null;

    private object[]? BuildBatch(IUpdateEntry[] entries, IProperty?[] keys)
    {
        var adapter = adapters.Create();
        var commands = new object[entries.Length];
        var inserted = new Dictionary<IUpdateEntry, int>();
        for (int i = 0; i < entries.Length; i++)
        {
            var entry = entries[i];
            var references = new Dictionary<string, int>();
            if (entry.EntityState != EntityState.Deleted)
            {
                foreach (var fk in entry.EntityType.GetForeignKeys())
                {
                    if (adapter.FindPrincipal(entry, fk) is not { } parent ||
                        !inserted.TryGetValue(parent, out int source) || !fk.PrincipalKey.IsPrimaryKey()) continue;
                    if (fk.Properties.Count == 1 && keys[source] == null) continue;
                    if (entry.EntityState == EntityState.Modified && !fk.Properties.Any(entry.IsModified)) continue;
                    foreach (var property in fk.Properties)
                    {
                        if (property.GetTypeMapping().Converter != null ||
                            !references.TryAdd(Identifiers.Name(property.GetColumnName()), source)) return null;
                    }
                }
                if (references.Count > 32 || entry.EntityType.GetProperties().Any(p =>
                    p != keys[i] && entry.HasTemporaryValue(p) &&
                    !references.ContainsKey(Identifiers.Name(p.GetColumnName())))) return null;
            }
            commands[i] = BatchCommand(entry, keys[i], references);
            if (entry.EntityState == EntityState.Added) inserted.Add(entry, i);
        }
        return commands;
    }

    private static object BatchCommand(IUpdateEntry entry, IProperty? identity, Dictionary<string, int> references)
    {
        var type = entry.EntityType;
        var properties = Properties(type);
        var key = type.FindPrimaryKey()!.Properties;
        var insert = entry.EntityState == EntityState.Added;
        static string Column(IProperty p) => Identifiers.Name(p.GetColumnName());
        var delete = entry.EntityState == EntityState.Deleted;
        var cmd = new Dictionary<string, object?>
        {
            ["op"] = insert ? "insert" : delete ? "delete" : "update",
            ["table"] = Identifiers.Table(type.GetTableName()!, type.GetSchema())
        };
        if (!delete)
        {
            var row = properties.Where(p => p != identity && !Schema.RowVersion(p) && !references.ContainsKey(Column(p)) &&
                (insert || (!key.Contains(p) && entry.IsModified(p))))
                .ToDictionary(Column, p => ProviderValue(entry, p, false));
            if (!insert && row.Count == 0 && references.Count == 0) throw new NotSupportedException("Expected modified scalar properties");
            cmd["row"] = row;
            if (identity != null)
            {
                cmd["identity"] = Column(identity);
                cmd["identity_type"] = identity.ClrType == typeof(int) ? "int" : "bigint";
            }
            if (references.Count > 0) cmd["references"] = references;
            if (properties.SingleOrDefault(Schema.RowVersion) is { } version) cmd["returning"] = Column(version);
        }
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
            var identity = GeneratedKey(entry);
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

using Microsoft.EntityFrameworkCore;
using PulseDB.Data;

namespace PulseDB.EntityFrameworkCore;

/// <summary>Atomic saves of detached flat rows on an otherwise empty PulseDB context.</summary>
public static class PulseBulkExtensions
{
    public static int BulkInsert<TEntity>(this DbContext context, IEnumerable<TEntity> rows) where TEntity : class =>
        BulkInsertAsync(context, rows).GetAwaiter().GetResult();

    public static int BulkUpdate<TEntity>(this DbContext context, IEnumerable<TEntity> rows) where TEntity : class =>
        BulkUpdateAsync(context, rows).GetAwaiter().GetResult();

    public static Task<int> BulkInsertAsync<TEntity>(this DbContext context, IEnumerable<TEntity> rows,
        CancellationToken cancellationToken = default) where TEntity : class =>
        SaveRows(context, rows, EntityState.Added, cancellationToken);

    public static Task<int> BulkUpdateAsync<TEntity>(this DbContext context, IEnumerable<TEntity> rows,
        CancellationToken cancellationToken = default) where TEntity : class =>
        SaveRows(context, rows, EntityState.Modified, cancellationToken);

    private static async Task<int> SaveRows<TEntity>(DbContext context, IEnumerable<TEntity> rows,
        EntityState state, CancellationToken token) where TEntity : class
    {
        ArgumentNullException.ThrowIfNull(context);
        ArgumentNullException.ThrowIfNull(rows);
        token.ThrowIfCancellationRequested();
        if (context.Database.GetDbConnection() is not PulseConnection || context.ChangeTracker.Entries().Any())
            throw new InvalidOperationException("Use an empty PulseDB context for bulk operations");
        var type = context.Model.FindEntityType(typeof(TEntity)) ?? throw new InvalidOperationException("Unknown entity");
        if (type.GetProperties().Any(p => p.IsShadowProperty()) || type.GetSkipNavigations().Any())
            throw new NotSupportedException("Bulk rows require explicit scalar properties");
        try
        {
            foreach (var row in rows)
            {
                token.ThrowIfCancellationRequested();
                ArgumentNullException.ThrowIfNull(row);
                var entry = context.Entry(row);
                if (entry.State != EntityState.Detached || entry.Metadata != type)
                    throw new InvalidOperationException("Expected distinct detached rows of the specified entity type");
                if (entry.Navigations.Any(n => n.CurrentValue != null &&
                    (!n.Metadata.IsCollection || ((System.Collections.IEnumerable)n.CurrentValue).Cast<object>().Any())))
                    throw new InvalidOperationException("Supply foreign key values without related objects");
                if (state == EntityState.Modified && !entry.IsKeySet)
                    throw new InvalidOperationException("Bulk updates require a key");
                entry.State = state;
            }
            return await context.SaveChangesAsync(token).ConfigureAwait(false);
        }
        finally { context.ChangeTracker.Clear(); }
    }
}

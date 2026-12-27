using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.ChangeTracking.Internal;
using System.Runtime.CompilerServices;

namespace PulseDB.EntityFrameworkCore;

// EF Core 10 calls both StateChanged and TrackedFromQuery on a newly
// materialized entry. Keep the first pass, which makes the graph observable
// to Tracked handlers. Prove the later pass is a no-op on simple snapshots.
// Leave every mutation and all ambiguous cases to EF's normal fixer.
#pragma warning disable EF1001
internal sealed class QueryFixer(IEntityGraphAttacher attacher, IStructuralTypeMaterializerSource source)
    : NavigationFixer(attacher, source)
{
    private sealed class Plan
    {
        public readonly IForeignKey[] Parents;
        public readonly IForeignKey[] Children;
        public readonly bool Simple;

        public Plan(IEntityType type)
        {
            Parents = type.GetForeignKeys().ToArray();
            Children = type.GetReferencingForeignKeys().ToArray();
            Simple = Parents.Length + Children.Length != 0 && type.BaseType == null && !type.GetDerivedTypes().Any() && !type.HasSharedClrType &&
                type.GetChangeTrackingStrategy() == ChangeTrackingStrategy.Snapshot &&
                !type.GetSkipNavigations().Any() && !type.GetComplexProperties().Any() &&
                Parents.Concat(Children).All(f => !f.IsUnique && !f.IsOwnership &&
                    f.DeclaringEntityType.FindPrimaryKey() != null &&
                    !f.GetReferencingSkipNavigations().Any() && f.Properties.Count == 1 &&
                    f.Properties[0].ClrType == typeof(Guid) && f.Properties[0].FieldInfo != null);
        }
    }

    private static readonly ConditionalWeakTable<IEntityType, Plan> Plans = new();

    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public override void TrackedFromQuery(InternalEntityEntry entry)
    {
        if (!AlreadyLinked(entry)) base.TrackedFromQuery(entry);
    }

    private static bool AlreadyLinked(InternalEntityEntry entry)
    {
        var type = entry.EntityType;
        var plan = Plans.GetValue(type, static t => new Plan(t));
        var state = entry.StateManager;
        if (!plan.Simple || entry.EntityState != EntityState.Unchanged || entry.Entity.GetType() != type.ClrType ||
            state.CaptureEvents().Item2 != null || state.GetRecordedReferrers(entry.Entity, false).Any())
            return false;

        // A child tracked before its parent needs reverse fixup. Do not
        // cache this decision across rows, user callbacks or context reuse.
        foreach (var fk in plan.Children)
            if (state.GetDependents(entry, fk).Any()) return false;
        foreach (var fk in plan.Parents)
        {
            var parent = state.FindPrincipal(entry, fk);
            if (parent == null) continue;
            if (parent.EntityState != EntityState.Unchanged) return false;
            if (fk.DependentToPrincipal is { } reference &&
                (!entry.HasRelationshipSnapshot || !ReferenceEquals(entry[reference], parent.Entity) ||
                 !ReferenceEquals(entry.GetRelationshipSnapshotValue(reference), parent.Entity)))
                return false;
            if (fk.PrincipalToDependent is { } inverse && !parent.CollectionContains(inverse, entry.Entity))
                return false;
        }
        return true;
    }
}

internal static class QueryFixupServices
{
    internal static EntityFrameworkServicesBuilder AddPulseFixup(
        this EntityFrameworkServicesBuilder builder)
        => builder.TryAdd<INavigationFixer, QueryFixer>();
}
#pragma warning restore EF1001

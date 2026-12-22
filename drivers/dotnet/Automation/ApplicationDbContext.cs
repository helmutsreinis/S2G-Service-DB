using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Storage.ValueConversion;

namespace S2GPulseWeb.Web.Data;

// Unmapped navigation targets outside this experiment. No Identity or tenant store is opened.
public sealed class ApplicationUser;
public sealed class Organization;

internal sealed class UtcTicks : ValueConverter<DateTime, long>
{
    public UtcTicks() : base(t => t.Ticks, v => new DateTime(v, DateTimeKind.Utc)) { }
}

public sealed class ApplicationDbContext(DbContextOptions<ApplicationDbContext> options) : DbContext(options)
{
    public DbSet<DistributedLease> DistributedLeases => Set<DistributedLease>();
    public DbSet<Workflow> Workflows => Set<Workflow>();
    public DbSet<WorkflowExecution> WorkflowExecutions => Set<WorkflowExecution>();
    public DbSet<WorkflowNode> WorkflowNodes => Set<WorkflowNode>();

    protected override void OnModelCreating(ModelBuilder b)
    {
        const string schema = "flow";
        var lease = b.Entity<DistributedLease>().ToTable("leases", schema);
        lease.HasKey(x => x.Key);
        var wf = b.Entity<Workflow>().ToTable("workflows", schema);
        wf.Ignore(x => x.Owner).Ignore(x => x.Organization);
        wf.Property(x => x.Id).ValueGeneratedNever();
        wf.HasIndex(x => x.OwnerId);
        var node = b.Entity<WorkflowNode>().ToTable("nodes", schema);
        node.Ignore(x => x.ActivityLogs);
        node.Property(x => x.Id).ValueGeneratedNever();
        node.HasOne(x => x.Workflow).WithMany(x => x.Nodes).HasForeignKey(x => x.WorkflowId).OnDelete(DeleteBehavior.Restrict);
        var link = b.Entity<WorkflowConnection>().ToTable("links", schema);
        link.Property(x => x.Id).ValueGeneratedNever();
        link.HasOne(x => x.SourceNode).WithMany(x => x.OutgoingConnections).HasForeignKey(x => x.SourceNodeId).OnDelete(DeleteBehavior.Restrict);
        link.HasOne(x => x.TargetNode).WithMany(x => x.IncomingConnections).HasForeignKey(x => x.TargetNodeId).OnDelete(DeleteBehavior.Restrict);
        var asset = b.Entity<WorkflowCanvasAsset>().ToTable("assets", schema);
        asset.Property(x => x.Id).ValueGeneratedNever();
        asset.HasOne(x => x.Workflow).WithMany(x => x.CanvasAssets).HasForeignKey(x => x.WorkflowId).OnDelete(DeleteBehavior.Restrict);
        var run = b.Entity<WorkflowExecution>().ToTable("runs", schema);
        run.Property(x => x.Id).ValueGeneratedNever();
        run.HasOne(x => x.Workflow).WithMany().HasForeignKey(x => x.WorkflowId).OnDelete(DeleteBehavior.Restrict);
        run.HasIndex(x => x.WorkflowId);
        run.HasIndex(x => x.UserId);
        run.HasIndex(x => new { x.UserId, x.Status });
        foreach (var entity in b.Model.GetEntityTypes())
        foreach (var prop in entity.GetProperties())
        {
            prop.SetColumnName(prop.Name.ToLowerInvariant());
            if (Database.IsNpgsql()) continue;
            var type = Nullable.GetUnderlyingType(prop.ClrType) ?? prop.ClrType;
            if (type == typeof(DateTime)) prop.SetValueConverter(new UtcTicks());
            if (type == typeof(Guid) || type == typeof(double) || type == typeof(byte[]))
                prop.SetProviderClrType(typeof(string));
        }
    }
}

internal sealed class ContextFactory(DbContextOptions<ApplicationDbContext> options)
    : IDbContextFactory<ApplicationDbContext>
{
    public ApplicationDbContext CreateDbContext() => new(options);
}

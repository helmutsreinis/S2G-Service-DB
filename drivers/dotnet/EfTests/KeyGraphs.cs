using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Diagnostics;
using System.Data.Common;
using PulseDB.Client;
using PulseDB.EntityFrameworkCore;

internal sealed class KeyGraphs(DbContextOptions<KeyGraphs> options) : DbContext(options)
{
    internal sealed class Root
    {
        public Guid Id { get; set; }
        public string Name { get; set; } = "";
        public List<Item> Items { get; } = [];
    }
    internal sealed class Item
    {
        public Guid Id { get; set; }
        public Guid RootId { get; set; }
        public Root Root { get; set; } = null!;
        public double Amount { get; set; }
        public Guid? Other { get; set; }
        public Guid Marker { get; set; }
    }

    protected override void OnModelCreating(ModelBuilder model)
    {
        var roots = model.Entity<Root>().ToTable("roots", "keygraphs");
        roots.Property(r => r.Id).ValueGeneratedNever().HasConversion<string>();
        var items = model.Entity<Item>().ToTable("items", "keygraphs");
        items.Property(i => i.Id).ValueGeneratedNever().HasConversion<string>();
        items.Property(i => i.RootId).HasConversion<string>();
        items.Property(i => i.Other).HasConversion<string>();
        items.Property(i => i.Amount).HasConversion<string>();
        items.Property(i => i.Marker).HasConversion(g => "prefix" + g.ToString("N"), s => Guid.ParseExact(s.Substring(6), "N"));
        items.HasOne(i => i.Root).WithMany(r => r.Items).HasForeignKey(i => i.RootId);
    }

    private sealed class Reads : DbCommandInterceptor
    {
        public int Count { get; private set; }

        public override InterceptionResult<DbDataReader> ReaderExecuting(DbCommand command,
            CommandEventData eventData, InterceptionResult<DbDataReader> result)
        {
            Count++;
            return result;
        }

        public override ValueTask<InterceptionResult<DbDataReader>> ReaderExecutingAsync(DbCommand command,
            CommandEventData eventData, InterceptionResult<DbDataReader> result, CancellationToken token = default)
        {
            Count++;
            return ValueTask.FromResult(result);
        }
    }

    public static async Task Verify(PulsePool pool)
    {
        static void Expect(bool condition, string message)
        {
            if (!condition) throw new Exception(message);
        }
        var config = new DbContextOptionsBuilder<KeyGraphs>().UsePulseDB(pool).Options;
        await using var db = new KeyGraphs(config);
        await db.Database.EnsureCreatedAsync();
        var a = new Root { Id = Guid.NewGuid(), Name = "one" };
        var b = new Root { Id = Guid.NewGuid(), Name = "two" };
        var c = new Root { Id = Guid.NewGuid(), Name = "empty" };
        var marker = Guid.NewGuid();
        var items = Enumerable.Range(0, 40).Select(i => new Item
        {
            Id = Guid.NewGuid(), Root = i < 20 ? a : b, Marker = marker,
            Amount = i % 2 == 0 ? 1.234567890123 : -2E-16, Other = i % 2 == 0 ? marker : null
        }).ToArray();
        db.AddRange(a,b,c);
        db.AddRange(items);
        await db.SaveChangesAsync();
        db.ChangeTracker.Clear();
        var reads = new Reads();
        var options = new DbContextOptionsBuilder<KeyGraphs>().UsePulseDB(pool).AddInterceptors(reads).Options;
        Func<KeyGraphs, string, IAsyncEnumerable<Root>> prepared;
        await using (var startup = new KeyGraphs(options))
        {
            prepared = PulseCompiledQuery.Prepare(startup, "never-used",
                (ctx, name) => ctx.Set<Root>().Include(r => r.Items).Where(r => r.Name == name).OrderBy(r => r.Id));
            Expect(reads.Count == 0 && !startup.ChangeTracker.Entries().Any() &&
                startup.Database.GetDbConnection().State == System.Data.ConnectionState.Closed, "preparation executed a read");
        }

        async Task<Root> Load(string name, int count)
        {
            await using var context = new KeyGraphs(options);
            var results = new List<Root>();
            await foreach (var row in prepared(context, name)) results.Add(row);
            var root = results.Single();
            Expect(root.Name == name && root.Items.Count == count &&
                root.Items.All(x => ReferenceEquals(root, x.Root)) &&
                context.ChangeTracker.Entries().Count() == 1 + count && !context.ChangeTracker.HasChanges(),
                "prepared tracking and identity");
            return root;
        }

        var originalRoot = await Load("one", 20);
        originalRoot.Name = "unsaved";
        await Load("empty", 0);
        Expect(!ReferenceEquals(originalRoot, await Load("one", 20)) && reads.Count == 3,
            "compiled query retained rows or context");
        Console.WriteLine("EF prepared queries passed without startup reads");

        var query = db.Set<Root>().Include(r => r.Items).OrderBy(r => r.Name);
        var all = await query.ToListAsync();
        Expect(all.Count == 3 && all[0].Items.Count == 0 && all[1].Items.Count == 20 && all[2].Items.Count == 20 &&
            db.ChangeTracker.Entries().Count() == 43 && !db.ChangeTracker.HasChanges(), "tracked key graph");
        foreach (var root in all)
        foreach (var row in root.Items)
        {
            var original = items.Single(x => x.Id == row.Id);
            Expect(ReferenceEquals(root, row.Root) && row.RootId == root.Id && original.RootId == root.Id &&
                row.Amount == original.Amount && row.Other == original.Other && row.Marker == marker, "key conversion");
        }

        var moving = all[1].Items[0];
        moving.Amount = 12.5;
        var again = await query.ToListAsync();
        Expect(ReferenceEquals(all[1], again[1]) && again[1].Items.Count == 20 &&
            ReferenceEquals(moving, again[1].Items.Single(x => x.Id == moving.Id)) && moving.Amount == 12.5, "identity reuse and edits");
        var separate = await query.AsNoTrackingWithIdentityResolution().ToListAsync();
        Expect(!ReferenceEquals(all[1], separate[1]) && separate[1].Items.All(i => ReferenceEquals(i.Root, separate[1])) &&
            separate[1].Items.Single(i => i.Id == moving.Id).Amount != 12.5, "independent identity resolution");
        moving.Root = all[0];
        Expect(await db.SaveChangesAsync() == 1 && moving.RootId == c.Id && all[1].Items.Count == 19 &&
            all[0].Items.Single() == moving, "relationship snapshot and reparent");
        db.ChangeTracker.Clear();
        Expect((await Load("empty", 1)).Items.Single().Id == moving.Id, "stale compiled query");
        var movedId = moving.Id;
        var child = await db.Set<Item>().SingleAsync(i => i.Id == movedId);
        var loaded = await db.Set<Root>().SingleAsync(r => r.Id == child.RootId);
        Expect(ReferenceEquals(child.Root, loaded) && loaded.Items.Single() == child, "dependent tracked before parent");

        db.ChangeTracker.Clear();
        int observed = 0;
        db.ChangeTracker.Tracked += (_, e) =>
        {
            if (e.Entry.Entity is Item item && e.FromQuery && item.Root != null && item.Root.Items.Contains(item)) observed++;
        };
        await query.ToListAsync();
        Expect(observed == 40 && !db.ChangeTracker.HasChanges(), "relationship observable at Tracked");
        Console.WriteLine("EF GUID identity, conversions, empty children, events and reparenting passed");
    }
}

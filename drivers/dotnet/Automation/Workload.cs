using System.Diagnostics;
using System.Text.Json;
using Microsoft.EntityFrameworkCore;
using PulseDB.Client;
using PulseDB.EntityFrameworkCore;
using System.Linq.Expressions;
using S2GPulseWeb.Web.Data;
using S2GPulseWeb.Web.Logic;

internal sealed class Workload(string name, ContextFactory factory, PulsePool? pool)
{
    internal const int Size = 1000;
    static readonly bool LongWrites = Environment.GetEnvironmentVariable("BENCH_LONG_WRITES") == "1";
    static readonly bool WarmPool = Environment.GetEnvironmentVariable("BENCH_WARM_POOL") == "1";
    static readonly int ConcurrentWrites = LongWrites ? 2400 : 240;
    internal static Guid Key(int i) => new(i, 1, 2, new byte[8]);
    static readonly TimeSpan Ttl = TimeSpan.FromMinutes(5);
    readonly LeaseService first = new(factory, "one");
    readonly LeaseService second = new(factory, "two");
    public int Failures { get; private set; }

    internal static void Require(bool ok, string detail)
    {
        if (!ok) throw new InvalidDataException(detail);
    }

    internal async Task Probe(string label, Func<Task> test)
    {
        try
        {
            await test();
            Console.WriteLine($"PASS {name} {label}");
        }
        catch (Exception ex)
        {
            Failures++;
            var cause = ex.GetBaseException();
            Console.WriteLine($"FAIL {name} {label} {cause.GetType().Name} {cause.Message.Split('\n')[0]}");
        }
    }

    internal async Task Measure(string label, int count, Func<int, Task> op, int parallel = 1)
    {
        await Probe(label, async () =>
        {
            for (int i = 0; i < 12; i++) await op(i);
            async Task<JsonElement> Counters()
            {
                using var session = await pool!.RentAsync();
                return (await session.CommandAsync(new { op = "write_stats" })).GetProperty("writes");
            }
            bool profile = pool != null && label is "save" or "heartbeat" or "increment4" or "renewSerial" or "renewParallel";
            var before = profile ? await Counters() : default;
            var samples = new double[count];
            var timer = Stopwatch.StartNew();
            async Task Lane(int lane)
            {
                for (int i = lane; i < count; i += parallel)
                {
                    long start = Stopwatch.GetTimestamp();
                    await op(i);
                    samples[i] = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
                }
            }
            await Task.WhenAll(Enumerable.Range(0, parallel).Select(Lane));
            timer.Stop();
            if (parallel > 1)
            {
                var first = samples[..parallel];
                var rest = samples[parallel..].Order().ToArray();
                Console.WriteLine("LANES " + JsonSerializer.Serialize(new
                {
                    provider = name, label, warm_pool = WarmPool,
                    first_ms = first.Select(v => Math.Round(v, 3)),
                    remaining_p99_ms = Math.Round(rest[(int)Math.Ceiling(rest.Length * .99) - 1], 3)
                }));
            }
            if (profile)
            {
                var after = await Counters();
                var delta = new[] { "frames", "flushes", "direct_commits", "prepare_ns", "append_ns", "sync_ns", "wait_ns", "queue_ns",
                    "apply_ns", "events_ns", "encode_ns", "publish_ns", "waits" }
                    .ToDictionary(key => key, key => after.GetProperty(key).GetInt64() - before.GetProperty(key).GetInt64());
                Console.WriteLine($"WRITES {label} {JsonSerializer.Serialize(delta)}");
                var sync = after.GetProperty("sync_histogram").EnumerateArray()
                    .Zip(before.GetProperty("sync_histogram").EnumerateArray(), (a, b) => a.GetInt64() - b.GetInt64()).ToArray();
                Require(sync.Length == 8 && sync.Sum() == delta["flushes"], "WAL sync histogram");
                Console.WriteLine($"SYNC {label} {JsonSerializer.Serialize(sync)}");
            }
            Array.Sort(samples);
            double At(double q) => Math.Round(samples[(int)Math.Ceiling(count * q) - 1], 3);
            Console.WriteLine("SAMPLE " + JsonSerializer.Serialize(new
            {
                provider = name, label, count, parallel, p50_ms = At(.5), p95_ms = At(.95), p99_ms = At(.99),
                per_second = Math.Round(count / timer.Elapsed.TotalSeconds, 1)
            }));
        });
    }

    internal async Task Seed()
    {
        await using var db = factory.CreateDbContext();
        await db.Database.EnsureCreatedAsync();
        var now = new DateTime(2026, 1, 1, 0, 0, 0, DateTimeKind.Utc);
        var clock = Stopwatch.StartNew();
        for (int start = 0; start < Size; start += 25)
        {
            for (int i = start; i < start + 25; i++)
            {
                var wf = new Workflow
                {
                    Id = Key(i), Name = $"Flow {i:0000}", OwnerId = $"user{i % 20}", IsActive = i % 2 == 0,
                    CreatedAt = now, UpdatedAt = now.AddSeconds(i)
                };
                db.Add(wf);
                db.Add(new WorkflowExecution
                {
                    Id = Key(10000 + i), Workflow = wf, UserId = wf.OwnerId, ExecutionCount = i,
                    Status = wf.IsActive ? WorkflowExecutionStatus.Running : WorkflowExecutionStatus.Stopped,
                    StartedAt = now
                });
                for (int n = 0; n < 4; n++)
                    db.Add(new WorkflowNode
                    {
                        Id = Key(20000 + i * 4 + n), Workflow = wf, Name = $"Node {n}", PositionX = n * 1.25,
                        NodeType = n switch { 0 => "Manual", 1 => "DatabaseQueryBuilder", 2 => "Postgresql", _ => "Log" },
                        Configuration = JsonSerializer.Serialize(new { example = new string('a', 250) }), CreatedAt = now
                    });
                for (int n = 0; n < 3; n++)
                    db.Add(new WorkflowConnection
                    {
                        Id = Key(30000 + i * 3 + n), SourceNodeId = Key(20000 + i * 4 + n),
                        TargetNodeId = Key(20000 + i * 4 + n + 1), Label = $"edge{n}"
                    });
                db.Add(new WorkflowCanvasAsset
                {
                    Id = Key(40000 + i), Workflow = wf, CreatedAt = now, UpdatedAt = now,
                    Content = BitConverter.GetBytes(i), ContentHash = $"fixture{i}"
                });
            }
            await db.SaveChangesAsync();
            db.ChangeTracker.Clear();
        }
        Console.WriteLine($"SEED {name} {clock.ElapsedMilliseconds} ms");
        Require(await db.Workflows.CountAsync() == Size && await db.WorkflowNodes.CountAsync() == Size * 4 &&
            await db.WorkflowExecutions.CountAsync() == Size, "seed count");
    }

    internal async Task Checks()
    {
        await DialectChecks();
        await Probe("owner", async () =>
        {
            Require(await first.TryAcquireAsync("wf:owner", Ttl), "acquire");
            Require(!await second.TryAcquireAsync("wf:owner", Ttl), "duplicate owner");
            Require(await first.TryAcquireAsync("wf:owner", Ttl), "renew");
            await second.ReleaseAsync("wf:owner");
            await using var db = factory.CreateDbContext();
            var row = await db.DistributedLeases.SingleAsync(x => x.Key == "wf:owner");
            Require(row.Fence == 2 && row.OwnerReplicaId == "one" && row.ExpiresAt > DateTime.UtcNow, "fence");
            await first.ReleaseAsync("wf:owner");
            Require(await second.TryAcquireAsync("wf:owner", Ttl), "handoff");
        });
        await Probe("contention", async () =>
        {
            for (int i = 0; i < 20; i++)
            {
                var key = "job:tick" + i;
                var claims = await Task.WhenAll(first.TryClaimRunAsync(key, Ttl), second.TryClaimRunAsync(key, Ttl));
                Require(claims.Count(x => x) == 1, "claim winners");
                await using var db = factory.CreateDbContext();
                var row = await db.DistributedLeases.SingleAsync(x => x.Key == key);
                Require(row.Fence == 1 && row.OwnerReplicaId == (claims[0] ? "one" : "two"), "claim persisted");
            }
        });
        await Probe("exclusive", async () =>
        {
            var a = await first.TryAcquireExclusiveAsync("wf:expired", TimeSpan.FromSeconds(-1));
            var b = await second.TryAcquireExclusiveAsync("wf:expired", Ttl);
            Require(a != null && b != null && b.Fence > a.Fence, "expiry takeover");
            Require(!await first.RenewExclusiveAsync(a!, Ttl), "stale renewal");
            await first.ReleaseExclusiveAsync(a!);
            Require(await second.RenewExclusiveAsync(b!, Ttl), "renewal");
            await second.ReleaseExclusiveAsync(b!);
        });
        await Probe("rollback", async () =>
        {
            await using var db = factory.CreateDbContext();
            var id = Key(1);
            await using (var tx = await db.Database.BeginTransactionAsync())
            {
                Require(await db.WorkflowExecutions.Where(x => x.WorkflowId == id)
                    .ExecuteUpdateAsync(s => s.SetProperty(x => x.ExecutionCount, x => x.ExecutionCount + 7)) == 1, "increment");
                Require((await db.WorkflowExecutions.SingleAsync(x => x.WorkflowId == id)).ExecutionCount == 8, "visible");
                await tx.RollbackAsync();
            }
            await using var fresh = factory.CreateDbContext();
            Require((await fresh.WorkflowExecutions.SingleAsync(x => x.WorkflowId == id)).ExecutionCount == 1, "rolled back");
        });
        await Probe("cleanup", async () =>
        {
            var ids = new[] { Key(10000), Key(10001), Key(10002) };
            await using var db = factory.CreateDbContext();
            await using var tx = await db.Database.BeginTransactionAsync();
            Require(await db.WorkflowExecutions.Where(x => ids.Contains(x.Id)).ExecuteDeleteAsync() == 3, "deleted");
            await tx.RollbackAsync();
        });
        await Probe("offset", async () =>
        {
            await using var db = factory.CreateDbContext();
            var list = await db.Workflows.OrderBy(x => x.Name).Skip(25).Take(25).Select(x => x.Name).ToListAsync();
            Require(list.Count == 25 && list[0] == "Flow 0025", "offset");
        });
    }

    internal async Task Runs()
    {
        await GraphChecks();
        await Measure("lookup", 400, async i =>
        {
            await using var db = factory.CreateDbContext();
            int n = i * 37 % Size;
            var id = Key(n);
            var row = await db.WorkflowExecutions.AsNoTracking().FirstOrDefaultAsync(x => x.WorkflowId == id);
            Require(row?.ExecutionCount == n && row.UserId == $"user{n % 20}", "execution lookup");
        });
        await Measure("graph", 160, async i =>
        {
            await using var db = factory.CreateDbContext();
            var id = Key(i);
            var row = await db.Workflows.AsNoTracking().Include(x => x.Nodes).SingleAsync(x => x.Id == id);
            Require(row.Nodes.Count == 4 && row.Nodes.Sum(x => x.PositionX) == 7.5 && row.Nodes.All(x => x.WorkflowId == id), "graph");
        });
        await Measure("graphKey", 160, async i =>
        {
            await using var db = factory.CreateDbContext();
            var id = Key(i);
            // A primary-key predicate already limits the parent to one row.
            var matches = await db.Workflows.AsNoTracking().Where(x => x.Id == id).Include(x => x.Nodes).ToListAsync();
            var row = matches.Single();
            Require(row.Nodes.Count == 4 && row.Nodes.Sum(x => x.PositionX) == 7.5 && row.Nodes.All(x => x.WorkflowId == id), "graph by key");
        });
        await Measure("recent", 160, async i =>
        {
            await using var db = factory.CreateDbContext();
            var user = $"user{i % 20}";
            var rows = await db.Workflows.AsNoTracking().Where(x => x.OwnerId == user)
                .OrderByDescending(x => x.UpdatedAt).Take(20).ToListAsync();
            Require(rows.Count == 20 && rows[0].Id == Key(980 + i % 20) && rows[^1].Id == Key(600 + i % 20), "recent");
        });
        await Measure("join", 120, async i =>
        {
            await using var db = factory.CreateDbContext();
            var user = $"user{i % 20}";
            var rows = await (from w in db.Workflows join r in db.WorkflowExecutions on w.Id equals r.WorkflowId
                              where w.OwnerId == user orderby r.ExecutionCount descending
                              select new { w.Name, r.ExecutionCount }).Take(10).ToListAsync();
            Require(rows.Count == 10 && rows[0].ExecutionCount == 980 + i % 20, "join");
        });
        await Measure("group", 80, async _ =>
        {
            await using var db = factory.CreateDbContext();
            var rows = await db.WorkflowExecutions.GroupBy(x => x.Status)
                .Select(g => new { g.Key, N = g.Count(), Total = g.Sum(x => x.ExecutionCount) }).ToListAsync();
            Require(rows.Count == 2 && rows.All(x => x.N == 500) && rows.Sum(x => x.Total) == 499500, "status totals");
        });
        await Writes();
    }

    internal async Task Writes()
    {
        await Measure("heartbeat", 100, async i =>
            Require(await first.TryAcquireAsync("wf:heartbeat", Ttl), "renew"));
        // The timed iterations overwrite the warm-up slots. Keep aggregation
        // outside the timing loop and leave EF's automatic change detection on.
        var stages = new (double context, double lookup, double edit, double save)[LongWrites ? Size : 100];
        await Measure("save", stages.Length, async i =>
        {
            long start = Stopwatch.GetTimestamp();
            await using var db = factory.CreateDbContext();
            long opened = Stopwatch.GetTimestamp();
            var id = Key(i);
            var row = await db.WorkflowExecutions.FirstAsync(x => x.WorkflowId == id);
            long loaded = Stopwatch.GetTimestamp();
            row.Status = WorkflowExecutionStatus.Running;
            row.StartedAt = DateTime.UtcNow;
            row.StoppedAt = null;
            row.ExecutionCount++;
            long edited = Stopwatch.GetTimestamp();
            Require(await db.SaveChangesAsync() == 1, "save execution");
            stages[i] = (Stopwatch.GetElapsedTime(start, opened).TotalMilliseconds,
                Stopwatch.GetElapsedTime(opened, loaded).TotalMilliseconds,
                Stopwatch.GetElapsedTime(loaded, edited).TotalMilliseconds,
                Stopwatch.GetElapsedTime(edited).TotalMilliseconds);
        });
        static object Stage(IEnumerable<double> values)
        {
            var sorted = values.Order().ToArray();
            double At(double q) => Math.Round(sorted[(int)Math.Ceiling(sorted.Length * q) - 1], 4);
            return new { mean_ms = Math.Round(sorted.Average(), 4), p50_ms = At(.5), p95_ms = At(.95), p99_ms = At(.99) };
        }
        Console.WriteLine("SAVE " + JsonSerializer.Serialize(new
        {
            provider = name, context = Stage(stages.Select(x => x.context)), lookup = Stage(stages.Select(x => x.lookup)),
            edit = Stage(stages.Select(x => x.edit)), save = Stage(stages.Select(x => x.save))
        }));
        if (WarmPool)
        {
            // Separate control for connection startup. Hold four physical
            // leases at once on both providers without executing any updates.
            var start = Stopwatch.GetTimestamp();
            var contexts = new List<ApplicationDbContext>();
            try
            {
                for (int i = 0; i < 4; i++) contexts.Add(factory.CreateDbContext());
                await Task.WhenAll(contexts.Select(db => db.Database.OpenConnectionAsync()));
            }
            finally
            {
                foreach (var context in contexts) await context.DisposeAsync();
            }
            Console.WriteLine($"POOL {name} connections=4 elapsed_ms={Stopwatch.GetElapsedTime(start).TotalMilliseconds:F3}");
        }
        await Measure("increment4", ConcurrentWrites, async i =>
        {
            await using var db = factory.CreateDbContext();
            var id = Key(200 + i % 4);
            var n = await db.WorkflowExecutions.Where(x => x.WorkflowId == id)
                .ExecuteUpdateAsync(s => s.SetProperty(x => x.ExecutionCount, x => x.ExecutionCount + 1));
            Require(n == 1, "increment");
        }, 4);
        await Probe("readback", async () =>
        {
            await using var db = factory.CreateDbContext();
            var rows = await db.WorkflowExecutions.AsNoTracking().ToListAsync();
            Require(rows.Count == Size, "readback count");
            foreach (var row in rows)
            {
                int i = BitConverter.ToInt32(row.WorkflowId.ToByteArray());
                int expected = i + (i < stages.Length ? 1 : 0) + (i < 12 ? 1 : 0)
                    + (i is >= 200 and < 204 ? (12 + ConcurrentWrites) / 4 : 0);
                Require(row.ExecutionCount == expected, $"counter {i} expected {expected} got {row.ExecutionCount}");
            }
        });
        await Probe("graphEdges", async () =>
        {
            // Exercise null extension and fan-out after all timed samples.
            var empty = Key(900000);
            Require(await EditorGraph(empty) == null, "absent workflow");
            await using (var db = factory.CreateDbContext())
            {
                var now = new DateTime(2026, 1, 1, 0, 0, 0, DateTimeKind.Utc);
                db.Add(new Workflow { Id = empty, Name = "Empty", OwnerId = "test", CreatedAt = now, UpdatedAt = now });
                db.Add(new WorkflowConnection
                {
                    Id = Key(900001), SourceNodeId = Key(20000), TargetNodeId = Key(20002), Label = "shortcut"
                });
                db.Add(new WorkflowCanvasAsset
                {
                    Id = Key(900002), WorkflowId = Key(0), CreatedAt = now, UpdatedAt = now,
                    Content = [7], ContentHash = "extra"
                });
                await db.SaveChangesAsync();
            }
            var blank = await EditorGraph(empty);
            Require(blank?.Nodes.Count == 0 && blank.CanvasAssets.Count == 0, "missing children");
            var graph = (await EditorGraph(Key(0)))!;
            var from = graph.Nodes.Single(x => x.Id == Key(20000));
            var to = graph.Nodes.Single(x => x.Id == Key(20002));
            Require(graph.Nodes.Count == 4 && graph.CanvasAssets.Count == 2 &&
                graph.CanvasAssets.Single(a => a.Id == Key(900002)).Content.SequenceEqual(new byte[] { 7 }) &&
                from.OutgoingConnections.Count == 2 && to.IncomingConnections.Count == 2 &&
                graph.Nodes.Sum(x => x.OutgoingConnections.Count) == 4 &&
                graph.Nodes.Sum(x => x.IncomingConnections.Count) == 4 &&
                to.IncomingConnections.Contains(from.OutgoingConnections.Single(c => c.Id == Key(900001))),
                "duplicate or missing graph data");
        });
    }

    // Same four independent keys in both cases. One writer per key at most.
    internal async Task ProfileRenewals()
    {
        var keys = Enumerable.Range(0, 4).Select(i => $"wf:profile-{i}").ToArray();
        foreach (var key in keys) Require(await first.TryAcquireAsync(key, Ttl), "initial ownership");
        long expected = 1;
        foreach (int lanes in new[] { 1, 4 })
        {
            int count = lanes == 1 ? 240 : ConcurrentWrites;
            await Measure(lanes == 1 ? "renewSerial" : "renewParallel", count, async i =>
                Require(await first.TryAcquireAsync(keys[i % keys.Length], Ttl), "independent renewal"), lanes);
            expected += (12 + count) / keys.Length;
            await using var db = factory.CreateDbContext();
            var leases = await db.DistributedLeases.AsNoTracking().Where(l => keys.Contains(l.Key)).ToListAsync();
            Require(leases.Count == keys.Length && leases.All(l => l.OwnerReplicaId == first.ReplicaId &&
                l.Fence == expected), "renewal fence readback");
            Console.WriteLine($"FENCES {name} lanes={lanes} keys={leases.Count} fence={expected}");
        }
    }

    // Optional server-only timing after all measured operations. Excludes TLS and EF.
    internal async Task ProfileReads()
    {
        await using var db = factory.CreateDbContext();
        using var session = await pool!.RentAsync();
        string Columns<T>(string alias) => string.Join(",", db.Model.FindEntityType(typeof(T))!.GetProperties()
            .Select(p => $"{alias}.{p.GetColumnName()} as {alias}_{p.GetColumnName()}"));
        var wide = $"select {Columns<Workflow>("w")},{Columns<WorkflowNode>("n")} " +
            "from flow.workflows w left join flow.nodes n on w.id=n.workflowid " +
            "where w.ownerid='user1' and w.organizationid is null order by w_updatedat desc,w_id";
        foreach (var (label, query) in new[] {
            ("count", "select count(*) as n from flow.runs"),
            ("group", "select status,count(*) as n,sum(executioncount) as total from flow.runs group by status"),
            ("wide", wide)
        })
        {
            var times = new List<long>();
            for (int i = -5; i < 40; i++)
            {
                var plan = await session.CommandAsync(new { op = "sql", sql = "explain analyze " + query });
                if (i >= 0) times.Add(plan.GetProperty("elapsed_us").GetInt64());
                if (i == 0) Console.WriteLine($"PLAN {label} {plan}");
            }
            times.Sort();
            Console.WriteLine($"PROFILE {label} p50_us={times[19]} p95_us={times[37]}");
        }
    }

    static void CheckGraph(Workflow w, int i)
    {
        Require(w.Id == Key(i) && w.Nodes.Count == 4 && w.CanvasAssets.Count == 1, "graph shape");
        Require(w.CanvasAssets.Single().Content.SequenceEqual(BitConverter.GetBytes(i)), "canvas bytes");
        var links = w.Nodes.SelectMany(n => n.OutgoingConnections).ToList();
        Require(links.Count == 3 && w.Nodes.Sum(n => n.IncomingConnections.Count) == 3, "links");
        foreach (var link in links)
            Require(link.TargetNode.IncomingConnections.Contains(link) &&
                link.TargetNode.WorkflowId == w.Id && link.SourceNode.WorkflowId == w.Id, "link direction");
    }

    async Task DialectChecks()
    {
        // Same immutable SQL and scalar expectations for both local stores. No application input.
        (string Label, string Sql, int Expected)[] queries =
        [
            ("quoted", """SELECT COUNT(*) FROM "flow"."workflows" WHERE "name" = 'Flow 0850'""", 1),
            ("likeEscape", """SELECT COUNT(*) FROM flow.workflows WHERE name LIKE 'Flow 085%' ESCAPE '\'""", 10),
            ("contains", "SELECT COUNT(*) FROM flow.workflows WHERE name IN ('Flow 0850','Flow 0851')", 2),
            ("membership", "SELECT COUNT(*) FROM flow.workflows WHERE id IN (SELECT workflowid FROM flow.runs WHERE executioncount >= 990)", 10),
            ("ilike", "SELECT COUNT(*) FROM flow.workflows WHERE name ILIKE 'flow 085%'", 10),
            ("cte", "WITH active AS (SELECT id FROM flow.workflows WHERE isactive = true) SELECT COUNT(*) FROM active", 500),
            ("window", "SELECT row_number() OVER (ORDER BY executioncount) AS pos FROM flow.runs ORDER BY pos LIMIT 1", 1),
            ("jsonb", """SELECT COUNT(*) FROM flow.nodes WHERE configuration::jsonb ? 'example'""", 4000),
            ("filter", "SELECT COUNT(*) FILTER (WHERE executioncount >= 990) AS n FROM flow.runs", 10)
        ];
        await using var db = factory.CreateDbContext();
        await db.Database.OpenConnectionAsync();
        foreach (var (label, sql, expected) in queries)
        {
            await using var cmd = db.Database.GetDbConnection().CreateCommand();
            cmd.CommandText = sql;
            var result = await cmd.ExecuteScalarAsync();
            Require(Convert.ToInt32(result) == expected, label);
            Console.WriteLine($"SQL {name} {label} matched");
        }
    }

    async Task<Workflow?> EditorGraph(Guid id)
    {
        // WorkflowService.GetWorkflowAsync, including both directions and artwork.
        await using var db = factory.CreateDbContext();
        return await db.Workflows.Include(w => w.Nodes).ThenInclude(n => n.OutgoingConnections)
            .Include(w => w.Nodes).ThenInclude(n => n.IncomingConnections)
            .Include(w => w.CanvasAssets).FirstOrDefaultAsync(w => w.Id == id);
    }

    async Task GraphChecks()
    {
        async Task Full(int i) => CheckGraph((await EditorGraph(Key(i)))!, i);
        await Full(5);
        await Measure("fullGraph", 80, Full);
        await Measure("fullGraphSplit", 80, async i =>
        {
            await using var db = factory.CreateDbContext();
            await using var tx = await db.Database.BeginTransactionAsync(db.Database.IsNpgsql()
                ? System.Data.IsolationLevel.RepeatableRead : System.Data.IsolationLevel.Snapshot);
            var id = Key(i);
            var wf = await db.Workflows.SingleAsync(x => x.Id == id);
            await db.WorkflowNodes.Where(x => x.WorkflowId == id).LoadAsync();
            var ids = wf.Nodes.Select(n => n.Id).ToArray();
            await db.Set<WorkflowConnection>().Where(l => ids.Contains(l.SourceNodeId) || ids.Contains(l.TargetNodeId)).LoadAsync();
            await db.Set<WorkflowCanvasAsset>().Where(a => a.WorkflowId == id).LoadAsync();
            CheckGraph(wf, i);
            await tx.CommitAsync();
        });
        await Measure("personal", 40, Personal);
    }

    private Func<ApplicationDbContext, string, IAsyncEnumerable<Workflow>>? personal;
    private double preparationMs;
    private long preparationBytes;
    private string queryMode = "linq";

    // Never share an EF compiled delegate between provider models.
    internal void InitializePersonal(string mode)
    {
        queryMode = mode;
        if (mode == "linq") return;
        long bytes = GC.GetTotalAllocatedBytes(true);
        long start = Stopwatch.GetTimestamp();
        Expression<Func<ApplicationDbContext, string, IQueryable<Workflow>>> query =
            (db, user) => db.Workflows.Include(w => w.Nodes)
                .Where(w => w.OwnerId == user && w.OrganizationId == null)
                .OrderByDescending(w => w.UpdatedAt);
        using (var context = factory.CreateDbContext())
        {
            personal = mode switch
            {
                "prepared" => PulseCompiledQuery.Prepare(context, "compile", query),
                "compiled" => EF.CompileAsyncQuery(query),
                _ => throw new ArgumentException("Expected linq, compiled or prepared")
            };
        }
        preparationMs = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        preparationBytes = GC.GetTotalAllocatedBytes(true) - bytes;
        Console.WriteLine($"PREPARE {name} {mode} {preparationMs:F4} ms {preparationBytes} bytes");
    }

    private async Task Personal(int i)
    {
        await using var db = factory.CreateDbContext();
        var user = $"user{i % 20}";
        List<Workflow> list;
        if (personal == null)
            list = await db.Workflows.Include(w => w.Nodes)
                .Where(w => w.OwnerId == user && w.OrganizationId == null)
                .OrderByDescending(w => w.UpdatedAt).ToListAsync();
        else
        {
            list = [];
            await foreach (var workflow in personal(db, user)) list.Add(workflow);
        }
        Require(list.Count == 50 && list[0].Id == Key(980 + i % 20) &&
            list.All(w => w.Nodes.Count == 4 && w.OwnerId == user), "personal workflow list");
    }

    // No query warmups. Also charge opt-in initialization to the first
    // sample so work moved to startup remains visible.
    internal async Task ColdPersonal()
    {
        const int count = 40;
        var samples = new double[count];
        var bytes = GC.GetTotalAllocatedBytes(true);
        var pauses = GC.GetTotalPauseDuration();
        int collections = GC.CollectionCount(0);
        var clock = Stopwatch.StartNew();
        for (int i = 0; i < count; i++)
        {
            long start = Stopwatch.GetTimestamp();
            await Personal(i);
            samples[i] = Stopwatch.GetElapsedTime(start).TotalMilliseconds;
        }
        clock.Stop();
        int gen0 = GC.CollectionCount(0) - collections;
        var pauseTime = GC.GetTotalPauseDuration() - pauses;
        var allocated = GC.GetTotalAllocatedBytes(true) - bytes;
        var sorted = samples.Order().ToArray();
        var inclusive = (double[])samples.Clone();
        inclusive[0] += preparationMs;
        Array.Sort(inclusive);
        Console.WriteLine("COLD " + JsonSerializer.Serialize(new
        {
            provider = name, label = "personal", count, warmups = 0, first_ms = samples[0],
            p50_ms = sorted[19], p95_ms = sorted[37], p99_ms = sorted[39],
            per_second = Math.Round(count / clock.Elapsed.TotalSeconds, 1),
            queryMode, preparation_ms = preparationMs, preparation_bytes = preparationBytes,
            inclusive_first_ms = samples[0] + preparationMs, inclusive_p95_ms = inclusive[37],
            inclusive_per_second = Math.Round(1000 * count / (clock.Elapsed.TotalMilliseconds + preparationMs), 1),
            gen0, pause_ms = pauseTime.TotalMilliseconds, process_allocated_bytes = allocated, samples
        }));
    }
}

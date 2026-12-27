using Npgsql;
using PulseDB.Client;
using System.Diagnostics;
using System.Text.Json;

// Synthetic payments only. One fresh database pair per measured trial.
internal static class StoreBench
{
    const int Buyers = 64, Cycle = 16, Opening = 4096;
    const string Lookup = "select cents from shop.payments where saleid=@id";
    const string Checkout = """
        create function shop.checkout(i int, a int, b int, c int, price int) returns void language plpgsql as $$
        begin
          update shop.inventory set qty=qty-1 where id=a and qty>=1;
          if not found then raise exception 'stock'; end if;
          update shop.inventory set qty=qty-2 where id=b and qty>=2;
          if not found then raise exception 'stock'; end if;
          update shop.inventory set qty=qty-1 where id=c and qty>=1;
          if not found then raise exception 'stock'; end if;
          insert into shop.sales values(i, i%4096, price);
          insert into shop.lines values(3*i-2,i,a,1),(3*i-1,i,b,2),(3*i,i,c,1);
          insert into shop.payments values(i+100000000,i,price);
        end $$;
        create function shop.refill(a int,b int,c int) returns void language plpgsql as $$
        begin
          update shop.inventory set qty=qty+16 where id=a;
          update shop.inventory set qty=qty+32 where id=b;
          update shop.inventory set qty=qty+16 where id=c;
        end $$;
        """;

    sealed record Basket(int Id, int A, int B, int C)
    {
        public int Price => 400 + A + 2*B + C;
        public static Basket At(int id)
        {
            int lane = (id-1)%Buyers, cycle = (id-1)/Buyers/Cycle;
            return new(id, 1+(lane+cycle)%8, 9+(lane*13+cycle)%128, 137+(lane*7+cycle*3)%128);
        }

        public object[] Commands(bool refill)
        {
            object adjust(int id, int qty) => new {
                op = refill ? "increment" : "decrement", table = "shop.inventory",
                id, column = "qty", amount = refill ? qty*Cycle : qty
            };
            object line(int offset,int sku,int qty) => new {
                op="insert", table="shop.lines", row=new { id=Id*3-offset, saleid=Id, sku, qty }
            };
            if (refill) return [adjust(A,1), adjust(B,2), adjust(C,1)];
            return [
                adjust(A,1), adjust(B,2), adjust(C,1),
                new { op="insert", table="shop.sales", row=new { id=Id, customer=Id%4096, cents=Price } },
                line(2,A,1), line(1,B,2), line(0,C,1),
                new { op="insert", table="shop.payments", row=new { id=Id+100000000, saleid=Id, cents=Price } }
            ];
        }
    }

    // Sample fields: operation (0 checkout, 1 refill, 2 lookup, 3 checkpoint),
    // request start and end in ms, number of operations in that response.
    internal static async Task Run(PulsePool pool, string cs, PgFixture fixture, bool node, string provider,
        int seconds, int port, string secret, byte[] cert, bool batch)
    {
        bool pg = provider == "pg";
        if (seconds is < 4 or > 600 || pg && batch) throw new ArgumentException("Expected 4..600 seconds, PulseDB only for batch");
        int width = batch ? 8 : 1;
        string driver = node ? "node" : "net";
        Console.WriteLine($"store {driver} {provider} width={width} seconds={seconds}");
        using var admin = await pool.RentAsync();
        await using var control = new NpgsqlConnection(new NpgsqlConnectionStringBuilder(cs) { Pooling=false, CommandTimeout=180 }.ToString());
        if (pg) await control.OpenAsync();
        async Task Exec(string sql)
        {
            if (pg) await new NpgsqlCommand(sql, control).ExecuteNonQueryAsync();
            else await admin.ExecuteAsync(sql);
        }
        await Exec(pg ? "create schema shop" : "create database shop");
        await Exec("create table shop.inventory(id int primary key,qty int not null)");
        await Exec("create table shop.sales(id int primary key,customer int not null,cents int not null)");
        await Exec("create table shop.lines(id int primary key,saleid int not null,sku int not null,qty int not null)");
        await Exec("create table shop.payments(id int primary key,saleid int not null unique,cents int not null)");
        await Exec("create index buyer_idx on shop.sales(customer)");
        await Exec("create index line_idx on shop.lines(saleid)");
        await Exec("create index sku_idx on shop.lines(sku)");
        await Exec("insert into shop.inventory(id,qty) values"+string.Join(",",Enumerable.Range(1,264).Select(i=>$"({i},{Opening})")));
        if (pg) await Exec(Checkout);
        async Task Checkpoint()
        {
            if (pg) await Exec("checkpoint");
            else await admin.CommandAsync(new { op="checkpoint" });
        }
        await Checkpoint();
        var config = new NpgsqlConnectionStringBuilder(cs);
        var step = seconds*1000/4;
        double[][] samples;
        int[] rounds;
        if (node)
        {
            var info = new ProcessStartInfo("node") {
                UseShellExecute=false, CreateNoWindow=true, RedirectStandardInput=true, RedirectStandardOutput=true
            };
            info.ArgumentList.Add(Path.GetFullPath("tools/postgresql/node-store.mjs"));
            foreach (var key in info.Environment.Keys.Where(k=>k.StartsWith("PG") || k.StartsWith("PULSE_")).ToArray())
                info.Environment.Remove(key);
            using var worker = Process.Start(info)!;
            var output = worker.StandardOutput.ReadToEndAsync();
            await worker.StandardInput.WriteAsync(JsonSerializer.Serialize(new {
                pg, seconds, width, step, buyers=Buyers, cycle=Cycle, lookup=Lookup,
                port=pg ? config.Port : port, password=pg ? config.Password : secret,
                certificate=pg ? Convert.ToBase64String(await File.ReadAllBytesAsync(config.RootCertificate!)) : Convert.ToBase64String(cert)
            }));
            worker.StandardInput.Close();
            await worker.WaitForExitAsync();
            if (worker.ExitCode!=0) throw new Exception("Node store workload failed");
            var result=JsonSerializer.Deserialize<JsonElement>(await output);
            samples=result.GetProperty("samples").Deserialize<double[][]>()!;
            rounds=result.GetProperty("rounds").Deserialize<int[]>()!;
        }
        else
        {
            var clients = new List<PulseClient>();
            var connections = new List<NpgsqlConnection>();
            try
            {
                for (int i=0; i<Buyers/width; i++)
                {
                    if (pg)
                    {
                        var db=new NpgsqlConnection(cs);
                        connections.Add(db);
                        await db.OpenAsync();
                    }
                    else clients.Add(await pool.RentAsync());
                }
                if (pg) await fixture.Verify(cs, "workers");
                var start = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                var timer = new Stopwatch();
                double Now() => timer.Elapsed.TotalMilliseconds;
                async Task<List<double[]>> Maintenance()
                {
                    var history = new List<double[]>();
                    await start.Task;
                    for (int i=1;i<=3;i++)
                    {
                        await Task.Delay(TimeSpan.FromMilliseconds(Math.Max(0,i*step-Now())));
                        var t=Now();
                        if(t>=seconds*1000) break;
                        await Checkpoint();
                        history.Add([3,t,Now(),1]);
                        Console.WriteLine($"checkpoint {t:F0}..{Now():F0}");
                        if (!pg)
                        {
                            var stats = await admin.CommandAsync(new { op="write_stats" });
                            Console.WriteLine("profile " + stats.GetProperty("checkpoint").GetRawText());
                        }
                    }
                    return history;
                }
                rounds = new int[Buyers/width];
                async Task<List<double[]>> Lane(int lane)
                {
                    var history=new List<double[]>();
                    await start.Task;
                    for(int round=0;Now()<seconds*1000 || round%Cycle!=0;round++)
                    {
                        int id=round*Buyers+lane*width+1;
                        async Task Write(bool refill)
                        {
                            double t=Now();
                            var b=Basket.At(id);
                            if (pg)
                            {
                                await using var cmd = new NpgsqlCommand(refill ? "select shop.refill($1,$2,$3)" :
                                    "select shop.checkout($1,$2,$3,$4,$5)",connections[lane]);
                                if (!refill) cmd.Parameters.Add(new NpgsqlParameter<int>{TypedValue=id});
                                foreach(int sku in new[]{b.A,b.B,b.C}) cmd.Parameters.Add(new NpgsqlParameter<int>{TypedValue=sku});
                                if(!refill) cmd.Parameters.Add(new NpgsqlParameter<int>{TypedValue=b.Price});
                                await cmd.ExecuteNonQueryAsync();
                            }
                            else if(width==1)
                            {
                                var result=await clients[lane].CommandAsync(new {op="atomic",commands=b.Commands(refill)});
                                if(result.GetProperty("applied").GetInt32()!=(refill?3:8)) throw new Exception("Incomplete write");
                            }
                            else
                            {
                                var group=new PulseWrite[width];
                                for(int k=0;k<width;k++) group[k]=PulseWrite.Atomic(Basket.At(id+k).Commands(refill));
                                var results=await clients[lane].WritePipelineAsync(group);
                                foreach(var item in results)
                                    if (item.Value?.GetProperty("applied").GetInt32()!=(refill?3:8))
                                        throw new Exception(item.Error ?? "Incomplete write");
                            }
                            history.Add([refill?1:0,t,Now(),width]);
                        }
                        await Write(false);
                        rounds[lane]++;
                        if ((round+1)%Cycle!=0) continue;
                        await Write(true);
                        for (int k=0;k<width;k++)
                        {
                            var t=Now();
                            int paid;
                            if(pg)
                            {
                                await using var cmd=new NpgsqlCommand(Lookup,connections[lane]);
                                cmd.Parameters.AddWithValue("id",id+k);
                                paid=(int)(await cmd.ExecuteScalarAsync())!;
                            }
                            else
                            {
                                var reply=await clients[lane].ExecuteAsync(Lookup,new {id=id+k});
                                paid=reply[0].GetProperty("cents").GetInt32();
                            }
                            if (paid!=Basket.At(id+k).Price) throw new Exception("Payment lookup mismatch");
                            history.Add([2,t,Now(),1]);
                        }
                    }
                    return history;
                }
                var tasks=Enumerable.Range(0,rounds.Length).Select(Lane).Append(Maintenance()).ToArray();
                timer.Start();
                start.SetResult();
                samples=(await Task.WhenAll(tasks)).SelectMany(x=>x).ToArray();
            }
            finally
            {
                foreach(var c in clients)c.Dispose();
                foreach(var c in connections)await c.DisposeAsync();
            }
        }
        var cp = samples.Where(x=>x[0]==3).ToArray();
        var end = samples.Where(x=>x[0]!=3).Max(x=>x[2]);
        var orders = samples.Where(x=>x[0]==0).ToArray();
        bool During(double[] x) => cp.Any(c=>x[1]<c[2] && x[2]>c[1]);
        void Summary(string name,IEnumerable<double[]> subset)
        {
            var data=subset.ToArray();
            if(data.Length==0)return;
            var durations=data.Select(x=>x[2]-x[1]).Order().ToArray();
            double P(double p)=>durations[(int)Math.Ceiling(durations.Length*p)-1];
            Console.WriteLine($"metric {name} {data.Sum(x=>x[3])} {data.Length} {P(.5):F3} {P(.95):F3} {P(.99):F3} {durations.Last():F3}");
        }
        Summary("orders",orders);
        Summary("overlap",orders.Where(During));
        Summary("other",orders.Where(x=>!During(x)));
        Summary("restock",samples.Where(x=>x[0]==1));
        Summary("lookup",samples.Where(x=>x[0]==2));
        foreach(var c in cp)
            Console.WriteLine($"cut {c[1]:F2} {c[2]:F2} {orders.Where(x=>x[2]>=c[1] && x[2]<c[2]).Sum(x=>x[3])}");
        for(int i=0;i<4;i++)
        {
            double lo=i*step,hi=(i==3?end:(i+1)*step);
            Summary($"q{i+1}", orders.Where(x=>x[2]>lo && x[2]<=hi));
        }
        int count=rounds.Sum()*width;
        if(rounds.Length!=Buyers/width || rounds.Any(r=>r==0 || r%Cycle!=0) ||
            orders.Length*width!=count || samples.Where(x=>x[0]==1).Sum(x=>x[3])*Cycle!=count ||
            samples.Count(x=>x[0]==2)*Cycle!=count || cp.Length!=3 || cp.Any(x=>x[1]>=end))
            throw new Exception("Incomplete workload");
        Console.WriteLine($"throughput {count} {end:F3} {count*1000/end:F2}");
        // Every key is deterministic. A unique primary key, valid membership
        // and the exact expected count prove that no successful order is missing.
        async Task Verify(string table, string columns, int expected, Action<int[]> check)
        {
            int rows=0;
            var sql=$"select {columns} from shop.{table} order by id";
            if(pg)
            {
                await using var cmd=new NpgsqlCommand(sql,control);
                await using var reader=await cmd.ExecuteReaderAsync();
                var values=new int[reader.FieldCount];
                while(await reader.ReadAsync())
                {
                    for(int i=0;i<values.Length;i++)values[i]=reader.GetInt32(i);
                    check(values);
                    rows++;
                }
            }
            else
            {
                var fields=columns.Split(',');
                var values=new int[fields.Length];
                await foreach(var row in pool.StreamAsync<JsonElement>(sql,pageSize:1000))
                {
                    for(int i=0;i<fields.Length;i++)values[i]=row.GetProperty(fields[i]).GetInt32();
                    check(values);
                    rows++;
                }
            }
            if(rows!=expected)throw new Exception($"Bad {table} count {rows} vs {expected}");
            Console.WriteLine($"verified {table} {rows}");
        }
        Basket Expected(int id)
        {
            if(id<1 || (id-1)/Buyers>=rounds[(id-1)%Buyers/width]) throw new Exception("Unexpected order");
            return Basket.At(id);
        }
        await Verify("inventory","id,qty",264,v=>{
            if(v[0] is <1 or >264 || v[1]!=Opening)throw new Exception("Inventory drift");
        });
        await Verify("sales","id,customer,cents",count,v=>{
            if(v[1]!=v[0]%4096 || v[2]!=Expected(v[0]).Price)throw new Exception("Bad order");
        });
        await Verify("lines","id,saleid,sku,qty",count*3,v=>{
            var b=Expected(v[1]);
            int pos=v[0]-(v[1]*3-2);
            if(pos is <0 or >2 || v[2]!=(pos==0?b.A:pos==1?b.B:b.C) || v[3]!=(pos==1?2:1))
                throw new Exception("Bad order line");
        });
        await Verify("payments","id,saleid,cents",count,v=>{
            if(v[0]!=v[1]+100000000 || v[2]!=Expected(v[1]).Price)throw new Exception("Bad payment");
        });
        if(pg)await fixture.Verify(cs,"after");
        Console.WriteLine("store verified");
    }
}

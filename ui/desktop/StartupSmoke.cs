using System.Diagnostics;
using System.Net.Http.Json;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;

namespace PulseDB.Studio;

// Opt-in because it builds a substantial WAL. The --smoke-test root is always
// disposable. No user-supplied database or connection catalog is accepted.
public partial class MainWindow
{
    async Task ExerciseStartup()
    {
        var folder = Path.Combine(root, "large-startup.db");
        var password = Guid.NewGuid().ToString("N");
        var output = Environment.GetEnvironmentVariable("PULSE_STUDIO_TEST_OUTPUT");
        var profile = new Connection(Guid.NewGuid(), "Startup sample", "admin", folder, 0, Palette[0]);
        async Task Capture(Workspace tab, string name)
        {
            if (output == null) return;
            await Task.Delay(150);
            using var file = File.Create(Path.Combine(output, name + ".png"));
            await tab.View.CoreWebView2.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, file);
        }
        async Task<HttpClient> Client(Uri address)
        {
            var client = new HttpClient { BaseAddress = address };
            using var login = await client.PostAsJsonAsync("/login", new { user = "admin", password });
            var token = (await login.Content.ReadFromJsonAsync<JsonElement>()).GetProperty("token").GetString();
            client.DefaultRequestHeaders.Authorization = new("Bearer", token);
            return client;
        }
        static async Task<JsonElement> RunCommand(HttpClient client, object q)
        {
            using var reply = await client.PostAsJsonAsync("/api", q);
            var data = await reply.Content.ReadFromJsonAsync<JsonElement>();
            if (!data.TryGetProperty("ok", out var value)) throw new Exception("Fixture command failed: " + data.GetProperty("error"));
            return value;
        }

        await Server.Create(folder, password, true);
        try
        {
            var wal = Path.Combine(folder, "pulse.wal");
            int id = 0;
            await using (var seed = new Server())
            {
                await seed.Start(profile with { CheckpointMiB = 0 });
                await seed.Opening;
                using var client = await Client(seed.Address);
                var stats = await RunCommand(client, new { op = "write_stats" });
                if (stats.GetProperty("automatic").GetProperty("config").GetProperty("wal_bytes").ValueKind != JsonValueKind.Null)
                    throw new Exception("Manual checkpoint setting ignored.");
                await RunCommand(client,new { op="sql", sql="CREATE TABLE retail.samples(id int primary key, label text, qty int, details text)" });
                var text = new string('x', 512);
                while (new FileInfo(wal).Length < (192L << 20))
                {
                    if (id > 500000) throw new Exception("Fixture WAL did not grow.");
                    var rows = Enumerable.Range(0,512).Select(i=>new {id=++id,label="Sample "+i,qty=i,details=text}).ToArray();
                    await RunCommand(client, new { op="insert_many",table="retail.samples",rows });
                }
                Console.Error.WriteLine($"Seeded {id} rows, {new FileInfo(wal).Length} WAL bytes");
                await Open(profile);
                await Until(active!, "document.querySelector('.startup-panel[data-stage=failed] [role=alert]') && document.querySelector('.signin .primary:disabled')");
                await CloseWorkspace(active!);
            }
            // Disconnect during recovery must release ownership without rotating.
            var length = new FileInfo(wal).Length;
            await using (var interrupted = new Server())
            {
                await interrupted.Start(profile);
                if (interrupted.Ready) throw new Exception("Early startup signal missing.");
            }
            if (new FileInfo(wal).Length != length || Directory.EnumerateFiles(folder, "*.active").Any())
                throw new Exception("Cancelled startup changed the store.");

            testProfile = profile;
            Vault.Save(profile, password);
            var watch = Stopwatch.StartNew();
            await Open(profile);
            var tab = active!;
            await Until(tab, "document.querySelector('#password:enabled') && document.querySelector('#use-saved:disabled') && document.querySelector('.startup-panel[data-stage=replay] progress')");
            Console.Error.WriteLine($"Login form during replay at {watch.ElapsedMilliseconds} ms");
            await tab.View.ExecuteScriptAsync($"document.querySelector('#password').value='{password}';document.querySelector('form').requestSubmit()");
            await Capture(tab, "startup-recovery");
            await tab.Opening.WaitAsync(TimeSpan.FromMinutes(3));
            Console.Error.WriteLine($"Ready at {watch.ElapsedMilliseconds} ms");
            await Until(tab, "document.querySelector('#use-saved:enabled') && document.querySelector('.startup-panel[data-stage=ready]')");
            if (await tab.View.ExecuteScriptAsync($"document.querySelector('#password').value === '{password}'") != "true")
                throw new Exception("Input lost during startup.");
            await tab.View.ExecuteScriptAsync("document.querySelector('#password').value='';document.querySelector('.startup-panel .quiet').click()");
            await Until(tab, "document.querySelector('.startup-report[open]')?.textContent.includes('128 MiB')");
            await Capture(tab,"startup-diagnostics");
            await tab.View.ExecuteScriptAsync("document.querySelector('.startup-report').close();document.querySelector('#use-saved').click()");
            await Until(tab, "document.querySelector('.tree [title=\"retail.samples\"]:enabled') && document.querySelector('.tool-groups button:last-child:enabled')");
            await tab.View.ExecuteScriptAsync("document.querySelector('.tool-groups button:last-child').click()");
            await Until(tab, "document.querySelector('[aria-label=Writes]:enabled')");
            await tab.View.ExecuteScriptAsync("document.querySelector('[aria-label=Writes]').click()");
            await Until(tab, "document.querySelector('.writes .startup-panel[data-stage=ready]')");
            using (var client = await Client(tab.Address))
            {
                for (int attempt=0;;attempt++)
                {
                    var automatic = (await RunCommand(client, new {op="write_stats"})).GetProperty("automatic");
                    if (automatic.GetProperty("rotations").GetInt64() > 0) break;
                    if (attempt > 600) throw new Exception("No automatic checkpoint.");
                    await Task.Delay(200);
                }
            }
            await CloseWorkspace(tab);
            watch.Restart();
            await Open(profile);
            tab=active!;
            await tab.Opening.WaitAsync(TimeSpan.FromMinutes(2));
            await Until(tab, "document.querySelector('.startup-panel[data-stage=ready]')");
            Console.Error.WriteLine($"Login ready after automatic checkpoint at {watch.ElapsedMilliseconds} ms");
            await tab.View.ExecuteScriptAsync("document.querySelector('.startup-panel .quiet').click()");
            await Until(tab, "document.querySelector('.startup-report[open]')?.textContent.includes('Loaded')");
            using var check = await Client(tab.Address);
            var count = await RunCommand(check,new {op="sql",sql="SELECT COUNT(*) AS n FROM retail.samples"});
            if(count[0].GetProperty("n").GetInt32()!=id) throw new Exception("Row count changed across restart.");
        }
        finally
        {
            foreach(var tab in workspaces.ToList()) await CloseWorkspace(tab);
            if (Path.GetDirectoryName(Path.GetFullPath(folder)) == Path.TrimEndingDirectorySeparator(root)
                && Path.GetFileName(root).StartsWith("pulsedb-studio-", StringComparison.Ordinal)
                && Directory.Exists(folder)) Directory.Delete(folder,true);
        }
    }
}

using System.IO;
using System.Net.Http;
using System.Net.Http.Json;
using System.Text.Json;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using Microsoft.Web.WebView2.Core;

namespace PulseDB.Studio;

// Exercise the published WinExe with disposable profiles and stores, never the user's catalog.
public partial class MainWindow
{
    internal void ConfigureSmokeTest()
    {
        smokeMode = true;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Left = -8000;
        Top = -8000;
        ShowInTaskbar = false;
        Loaded += async (_, _) =>
        {
            int code = 1;
            try
            {
                if (Environment.GetEnvironmentVariable("PULSE_STUDIO_TEST_STARTUP") == "1")
                    await ExerciseStartup();
                else await Exercise();
                code = 0;
            }
            catch (Exception ex) { Console.Error.WriteLine(ex); }
            finally
            {
                finished = true;
                DisposeTray();
                if (testProfile != null) Vault.Forget(testProfile);
                foreach (var tab in workspaces.ToList()) await CloseWorkspace(tab);
                Application.Current.Shutdown(code);
            }
        };
    }

    Connection? testProfile;
    static async Task Until(Workspace tab, string condition)
    {
        for (int i = 0; i < 120; i++)
        {
            if (await tab.View.ExecuteScriptAsync("!!(" + condition + ")") == "true") return;
            await Task.Delay(100);
        }
        throw new TimeoutException("Timed out waiting for " + condition);
    }

    static async Task CheckOrbitWindow()
    {
        for (int i = 0; i < 120; i++)
        {
            var popup = Application.Current.Windows.OfType<Window>().FirstOrDefault(w => w.Title.StartsWith("MCP Orbit · "));
            if (popup?.Content is Microsoft.Web.WebView2.Wpf.WebView2 browser && browser.CoreWebView2 != null &&
                await browser.ExecuteScriptAsync("document.querySelector('.oc-status')?.textContent === 'Listening' && getComputedStyle(document.querySelector('.orbit-view')).display === 'grid'") == "true")
            {
                if (browser.CoreWebView2.Settings.IsWebMessageEnabled) throw new Exception("Orbit must not have a desktop bridge.");
                await browser.ExecuteScriptAsync("document.querySelector('[title=\"Close Orbit\"]').click()");
                for (int j = 0; j < 50 && popup.IsVisible; j++) await Task.Delay(100);
                if (popup.IsVisible) throw new Exception("Orbit window did not close.");
                return;
            }
            await Task.Delay(100);
        }
        throw new TimeoutException("MCP Orbit did not open with Studio styles and a live session monitor.");
    }

    static async Task SignIn(Workspace tab, string password)
    {
        await Until(tab, "document.getElementById('password') && document.querySelector('.signin .primary:enabled')");
        await tab.View.ExecuteScriptAsync($"document.querySelector('#password').value='{password}';document.querySelector('form').requestSubmit()");
        await Until(tab, "document.querySelector('nav')");
    }

    async Task Exercise()
    {
        await AzurePublishChecks.Run();
        var zip = AzureFunctions.Package(AzureFunctions.Definition("GetOrders", "SELECT id\nFROM test.orders\nWHERE id = @p1\nLIMIT 100;"));
        using (var file = new System.IO.Compression.ZipArchive(new MemoryStream(zip)))
        {
            if (file.Entries.Count != 5 || file.GetEntry("pulse.cjs") == null || file.GetEntry("index.js") == null ||
                file.GetEntry("host.json") == null || file.GetEntry("package.json") == null)
                throw new InvalidDataException("Invalid Azure package");
            using var query = JsonDocument.Parse(file.GetEntry("query.json")!.Open());
            if (query.RootElement.GetProperty("parameters")[0].GetString() != "p1")
                throw new InvalidDataException("Missing filter binding");
        }
        try
        {
            AzureFunctions.Definition("Bad", "SELECT * FROM test.orders; DELETE FROM test.orders ALL\nLIMIT 10");
            throw new InvalidDataException("Unexpected script accepted");
        }
        catch (AzureFunctions.PublishError) { }
        var pastedUrl = PostgresSource.Parse("postgresql://test%40example:a%3Bb%3D%40%2B@pg.example.org:5544/test%20db?sslmode=require&channel_binding=require");
        var pastedNet = PostgresSource.Parse("Host=pg.example.org;Database=test db;User ID=test@example;Password='a;b=@+';Channel Binding=Require;Pooling=true");
        if (pastedUrl.Password != "a;b=@+" || pastedNet.Password != pastedUrl.Password || pastedNet.Login != pastedUrl.Login ||
            pastedNet.Port != 5432 || pastedUrl.Port != 5544 || pastedUrl.Database != pastedNet.Database ||
            !pastedNet.RequireBinding || !pastedUrl.RequireBinding) throw new Exception("PostgreSQL paste mismatch.");
        if (Connection.Resolve("https://db.example.org:9443", 0).Port != 9443 ||
            Connection.Resolve("db.example.org", 0).Scheme != "https")
            throw new Exception("Invalid public endpoint.");
        foreach (var invalid in new[] {"http://db.example.org","https://user:pass@db.example.org","https://db.example.org/api"}) {
            try { Connection.Resolve(invalid, 0); throw new Exception("Unsafe URL accepted."); }
            catch (ArgumentException) { }
        }
        var password = Guid.NewGuid().ToString("N");
        string? shots = Environment.GetEnvironmentVariable("PULSE_STUDIO_TEST_OUTPUT");
        void Capture(Window window, string name)
        {
            if (shots == null) return;
            window.UpdateLayout();
            var content = window is DeploymentWindow ? (FrameworkElement)window : (FrameworkElement)window.Content;
            var bmp = new RenderTargetBitmap((int)content.ActualWidth, (int)content.ActualHeight, 96, 96, PixelFormats.Pbgra32);
            bmp.Render(window);
            var encoder = new PngBitmapEncoder();
            encoder.Frames.Add(BitmapFrame.Create(bmp));
            using var file = File.Create(Path.Combine(shots, name + ".png"));
            encoder.Save(file);
        }
        var target = new SshDeployment("db.example.org", "operator", 22, false, "retail", 7580, 8080, "pulsedb");
        foreach (var bad in new[] { target with { Host = "-oProxyCommand" }, target with { User = "root;exit" },
            target with { Database = "../escape" }, target with { Http = 7580 }, target with { Native = 22 } })
        {
            try { bad.Command(); throw new Exception("Invalid deployment input accepted."); }
            catch (ArgumentException) { }
        }
        foreach (var plan in new[] { target, target with { Windows = true } })
        {
            var script = plan.Script(true, new string('a',64), "x86_64");
            if (!script.Contains("--database") || script.Contains("__SERVICE__") ||
                !script.Contains("PULSE_HEALTHY") || !plan.Command().ArgumentList.Contains("StrictHostKeyChecking=yes"))
                throw new Exception("Incomplete deployment plan.");
            if (shots != null) File.WriteAllText(Path.Combine(shots, plan.Windows ? "deploy-test.ps1" : "deploy-test.sh"),script);
        }
        var deployment = new DeploymentWindow(this) { WindowStartupLocation=WindowStartupLocation.Manual,
            Left=-8000, Top=-8000, ShowInTaskbar=false };
        deployment.Show();
        deployment.Host.Text = target.Host;
        deployment.Login.Text = target.User;
        deployment.Database.Text = target.Database;
        deployment.WindowsTarget.IsChecked = true;
        if (deployment.Deploy.IsEnabled || deployment.Secrets.IsEnabled || deployment.Package.IsVisible)
            throw new Exception("Deployment must require a successful host check.");
        Capture(deployment, "deploy-ssh");
        deployment.Close();
        if (shots != null)
        {
            // Use illustrative profiles. Keep real Windows paths out of documentation.
            var demo = new Connection(Guid.NewGuid(), "Retail sandbox", "admin", @"C:\PulseDB\Retail", 0, Palette[0]);
            var remote = new Connection(Guid.NewGuid(), "Analytics", "observer", "", 443, Palette[1], "https://db.example.org");
            profiles.AddRange([demo,remote]);
            Edit(remote);
            ServerHost.Text = remote.Host;
            Port.Clear();
            if (ReadAddress() != remote.Address) throw new Exception("URL profile mismatch.");
            Capture(this, "https");
            ThemeClick(this,new RoutedEventArgs());
            Capture(this, "connections-light");
            ThemeClick(this,new RoutedEventArgs());
            Edit(demo);
            Offline.IsExpanded = true;
            Capture(this, "offline");
            profiles.Clear();
            Edit(null);
        }
        SampleClick(this, new RoutedEventArgs());
        var oldProfile = JsonSerializer.Deserialize<Connection>("""{"Name":"legacy","Port":0}""");
        if (oldProfile?.CheckpointMiB != 128 || CheckpointSize.Text != "128")
            throw new Exception("Legacy profiles must use the automatic checkpoint default.");
        CheckpointSize.Text = "-1";
        try { ReadFields(); throw new Exception("Negative checkpoint size accepted."); }
        catch (ArgumentException) { }
        CheckpointSize.Text = "64";
        if (LargeScanCache.IsChecked == true) throw new Exception("New profiles should use the default cache.");
        LargeScanCache.IsChecked = true;
        if (AdaptiveCommit.IsChecked == true) throw new Exception("New profiles should use default commit settings.");
        AdaptiveCommit.IsChecked = true;
        Secret.Password = Confirm.Password = password;
        await Run("Connecting…", () => Apply(true));
        if (active == null) throw new Exception(Feedback.Text);
        var first = active!;
        testProfile = first.Profile;
        if (!catalog.Read().Any(p => p.Id == testProfile.Id && p.CheckpointMiB == 64))
            throw new Exception("Checkpoint size did not persist.");
        await Until(first, "document.querySelector('.startup-panel[data-stage=ready]')");
        await first.View.ExecuteScriptAsync("document.querySelector('.startup-panel .quiet').click()");
        await Until(first, "document.querySelector('.startup-report[open]')?.textContent.includes('64 MiB')");
        await first.View.ExecuteScriptAsync("document.querySelector('.startup-report').close()");
        if (!testProfile.LargeScanCache || !catalog.Read().Any(p => p.Id == testProfile.Id && p.LargeScanCache))
            throw new Exception("Local analytics setting did not persist.");
        if (!testProfile.AdaptiveCommit || !catalog.Read().Any(p => p.Id == testProfile.Id && p.AdaptiveCommit))
            throw new Exception("Local group commit setting did not persist.");
        await Until(first,"document.querySelector('[name=remember]')");
        await first.View.ExecuteScriptAsync("document.querySelector('[name=remember]').click()");
        await SignIn(first, password);
        if (Vault.Read(first.Profile) != password || Vault.Read(first.Profile with {User="other"}) != null)
            throw new Exception("Saved credential scope mismatch.");
        await Until(first, "document.querySelector('.tree [title=\"retail.orders\"]:enabled')");
        await first.View.ExecuteScriptAsync("document.querySelector('.session-toggle').click()");
        await Until(first,"document.querySelector('.sessions .orbit-launch')");
        await first.View.ExecuteScriptAsync("document.querySelector('.sessions .orbit-launch').click()");
        await CheckOrbitWindow();
        await first.View.ExecuteScriptAsync("document.querySelector('.session-toggle').click()");
        await first.View.ExecuteScriptAsync("document.querySelector('.tree [title=\"retail.orders\"]').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true}))");
        await Until(first, "document.querySelector('.table-menu')?.textContent.includes('Integration builder')");
        await first.View.ExecuteScriptAsync("[...document.querySelectorAll('.table-menu button')].find(x=>x.textContent.includes('Integration builder')).click()");
        await Until(first, "document.querySelector('.ig-code')?.textContent.includes('PulseContext')");
        await first.View.ExecuteScriptAsync("[...document.querySelectorAll('.ig-fields label')].find(x=>x.textContent.includes('originalrequest'))?.querySelector('input:checked')?.click()");
        await Until(first, "document.querySelector('.ig-code')?.textContent.includes('FromSqlRaw')");
        await first.View.ExecuteScriptAsync("[...document.querySelectorAll('.ig-tabs button')].find(x=>x.textContent.includes('Azure Functions')).click()");
        await Until(first, "document.querySelector('.ig-azure')?.textContent.includes('Use Azure CLI') && document.querySelector('.ig-azure button.primary').disabled");
        await first.View.ExecuteScriptAsync("document.querySelector('.ig-foot button').click()");
        await Until(first, "!document.querySelector('.integration')");
        await first.View.ExecuteScriptAsync("document.querySelector('[aria-label=\"Find tables and tools\"]').click()");
        await Until(first, "document.querySelector('.finder[open] .finder-list')?.textContent.includes('retail.orders')");
        await first.View.ExecuteScriptAsync("document.querySelector('.finder[open]').close()");
        await first.View.ExecuteScriptAsync("document.querySelector('[aria-label=\"Compare schemas\"]').click()");
        await Until(first, "document.querySelector('.finder[open] select')?.options.length>0");
        await first.View.ExecuteScriptAsync("document.querySelector('.finder[open]').close()");
        if (!ImportPg.IsVisible) throw new Exception("Missing transfer action.");
        _ = Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.ApplicationIdle, new Action(() =>
        {
            var dialog = OwnedWindows.OfType<Window>().Single();
            dialog.Height = 970;
            var destination = (System.Windows.Controls.TextBox)dialog.FindName("ImportDestination");
            destination.Text = "Demo-store";
            if (destination.Text != "demo_store") throw new Exception("Invalid import name correction.");
            foreach (var invalid in new[] { "9invalid", "_test", "x$bad", new string('a', 65) })
            {
                destination.Text = invalid;
                if (destination.Text != "demo_store") throw new Exception("Invalid destination accepted.");
            }
            destination.Text = new string('a', 64);
            if (destination.Text.Length != 64) throw new Exception("Valid destination rejected.");
            destination.Text = "demo_store";
            Capture(dialog, "import");
            var meter = (ImportProgress)dialog.FindName("ImportProgress");
            meter.Begin();
            var sample = new { stage = "copy", table = 4, tables = 7, source = "public.Orders", target = "public_orders",
                batches = 80, rows = 81920, scanned = 81920, tableRows = 32768, estimate = 65536, remaining = 25500, bytes = 95143312 };
            meter.Update(JsonSerializer.SerializeToElement(sample));
            System.Threading.Thread.Sleep(1100);
            meter.Update(JsonSerializer.SerializeToElement(sample with { stage = "readback" }));
            if (meter.Children.OfType<System.Windows.Controls.ProgressBar>().Single().Value != 50 ||
                !meter.Children.OfType<System.Windows.Controls.TextBlock>().Any(x => x.Text.Contains("left in phase")))
                throw new Exception("Import progress or ETA missing.");
            dialog.UpdateLayout();
            destination.BringIntoView();
            Capture(dialog, "import-progress");
            meter.Finish(true);
            dialog.Close();
        }));
        ImportClick(this, new RoutedEventArgs());
        Display(null);
        Edit(null);
        Alias.Text = "Analytics";
        Create.IsChecked = true;
        Folder.Text = Path.Combine(root, "analytics.db");
        Secret.Password = Confirm.Password = password;
        await Apply(true);
        var second = active!;
        await SignIn(second, password);
        ThemeClick(this, new RoutedEventArgs());
        await Until(first,"document.documentElement.dataset.theme==='light'");
        await Until(second,"document.documentElement.dataset.theme==='light'");
        await Until(second,"document.querySelector('.tool-groups')?.children.length===4");
        if (!File.Exists(Path.Combine(root,"light-mode"))) throw new Exception("Theme preference missing");
        ThemeClick(this, new RoutedEventArgs());
        await Until(first,"document.documentElement.dataset.theme==='dark'");
        await Until(second,"document.documentElement.dataset.theme==='dark'");
        if (first.Address == second.Address) throw new Exception("Expected two servers.");
        Display(null);
        Edit(null);
        Alias.Text = "Retail observer";
        if (Managed.Children.Count != 2 || first.NativeAddress == null) throw new Exception("Missing managed endpoints.");
        Port.Text = first.NativeAddress.Split(':').Last();
        try { ReadPort(); throw new Exception("Native port was accepted as an HTTP port."); }
        catch (ArgumentException ex) when (ex.Message.Contains(first.Address.Port.ToString())) { }
        Port.Text = first.Address.Port.ToString();
        await Apply(false);
        var saved = new Catalog(root).Read();
        if (!saved.SequenceEqual(profiles) || saved.Count != 3 ||
            File.ReadAllText(Path.Combine(root, "connections.json")).Contains(password))
            throw new Exception("Profile round-trip failed.");
        if (shots != null)
        {
            UpdateLayout();
            var bmp = new RenderTargetBitmap((int)Body.ActualWidth, (int)((FrameworkElement)Content).ActualHeight, 96, 96, PixelFormats.Pbgra32);
            bmp.Render(this);
            var encoder = new PngBitmapEncoder();
            encoder.Frames.Add(BitmapFrame.Create(bmp));
            using var file = File.Create(Path.Combine(shots, "manager.png"));
            encoder.Save(file);
        }
        await Open(saved.Last());
        var attached = active!;
        await SignIn(attached, password);
        await Until(attached, "document.querySelector('.tree [title=\"retail.orders\"]:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.tutorial-library').click()");
        await Until(attached, "document.querySelectorAll('.guide-library[open] .guide-groups button').length===14");
        await attached.View.ExecuteScriptAsync("document.querySelector('.guide-groups [aria-current]').click()");
        await Until(attached, "document.querySelector('.guide-card .primary') && document.querySelector('.guide-ring')?.offsetWidth>0");
        await attached.View.ExecuteScriptAsync("document.querySelector('.guide-card .primary').click()");
        await Until(attached, "document.querySelector('.guide-example code')?.textContent.includes('retail.orders')");
        await Until(attached, "document.querySelectorAll('.guide-jump option').length >= 16 && document.querySelector('.guide-detail summary')");
        await attached.View.ExecuteScriptAsync("document.querySelector('[aria-label=\"Exit tutorial\"]').click()");
        await Until(attached, "!document.querySelector('.guide-card')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.tree [title=\"retail.orders\"]').click()");
        await Until(attached, "document.querySelector('.fk-value') && document.querySelector('nav button:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('[data-guide=save-editor-view]').click()");
        await Until(attached, "document.querySelector('.view-dialog[open] pre')?.textContent.includes('retail.orders')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.view-dialog button[aria-label=Close]').click()");
        await Until(attached, "!document.querySelector('.view-dialog')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.fk-value').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,clientX:440,clientY:440}))");
        await Until(attached, "document.querySelector('.fk-menu .delete-text:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.fk-menu .delete-text').click()");
        await Until(attached, "document.querySelector('dialog.cascade[open] .impact-scroll tbody td')");
        await attached.View.ExecuteScriptAsync("document.querySelector('[title=\"Close cascade preview\"]').click()");
        await Until(attached, "!document.querySelector('dialog.cascade')");
        await attached.View.ExecuteScriptAsync("Array.from(document.querySelectorAll('.out-tabs button')).find(b=>b.textContent==='Compare').click()");
        await Until(attached, "document.querySelector('.compare')?.textContent.includes('No changes since the baseline')");
        await attached.View.ExecuteScriptAsync("document.querySelector('[title=\"Remove baseline\"]').click()");
        await Until(attached, "document.querySelector('.output:not([hidden]) .fk-value')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.fk-value').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,clientX:440,clientY:440}))");
        await Until(attached, "document.querySelector('.fk-menu button:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.fk-menu button').click()");
        await Until(attached, "Array.from(document.querySelectorAll('.output:not([hidden]) .cell')).some(x=>x.textContent==='Jānis')");
        await Until(attached, "document.querySelector('.tool-groups button:last-child:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('.tool-groups button:last-child').click()");
        await Until(attached, "document.querySelector('[aria-label=Sessions]:enabled')");
        await attached.View.ExecuteScriptAsync("document.querySelector('[aria-label=Sessions]').click()");
        await Until(attached, "document.querySelectorAll('.session-table tbody tr').length===2");
        await CloseWorkspace(attached);
        await Server.Check(first.Address);
        Display(first);
        await Until(first, "document.querySelector('nav')");
        await first.View.ExecuteScriptAsync("document.querySelector('.tool-groups button:last-child').click()");
        await Until(first, "document.querySelectorAll('.trend').length===6");
        using var client = new HttpClient { BaseAddress = first.Address };
        var login = await client.PostAsJsonAsync("/login", new { user = "admin", password });
        var token = (await login.Content.ReadFromJsonAsync<JsonElement>()).GetProperty("token").GetString();
        client.DefaultRequestHeaders.Authorization = new("Bearer", token);
        var sessions = await client.PostAsJsonAsync("/api", new { op = "sessions" });
        if ((await sessions.Content.ReadFromJsonAsync<JsonElement>()).GetProperty("ok").GetProperty("sessions").GetArrayLength() != 2)
            throw new Exception("Disconnected workspace is still listed.");
        await first.View.ExecuteScriptAsync("const interval=document.querySelector('.telemetry select');interval.value='1';interval.dispatchEvent(new Event('change',{bubbles:true}))");
        for (var i = 0; i < 24; i++)
        {
            var result = await client.PostAsJsonAsync("/api", new { op = "sql",
                sql = $"INSERT INTO retail.orders (id, customerid, status, total) VALUES ({100+i}, 1, 'Pending', 10)" });
            if (!(await result.Content.ReadFromJsonAsync<JsonElement>()).TryGetProperty("ok", out _))
                throw new Exception("Test write failed.");
            await Task.Delay(100 + (i % 7) * 90);
        }
        await Until(first, "document.querySelector('.trend output').textContent!=='—' && document.querySelector('.trend path[fill=none]').getAttribute('d').length>0");
        await Until(first, "document.querySelector('.trend:nth-child(3) circle')");
        if (shots != null)
        {
            using var file = File.Create(Path.Combine(shots, "monitor.png"));
            await first.View.CoreWebView2.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, file);
        }
        await first.View.ExecuteScriptAsync("document.querySelector('.telemetry button').click()");
        await Until(first, "document.querySelector('.telemetry strong').textContent==='Paused'");
        await first.View.ExecuteScriptAsync("document.querySelector('.telemetry button').click()");
        await Until(first, "document.querySelector('.telemetry strong').textContent==='Live'");
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-bell').click()");
        await Until(first, "document.querySelector('.alert-center[open] button[type=submit]:enabled')");
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-rule input').click()");
        await first.View.ExecuteScriptAsync("""
            const idle=document.querySelectorAll('.alert-rule')[2];
            idle.querySelector('input').click();
            const field=idle.querySelector('input[type=number]');
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'1');
            field.dispatchEvent(new Event('input',{bubbles:true}));
            """);
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-center button[type=submit]').click()");
        await Until(first, "document.querySelector('.alert-center').textContent.includes('Sessions checked')");
        var rules = Directory.GetFiles(Path.Combine(root,"Alerts"),"*.json").Single();
        if (JsonSerializer.Deserialize<int[]>(File.ReadAllText(rules))?[0] != 1)
            throw new Exception("Alert rule was not saved locally.");
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-center').close()");
        await CloseWorkspace(second);
        StartTray();
        Close();
        if (IsVisible) throw new Exception("Tray close failed.");
        await client.PostAsJsonAsync("/api", new { op = "begin" });
        await Task.Delay(1300);
        for (int i=0; i<12 && testNotices.Count==0; i++) { await SampleTray(); await Task.Delay(300); }
        await SampleTray();
        if (testNotices.Count!=1 || !testNotices[0].Contains("Idle transaction"))
            throw new Exception("Expected a single background idle transaction notification.");
        await client.PostAsJsonAsync("/api", new { op = "rollback" });
        RestoreStudio();
        await StopTray();
        await CloseWorkspace(first);
        var backup = Path.Combine(root, "verified-backup");
        var restore = Path.Combine(root, "verified-restore");
        var compact = Path.Combine(root, "verified-compact");
        var migrationStore = Path.Combine(root, "migration-store");
        await Server.Create(migrationStore, password, false);
        var manager = new MigrationManager(this, migrationStore);
        manager.Show();
        manager.Password.Password = password;
        async Task RunMigration(string action, string? location = null)
        {
            if (!await manager.Run(action, location)) throw new Exception(action + " failed: " + manager.Status.Text);
        }
        try
        {
            await RunMigration("history");
            manager.Plan.Text = """
                {"version":1,"name":"orders","statements":["CREATE DATABASE shop","CREATE TABLE shop.orders(id INT PRIMARY KEY, ref TEXT)"]}
                """;
            await RunMigration("preview");
            if (manager.Approve.IsEnabled) throw new Exception("Preview enabled approval.");
            await RunMigration("simulate");
            await RunMigration("apply", Path.Combine(root, "before-orders"));
            if (manager.History.Items.Count != 1) throw new Exception("Migration missing.");
            manager.Plan.Text = """
                {
                  "version": 2,
                  "name": "order_delivery",
                  "statements": [
                    "ALTER TABLE shop.orders ADD COLUMN delivery TEXT NOT NULL DEFAULT 'standard'",
                    "CREATE INDEX by_delivery ON shop.orders(delivery)"
                  ]
                }
                """;
            await RunMigration("preview");
            await RunMigration("simulate");
            if (!manager.Approve.IsEnabled || !manager.Review.Text.Contains("delivery")) throw new Exception("Simulation result missing.");
            manager.LocationText.Text = @"C:\PulseDB\Retail";
            Capture(manager, "migrations");
            manager.Plan.AppendText(" ");
            if (manager.Approve.IsEnabled) throw new Exception("Stale approval.");
            manager.Plan.Text = """{"version":2,"name":"broken","statements":["ALTER TABLE shop.missing ADD COLUMN z INT"]}""";
            if (await manager.Run("simulate") || manager.Approve.IsEnabled) throw new Exception("Bad simulation accepted.");
            await RunMigration("history");
            if (manager.History.Items.Count != 1) throw new Exception("Simulation changed the store.");
        }
        finally { manager.Close(); }
        if (Environment.GetEnvironmentVariable("PULSE_STUDIO_EF_TEST_PROJECT") is string project)
        {
            var efStore = Path.Combine(root, "ef-store");
            await Server.Create(efStore, password, false);
            var ef = new MigrationManager(this, efStore);
            ef.Show();
            ef.Password.Password = password;
            async Task SelectTarget(int index)
            {
                ef.Targets.SelectedIndex = index;
                for (int i = 0; i < 300 && !ef.IsEnabled; i++) await Task.Delay(50);
                if (ef.Approve.IsEnabled || !ef.IsEnabled) throw new Exception("Stale EF target approval.");
            }
            try
            {
                await ef.Discover(project);
                if (ef.Targets.Items.Count != 9 || !ef.Simulate.IsEnabled || !ef.Plan.IsReadOnly)
                    throw new Exception("EF discovery failed: " + ef.Status.Text);
                await SelectTarget(1);
                if (!await ef.Run("simulate") || !await ef.Run("apply", Path.Combine(root, "ef-before")))
                    throw new Exception("EF target failed: " + ef.Status.Text);
                if (ef.History.Items.Count != 2) throw new Exception("EF target ignored.");
                await SelectTarget(3);
                if (!await ef.Run("simulate") || !ef.Badge.Text.StartsWith("2 pending"))
                    throw new Exception("EF pending preview failed: " + ef.Status.Text);
                ef.LocationText.Text = @"C:\PulseDB\History";
                Capture(ef, "ef-migrations");
                await SelectTarget(0);
                if (ef.Simulate.IsEnabled || !ef.Status.Text.Contains("ahead")) throw new Exception("EF downgrade offered.");
                await SelectTarget(8);
                if (!await ef.Run("simulate") || !await ef.Run("apply", Path.Combine(root, "ef-after-two")))
                    throw new Exception("EF upgrade failed: " + ef.Status.Text);
                if (ef.History.Items.Count != 9 || !await ef.Run("preview") || ef.Simulate.IsEnabled)
                    throw new Exception("Expected all EF migrations applied.");
            }
            finally { ef.Close(); }
        }
        await Server.Maintain("check", first.Profile.Folder, password);
        await Server.Maintain("backup", first.Profile.Folder, password, backup);
        await Server.Maintain("restore", backup, password, restore);
        await Server.Maintain("compact", restore, password, compact);
        var broken = restore + "-zero-tail";
        await Server.Create(broken, password, false);
        var wal = Path.Combine(broken, "pulse.wal");
        await using (var stream = new FileStream(wal, FileMode.Append, FileAccess.Write))
            await stream.WriteAsync(new byte[64]);
        var originalWal = await File.ReadAllBytesAsync(wal);
        var previewRecovery = await Server.Maintain("recover", broken, password);
        if (!previewRecovery.Contains("Trailing zeros 64 bytes") || !previewRecovery.Contains("committed writes"))
            throw new Exception("Recovery preview missing data loss warning.");
        var recovered = broken + "-copy";
        await Server.Maintain("recover", broken, password, recovered);
        await Server.Maintain("check", recovered, password);
        var afterRecovery = await File.ReadAllBytesAsync(wal);
        if (!originalWal.SequenceEqual(afterRecovery))
            throw new Exception("Recovery modified the source log.");
        try { await Server.Maintain("restore", backup, password, restore); throw new Exception("Existing destination accepted."); }
        catch (ArgumentException) { }
        await Open(first.Profile);
        await Until(active!, "document.querySelector('#use-saved:enabled')");
        if (shots != null)
        {
            using var file = File.Create(Path.Combine(shots, "saved-login.png"));
            await active!.View.CoreWebView2.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, file);
        }
        await active!.View.ExecuteScriptAsync("document.querySelector('#use-saved').click()");
        await Until(active!, "document.querySelector('nav')");
        await Until(active!, "document.querySelector('.tree [title=\"retail.customers\"]:enabled')");
        await active!.View.ExecuteScriptAsync("document.querySelector('.tree [title=\"retail.customers\"]').click()");
        await Until(active!, "document.querySelector('.output:not([hidden]) .cell')");
        await active!.View.ExecuteScriptAsync("document.querySelector('.output:not([hidden]) .cell').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true}))");
        await Until(active!, "Array.from(document.querySelectorAll('.fk-menu button')).some(b=>b.textContent.includes('Trace related changes'))");
        await active!.View.ExecuteScriptAsync("Array.from(document.querySelectorAll('.fk-menu button')).find(b=>b.textContent.includes('Trace related changes')).click()");
        await Until(active!, "document.querySelector('.trace-dialog[open] .trace-head strong')?.textContent==='Ready'");
        await active!.View.ExecuteScriptAsync("Array.from(document.querySelectorAll('.trace-dialog button')).find(b=>b.textContent.includes('Stop trace')).click()");
        await Until(active!, "document.querySelector('.trace-dialog .trace-head strong')?.textContent==='Stopped'");
        await active!.View.ExecuteScriptAsync("document.querySelector('.trace-actions button').click()");
        await Until(active!, "document.querySelector('.trace-message')?.textContent==='Task saved locally'");
        // Confirm only this disposable workspace's save prompt.
        await active!.View.ExecuteScriptAsync("window.confirm=()=>true;Array.from(document.querySelectorAll('.trace-actions button')).find(b=>b.textContent.includes('Save execution')).click()");
        await Until(active!, "document.querySelector('.trace-message')?.textContent==='Execution saved locally'");
        await active!.View.ExecuteScriptAsync("location.reload()");
        await Until(active!, "document.querySelector('#use-saved')");
        await active!.View.ExecuteScriptAsync("document.querySelector('#use-saved').click()");
        await Until(active!, "document.querySelector('.trace-toggle')");
        await active!.View.ExecuteScriptAsync("document.querySelector('.trace-toggle').click()");
        await Until(active!, "document.querySelectorAll('.trace-library .trace-item').length===2");
        await active!.View.ExecuteScriptAsync("Array.from(document.querySelectorAll('.trace-library button')).find(b=>b.textContent.includes('Review')).click()");
        await Until(active!, "document.querySelector('.trace-dialog .trace-head strong')?.textContent==='Stopped'");
        await active!.View.ExecuteScriptAsync("location.reload()");
        await Until(active!, "document.querySelector('#use-saved')");
        await active!.View.ExecuteScriptAsync("document.querySelector('.saved-password .quiet').click()");
        await Until(active!, "!document.querySelector('#use-saved')");
        if (Vault.Read(first.Profile) != null) throw new Exception("Credential was not removed.");
        await CloseWorkspace(active!);
        foreach (var copy in new[] { backup, restore, compact })
            if (Path.GetDirectoryName(copy) == root) Directory.Delete(copy, true);
        // Only remove the two isolated test databases. WebView2 releases its own cache asynchronously.
        foreach (var item in saved.Where(p => p.Local))
            if (Path.GetDirectoryName(item.Folder) == root) Directory.Delete(item.Folder, true);
    }
}

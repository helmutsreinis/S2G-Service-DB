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
        WindowStartupLocation = WindowStartupLocation.Manual;
        Left = -8000;
        Top = -8000;
        ShowInTaskbar = false;
        Loaded += async (_, _) =>
        {
            int code = 1;
            try
            {
                await Exercise();
                code = 0;
            }
            catch (Exception ex) { Console.Error.WriteLine(ex); }
            finally
            {
                finished = true;
                foreach (var tab in workspaces.ToList()) await CloseWorkspace(tab);
                Application.Current.Shutdown(code);
            }
        };
    }

    static async Task Until(Workspace tab, string condition)
    {
        for (int i = 0; i < 120; i++)
        {
            if (await tab.View.ExecuteScriptAsync("!!(" + condition + ")") == "true") return;
            await Task.Delay(100);
        }
        throw new TimeoutException("Timed out waiting for " + condition);
    }

    static async Task SignIn(Workspace tab, string password)
    {
        await Until(tab, "document.getElementById('password')");
        await tab.View.ExecuteScriptAsync($"document.querySelector('#password').value='{password}';document.querySelector('form').requestSubmit()");
        await Until(tab, "document.querySelector('nav')");
    }

    async Task Exercise()
    {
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
            var content = (FrameworkElement)window.Content;
            var bmp = new RenderTargetBitmap((int)content.ActualWidth, (int)content.ActualHeight, 96, 96, PixelFormats.Pbgra32);
            bmp.Render(window);
            var encoder = new PngBitmapEncoder();
            encoder.Frames.Add(BitmapFrame.Create(bmp));
            using var file = File.Create(Path.Combine(shots, name + ".png"));
            encoder.Save(file);
        }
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
        Secret.Password = Confirm.Password = password;
        await Run("Connecting…", () => Apply(true));
        if (active == null) throw new Exception(Feedback.Text);
        var first = active!;
        await SignIn(first, password);
        await Until(first, "document.querySelector('.tree [title=\"retail.orders\"]:enabled')");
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
            Capture(dialog, "import");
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
        await attached.View.ExecuteScriptAsync("document.querySelector('.tree [title=\"retail.orders\"]').click()");
        await Until(attached, "document.querySelector('.fk-value') && document.querySelector('nav button:enabled')");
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
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-center button[type=submit]').click()");
        await Until(first, "document.querySelector('.alert-center').textContent.includes('Sessions checked')");
        var rules = Directory.GetFiles(Path.Combine(root,"Alerts"),"*.json").Single();
        if (JsonSerializer.Deserialize<int[]>(File.ReadAllText(rules))?[0] != 1)
            throw new Exception("Alert rule was not saved locally.");
        await first.View.ExecuteScriptAsync("document.querySelector('.alert-center').close()");
        await CloseWorkspace(second);
        await CloseWorkspace(first);
        var backup = Path.Combine(root, "verified-backup");
        var restore = Path.Combine(root, "verified-restore");
        var compact = Path.Combine(root, "verified-compact");
        await Server.Maintain("check", first.Profile.Folder, password);
        await Server.Maintain("backup", first.Profile.Folder, password, backup);
        await Server.Maintain("restore", backup, password, restore);
        await Server.Maintain("compact", restore, password, compact);
        try { await Server.Maintain("restore", backup, password, restore); throw new Exception("Existing destination accepted."); }
        catch (ArgumentException) { }
        await Open(saved[0]);
        await SignIn(active!, password);
        await CloseWorkspace(active!);
        foreach (var copy in new[] { backup, restore, compact })
            if (Path.GetDirectoryName(copy) == root) Directory.Delete(copy, true);
        // Only remove the two isolated test databases. WebView2 releases its own cache asynchronously.
        foreach (var item in saved.Where(p => p.Local))
            if (Path.GetDirectoryName(item.Folder) == root) Directory.Delete(item.Folder, true);
    }
}

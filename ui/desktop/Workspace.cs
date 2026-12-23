using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using System.IO;
using System.Net;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Windows;

namespace PulseDB.Studio;

// The editor is part of this executable. Only the authenticated data API uses the network.
internal sealed class Workspace(Connection profile, Server server, bool light) : IAsyncDisposable
{
    static readonly Assembly Assembly = typeof(Workspace).Assembly;
    public static readonly string Version = Assembly.GetName().Version!.ToString(3);
    public Connection Profile => profile;
    public Uri Address => server.Address;
    public string? NativeAddress => server.NativeAddress;
    public WebView2 View { get; } = new() { DefaultBackgroundColor = System.Drawing.Color.FromArgb(16, 20, 27) };
    public System.Windows.Controls.Button Tab { get; } = new() { Content = profile.Name, ToolTip = profile.Endpoint };
    readonly string nonce = Convert.ToBase64String(RandomNumberGenerator.GetBytes(24));
    string settingsRoot = "";

    public async Task Initialize(string root)
    {
        settingsRoot = Path.Combine(root, "Alerts");
        View.CreationProperties = new CoreWebView2CreationProperties
        {
            UserDataFolder = Path.Combine(root, "Runtime"),
            IsInPrivateModeEnabled = true, ProfileName = profile.Id.ToString("N")
        };
        await View.EnsureCoreWebView2Async();
        var core = View.CoreWebView2;
        var settings = core.Settings;
        settings.AreHostObjectsAllowed = false;
        settings.IsWebMessageEnabled = false;
        settings.AreDevToolsEnabled = false;
        settings.IsGeneralAutofillEnabled = false;
        settings.IsPasswordAutosaveEnabled = false;
        settings.IsStatusBarEnabled = false;
        settings.AreBrowserAcceleratorKeysEnabled = false;
        settings.AreDefaultContextMenusEnabled = false;
        core.NewWindowRequested += (_, e) => e.Handled = true;
        core.PermissionRequested += (_, e) => e.State = CoreWebView2PermissionState.Deny;
        core.NavigationStarting += (_, e) => e.Cancel = e.Uri != Address.AbsoluteUri;
        core.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All,
            CoreWebView2WebResourceRequestSourceKinds.All);
        core.WebResourceRequested += (_, e) => Resource(core, e);
        core.Navigate(Address.AbsoluteUri);
    }

    public async Task ApplyTheme(bool useLight)
    {
        light = useLight;
        try {
            if (View.CoreWebView2 != null)
                await View.ExecuteScriptAsync("document.documentElement.dataset.theme='" + (light ? "light" : "dark") + "'");
        }
        catch (InvalidOperationException) { /* Workspace closed during the switch. */ }
    }

    void Resource(CoreWebView2 core, CoreWebView2WebResourceRequestedEventArgs e)
    {
        var url = new Uri(e.Request.Uri);
        var path = url.PathAndQuery;
        bool same = url.Scheme == Address.Scheme && url.Authority == Address.Authority;
        if (same && path == "/studio-alerts" && e.Request.Method == "POST")
        {
            // Private WebView profiles discard browser storage on exit. Keep only
            // the numeric rule settings locally, even for remote connections.
            try
            {
                var account = e.Request.Headers.GetHeader("X-Studio-Account");
                var key = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(account)));
                var file = Path.Combine(settingsRoot, $"{profile.Id:N}-{key}.json");
                if (e.Request.Headers.Contains("X-Studio-Rules"))
                {
                    var raw = e.Request.Headers.GetHeader("X-Studio-Rules");
                    if (raw.Length > 1024) throw new InvalidDataException();
                    var numbers = System.Text.Json.JsonSerializer.Deserialize<int[]>(raw);
                    if (numbers == null || numbers.Any(n => n < 0)) throw new InvalidDataException();
                    Directory.CreateDirectory(settingsRoot);
                    var temp = file + ".tmp";
                    File.WriteAllText(temp, System.Text.Json.JsonSerializer.Serialize(numbers));
                    File.Move(temp, file, true);
                }
                var dataBytes = File.Exists(file) ? File.ReadAllBytes(file) : "null"u8.ToArray();
                e.Response = core.Environment.CreateWebResourceResponse(new MemoryStream(dataBytes), 200, "OK",
                    "Content-Type: application/json\r\nCache-Control: no-store");
            }
            catch (Exception)
            {
                e.Response = core.Environment.CreateWebResourceResponse(null, 500, "Settings unavailable", "");
            }
            return;
        }
        if (same && e.Request.Method == "POST" && path is "/login" or "/api" or "/export") return;
        var type = path switch
        {
            "/" => "text/html", "/app.js" => "text/javascript", "/style.css" => "text/css",
            "/flash.svg" => "image/svg+xml", _ => null
        };
        if (!same || type == null || e.Request.Method != "GET")
        {
            e.Response = core.Environment.CreateWebResourceResponse(null, 403, "Blocked", "");
            return;
        }
        var name = path == "/" ? "index.html" : path[1..];
        Stream data = Assembly.GetManifestResourceStream(name)!;
        if (path == "/")
        {
            using var reader = new StreamReader(data);
            var html = reader.ReadToEnd().Replace("<html ", light ? "<html data-theme=\"light\" " : "<html ").Replace("{{version}}", Version).Replace("{{nonce}}", nonce)
                .Replace("</head>", $"<meta name=\"studio-user\" content=\"{WebUtility.HtmlEncode(profile.User)}\"></head>");
            data = new MemoryStream(Encoding.UTF8.GetBytes(html));
        }
        var policy = $"default-src 'self'; style-src 'self' 'nonce-{nonce}'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
        e.Response = core.Environment.CreateWebResourceResponse(data, 200, "OK",
            $"Content-Type: {type}; charset=utf-8\r\nCache-Control: no-store\r\nContent-Security-Policy: {policy}");
    }

    public async ValueTask DisposeAsync()
    {
        try
        {
            if (View.CoreWebView2 != null)
            {
                // Invalidate the login on attached servers too. Bound the wait if offline.
                using var limit = new CancellationTokenSource(2000);
                await View.ExecuteScriptAsync("window.dispatchEvent(new Event('studio-disconnect'))").WaitAsync(limit.Token);
                while (await View.ExecuteScriptAsync("document.body?.dataset.disconnect").WaitAsync(limit.Token) == "\"pending\"")
                    await Task.Delay(50, limit.Token);
            }
        }
        catch (Exception ex) when (ex is OperationCanceledException or InvalidOperationException or System.Runtime.InteropServices.COMException) { }
        finally
        {
            View.Dispose();
            await server.DisposeAsync();
        }
    }
}

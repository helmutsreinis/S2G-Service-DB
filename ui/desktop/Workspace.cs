using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.Wpf;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Json;
using System.Text.Json;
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
    public bool Ready => server.Ready;
    public Task Opening => server.Opening;
    public WebView2 View { get; } = new() { DefaultBackgroundColor = System.Drawing.Color.FromArgb(16, 20, 27) };
    public System.Windows.Controls.Button Tab { get; } = new() { Content = profile.Name, ToolTip = profile.Endpoint };
    readonly string nonce = Convert.ToBase64String(RandomNumberGenerator.GetBytes(24));
    string settingsRoot = "";
    string traceRoot = "";
    readonly AzureFunctions azure = new();

    public async Task Initialize(string root)
    {
        settingsRoot = Path.Combine(root, "Alerts");
        traceRoot = Path.Combine(root, "Traces");
        View.CreationProperties = new CoreWebView2CreationProperties
        {
            UserDataFolder = Path.Combine(root, "Runtime"),
            IsInPrivateModeEnabled = true, ProfileName = profile.Id.ToString("N")
        };
        await View.EnsureCoreWebView2Async();
        var core = View.CoreWebView2;
        var settings = core.Settings;
        settings.AreHostObjectsAllowed = false;
        settings.IsWebMessageEnabled = true;
        core.WebMessageReceived += CredentialMessage;
        settings.AreDevToolsEnabled = false;
        settings.IsGeneralAutofillEnabled = false;
        settings.IsPasswordAutosaveEnabled = false;
        settings.IsStatusBarEnabled = false;
        settings.AreBrowserAcceleratorKeysEnabled = false;
        settings.AreDefaultContextMenusEnabled = false;
        core.NewWindowRequested += OpenOrbit;
        core.PermissionRequested += (_, e) => e.State = CoreWebView2PermissionState.Deny;
        core.NavigationStarting += (_, e) => {
            e.Cancel = e.Uri != Address.AbsoluteUri;
            if (!e.Cancel) orbit?.Close();
        };
        core.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All,
            CoreWebView2WebResourceRequestSourceKinds.All);
        core.WebResourceRequested += (_, e) => Resource(core, e);
        core.Navigate(Address.AbsoluteUri);
    }

    Window? orbit;
    // Orbit is a React portal owned by this exact workspace. No navigation,
    // credentials bridge or data API is exposed in the secondary WebView.
    async void OpenOrbit(object? sender, CoreWebView2NewWindowRequestedEventArgs e)
    {
        e.Handled = true;
        const string prefix = "PulseOrbit-";
        if (sender is not CoreWebView2 core || core.Source != Address.AbsoluteUri ||
            e.Uri != "about:blank" || !e.Name.StartsWith(prefix, StringComparison.Ordinal) ||
            !Guid.TryParseExact(e.Name[prefix.Length..], "D", out _) ||
            Window.GetWindow(View) is not Window parent || orbit != null) return;
        using var pending = e.GetDeferral();
        var child = new WebView2 { DefaultBackgroundColor = View.DefaultBackgroundColor };
        var window = orbit = new Window {
            Owner = parent, Title = "MCP Orbit · " + profile.Name, Content = child,
            Width = Math.Min(1450, SystemParameters.WorkArea.Width),
            Height = Math.Min(920, SystemParameters.WorkArea.Height),
            MinWidth = 540, MinHeight = 450, WindowStartupLocation = WindowStartupLocation.CenterOwner,
            ShowInTaskbar = parent.ShowInTaskbar
        };
        window.Closed += (_, _) => { orbit = null; child.Dispose(); };
        try
        {
            window.Show();
            var environment = core.Environment;
            var options = environment.CreateCoreWebView2ControllerOptions();
            options.ProfileName = profile.Id.ToString("N");
            options.IsInPrivateModeEnabled = true;
            await child.EnsureCoreWebView2Async(environment, options);
            if (orbit != window || View.CoreWebView2 != core || core.Source != Address.AbsoluteUri) return;
            var popup = child.CoreWebView2;
            var settings = popup.Settings;
            settings.AreHostObjectsAllowed = settings.IsWebMessageEnabled = false;
            settings.AreDevToolsEnabled = settings.IsGeneralAutofillEnabled = false;
            settings.IsPasswordAutosaveEnabled = settings.IsStatusBarEnabled = false;
            settings.AreBrowserAcceleratorKeysEnabled = settings.AreDefaultContextMenusEnabled = false;
            popup.NewWindowRequested += (_, next) => next.Handled = true;
            popup.PermissionRequested += (_, permission) => permission.State = CoreWebView2PermissionState.Deny;
            popup.NavigationStarting += (_, navigation) => navigation.Cancel = navigation.Uri != "about:blank";
            popup.WindowCloseRequested += (_, _) => window.Close();
            popup.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All,
                CoreWebView2WebResourceRequestSourceKinds.All);
            popup.WebResourceRequested += (_, resource) =>
            {
                var uri = new Uri(resource.Request.Uri);
                if (resource.Request.Method == "GET" && uri.PathAndQuery is "/style.css" or "/flash.svg")
                    Resource(popup, resource);
                else resource.Response = environment.CreateWebResourceResponse(null, 403, "Blocked", "");
            };
            e.NewWindow = popup;
        }
        catch (Exception ex) when (ex is InvalidOperationException or ArgumentException or System.Runtime.InteropServices.COMException)
        {
            if (orbit == window) window.Close();
        }
    }

    static readonly HttpClient LoginClient = new(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false })
        { Timeout = TimeSpan.FromSeconds(15), MaxResponseContentBufferSize = 65536 };

    async void CredentialMessage(object? sender, CoreWebView2WebMessageReceivedEventArgs args)
    {
        if (sender is not CoreWebView2 core || args.Source != Address.AbsoluteUri || core.Source != Address.AbsoluteUri) return;
        string? id = null, token = null, error = null;
        bool saved = false;
        try
        {
            using var data = JsonDocument.Parse(args.WebMessageAsJson);
            var message = data.RootElement;
            id = message.GetProperty("id").GetString();
            if (!Guid.TryParse(id, out _)) return;
            if (message.GetProperty("action").GetString() == "azure")
            {
                if (Window.GetWindow(View) is not Window parent) return;
                try
                {
                    var result = await azure.Apply(parent, message);
                    if (View.CoreWebView2 == core && core.Source == Address.AbsoluteUri)
                        core.PostWebMessageAsJson(JsonSerializer.Serialize(new { id, result }));
                    return;
                }
                catch (AzureFunctions.PublishError ex) { error = ex.Message; }
                catch (Exception) { error = "Azure operation failed. Check CLI installation, permissions and the deployment status."; }
            }
            else if (message.GetProperty("action").GetString() == "traces")
            {
                var result = await Task.Run(() => TraceStorage.Apply(traceRoot, profile, message));
                if (View.CoreWebView2 == core && core.Source == Address.AbsoluteUri)
                    core.PostWebMessageAsJson(JsonSerializer.Serialize(new { id, result }));
                return;
            }
            if (error == null) switch (message.GetProperty("action").GetString())
            {
                case "status": saved = Vault.Read(profile, true) != null; break;
                case "forget": Vault.Forget(profile); break;
                case "remember":
                    if (message.GetProperty("password").GetString() is not {Length: > 0} entered) return;
                    Vault.Save(profile, entered);
                    saved = true;
                    break;
                case "login":
                    if (!Ready) { error = "Wait for the local server to finish opening."; break; }
                    // Send the stored secret only to this profile's fixed endpoint.
                    // The WebView receives the same short-lived token as manual login.
                    if (Vault.Read(profile) is not string password) { error = "No saved password. Enter it again."; break; }
                    using (var response = await LoginClient.PostAsJsonAsync(new Uri(Address, "/login"), new { user = profile.User, password }))
                    {
                        if (response.IsSuccessStatusCode &&
                            (await response.Content.ReadFromJsonAsync<JsonElement>()).TryGetProperty("token", out var value))
                            token = value.GetString();
                        if (string.IsNullOrEmpty(token)) error = "Saved sign-in failed. Check the connection or enter a new password.";
                    }
                    break;
                default: return;
            }
        }
        catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException)
        { error = "Unable to reach the saved server."; }
        catch (Exception) { error = "Windows credentials unavailable. Use manual sign-in."; }
        try
        {
            if (View.CoreWebView2 == core && core.Source == Address.AbsoluteUri)
                core.PostWebMessageAsJson(JsonSerializer.Serialize(new { id, saved, token, error }));
        }
        catch (Exception ex) when (ex is InvalidOperationException or System.Runtime.InteropServices.COMException) { }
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
        if (same && path == "/studio-startup" && e.Request.Method == "GET" && server.Startup is { } startup)
        {
            e.Response = core.Environment.CreateWebResourceResponse(new MemoryStream(startup.Snapshot()), 200, "OK",
                "Content-Type: application/json\r\nCache-Control: no-store");
            return;
        }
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
        if (same && e.Request.Method == "POST" && path is "/login" or "/api" or "/export")
        {
            if (!Ready) e.Response = core.Environment.CreateWebResourceResponse(null, 503, "Workspace not ready", "");
            return;
        }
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
            var monitor = profile.Local ? "<meta name=\"studio-startup\" content=\"managed\">" : "";
            var html = reader.ReadToEnd().Replace("<html ", light ? "<html data-theme=\"light\" " : "<html ").Replace("{{version}}", Version).Replace("{{nonce}}", nonce)
                .Replace("</head>", $"{monitor}<meta name=\"studio-user\" content=\"{WebUtility.HtmlEncode(profile.User)}\"></head>");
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
            orbit?.Close();
            if (View.CoreWebView2 != null)
            {
                View.CoreWebView2.NewWindowRequested -= OpenOrbit;
                View.CoreWebView2.WebMessageReceived -= CredentialMessage;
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

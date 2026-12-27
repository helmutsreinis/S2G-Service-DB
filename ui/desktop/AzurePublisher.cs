using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using static PulseDB.Studio.AzureFunctions;

namespace PulseDB.Studio;

// A package is installed only while provisioning a brand new app. On existing
// apps the sole mutation is a named query setting followed by trigger sync.
internal sealed class AzurePublisher(AzurePublisher.Command cli, Func<string, bool> approve)
{
    internal delegate Task<JsonElement> Command(string failure, params string[] arguments);
    const string Marker = "PULSE_STUDIO_V1";
    const string Prefix = "PULSE_QUERY_";
    string[] target = [];
    string resource = "";
    string subscription = "";
    string group = "";
    string app = "";

    sealed record Inventory(string Host, bool Enabled, string[] Settings, string[] Functions, string[] Routes)
    {
        public bool Managed(string name) => Settings.Contains(Prefix + name.ToUpperInvariant(), StringComparer.Ordinal);
        public string[] Known => Functions.Concat(Settings.Where(s => s.StartsWith(Prefix, StringComparison.Ordinal))
            .Select(s => s[Prefix.Length..])).Distinct(StringComparer.OrdinalIgnoreCase).Order().ToArray();
        public string Action(string name)
        {
            if (!Enabled) throw new PublishError("Install the Studio module in this app's project first.");
            var same = Known.FirstOrDefault(n => n.Equals(name, StringComparison.OrdinalIgnoreCase));
            if (Routes.Contains(name, StringComparer.OrdinalIgnoreCase) || (same != null && !Managed(name)))
                throw new PublishError("An existing function or route owns this name. Choose a different name.");
            if (same != null && Functions.Contains(same) && same != name)
                throw new PublishError("Use the existing function's exact capitalization.");
            return Managed(name) ? "Update" : "Add";
        }
    }

    async Task<(string[] functions, string[] routes)> Triggers()
    {
        var list = await cli("Cannot verify triggers. Check the Function App in Azure.",
            ["functionapp", "function", "list", ..target, "--query", "[].{name:name,bindings:config.bindings}"]);
        var names = new List<string>();
        var routes = new List<string>();
        foreach (var f in list.EnumerateArray())
        {
            var name = f.GetProperty("name").GetString()!.Split('/').Last();
            names.Add(name);
            if (!f.TryGetProperty("bindings", out var bindings) || bindings.ValueKind != JsonValueKind.Array) continue;
            foreach (var binding in bindings.EnumerateArray())
                if (binding.TryGetProperty("route", out var value) && value.GetString() is string route &&
                    !route.Equals(name, StringComparison.OrdinalIgnoreCase))
                    routes.Add(route.Trim('/'));
        }
        return (names.ToArray(), routes.ToArray());
    }

    async Task<Inventory> Inspect()
    {
        var host = await Host();
        var (functions, routes) = await Triggers();
        // Return setting names only. Never return app secrets to the WebView.
        var data = await cli("Cannot check the Studio module or query names.",
            ["functionapp", "config", "appsettings", "list", ..target, "--query",
             "[?starts_with(name, 'PULSE_QUERY_') || (name=='PULSE_STUDIO_V1' && value=='1')].name"]);
        var settings = data.EnumerateArray().Select(v => v.GetString()!).ToArray();
        return new(host, settings.Contains(Marker), settings, functions, routes);
    }

    async Task<string> Host()
    {
        var site = await cli("Check the Function App and Azure permissions.", ["functionapp", "show", ..target,
            "--query", "{host:defaultHostName,https:httpsOnly}"]);
        if (site.GetProperty("https").ValueKind != JsonValueKind.True)
            throw new PublishError("Enable HTTPS Only on the Function App before publishing.");
        return Read(site, "host", "[a-zA-Z0-9.-]+");
    }

    public async Task<object> Execute(string op, JsonElement message)
    {
        subscription = Read(message, "subscription", "[a-fA-F0-9-]{36}");
        if (!Guid.TryParseExact(subscription, "D", out _)) throw new PublishError("Invalid subscription.");
        if (op == "apps")
            return await cli("Cannot list Function Apps in this subscription.", "functionapp", "list",
                "--subscription", subscription, "--query", "[].{name:name,group:resourceGroup,region:location}");
        if (op == "options")
        {
            var groups = await cli("Cannot list resource groups.", "group", "list", "--subscription", subscription,
                "--query", "[].name");
            var locations = await cli("Cannot list Flex Consumption regions. Update the Azure CLI.",
                "functionapp", "list-flexconsumption-locations", "--subscription", subscription);
            var regions = locations.EnumerateArray().Select(r => r.ValueKind == JsonValueKind.String ? r.GetString()
                : r.TryGetProperty("name", out var n) ? n.GetString()
                : r.TryGetProperty("region", out var region) ? region.GetString() : null)
                .Where(r => !string.IsNullOrEmpty(r)).Select(r => r!.Replace(" ", "").ToLowerInvariant())
                .Distinct().Order().ToArray();
            if (regions.Length == 0) throw new PublishError("No compatible Flex Consumption locations were returned.");
            return new { groups, regions };
        }
        group = Read(message, "group", "[A-Za-z0-9_][A-Za-z0-9._()-]{0,89}");
        app = Read(message, "app", "[a-zA-Z0-9][a-zA-Z0-9-]{0,59}");
        target = ["--subscription", subscription, "--resource-group", group, "--name", app];
        resource = $"/subscriptions/{subscription}/resourceGroups/{group}/providers/Microsoft.Web/sites/{app}";
        if (op == "inspect")
        {
            var inventory = await Inspect();
            return new { enabled = inventory.Enabled, host = inventory.Host,
                functions = inventory.Known.Select(name => new { name, managed = inventory.Managed(name) }) };
        }
        if (op is not ("create" or "deploy")) throw new PublishError("Unknown Azure operation.");
        var function = Read(message, "name", "[A-Za-z][A-Za-z0-9_]{0,99}");
        var embedded = message.TryGetProperty("values", out var values);
        var definition = Definition(function, message.GetProperty("sql").GetString()!, embedded ? values : null);
        if (Encoding.UTF8.GetByteCount(definition) > 16384)
            throw new PublishError("The function definition exceeds 16 KiB. Reduce the selection or omit fixed values.");
        var summary = $"Subscription  {subscription}\nResource group  {group}\nApp  {app}\nFunction  {function}\n" +
            (embedded ? "Includes filter values in plain text.\n" : "") +
            "GET with a function key. Changing settings can restart the app. Charges may apply.";
        string host;
        string[] before;
        if (op == "create")
        {
            var storage = Read(message, "storage", "[a-z0-9]{3,24}");
            var region = Read(message, "region", "[a-z0-9]{2,40}");
            if (app.Length < 2 || app.Length > 40 || app.EndsWith('-')) throw new PublishError("Invalid new app name.");
            if (!approve($"Create a new Node 22 Flex Consumption app and publish its first function?\n\nRegion  {region}\nNew StorageV2 account  {storage}\n" + summary +
                "\n\nA failed deployment can leave billable resources. Studio will not delete them."))
                return "Creation cancelled.";
            await CheckAvailable(storage);
            before = [];
            try
            {
                host = await Create(storage, region);
                if ((await Triggers()).functions.Length != 0)
                    throw new PublishError("The new app already has triggers. Upload blocked.");
                await Save(function, definition);
                await WithFile(".zip", Package(), path => cli("Check the Azure remote build log.",
                    ["functionapp", "deployment", "source", "config-zip", ..target, "--src", path,
                     "--build-remote", "true", "--timeout", "360", "--query", "status"]));
                await SetSettings(new() { [Marker] = "1" });
            }
            catch (Exception ex)
            {
                throw new PublishError($"Creation incomplete. Check {app} and {storage} in {group} before retrying. " +
                    (ex is PublishError ? ex.Message : "Check the Azure activity log."));
            }
        }
        else
        {
            var inventory = await Inspect();
            var action = inventory.Action(function);
            if ((action == "Update") != (message.TryGetProperty("update", out var flag) && flag.ValueKind == JsonValueKind.True))
                throw new PublishError("The target has changed. Refresh its functions and review again.");
            if (!approve($"{action} {function} on {inventory.Host}?\n\n{summary}\n\nOnly its query setting changes. No app package will be uploaded."))
                return "Deployment cancelled.";
            var current = await Inspect();
            if (current.Host != inventory.Host || current.Action(function) != action)
                throw new PublishError("The target changed during confirmation. Review again.");
            host = current.Host;
            before = current.Functions;
            await Save(function, definition);
        }
        return await Verify(host, function, before);
    }

    async Task CheckAvailable(string storage)
    {
        var site = await cli("Cannot check Function App name availability.", "rest", "--method", "post",
            "--subscription", subscription, "--url", $"/subscriptions/{subscription}/providers/Microsoft.Web/checknameavailability?api-version=2024-11-01",
            "--body", JsonSerializer.Serialize(new { name = app, type = "Microsoft.Web/sites" }), "--query", "nameAvailable");
        if (site.ValueKind != JsonValueKind.True) throw new PublishError("The app name is unavailable. Choose another name.");
        var account = await cli("Cannot check storage name availability.", "storage", "account", "check-name",
            "--name", storage, "--subscription", subscription, "--query", "nameAvailable");
        if (account.ValueKind != JsonValueKind.True) throw new PublishError("The storage account name is unavailable.");
    }

    async Task<string> Create(string storage, string region)
    {
        await cli("Storage creation failed.", "storage", "account", "create", "--subscription", subscription,
            "--name", storage, "--resource-group", group, "--location", region, "--sku", "Standard_LRS",
            "--kind", "StorageV2", "--https-only", "true", "--min-tls-version", "TLS1_2",
            "--allow-blob-public-access", "false", "--query", "name");
        // Repeat the name check after provisioning storage. A newly-created instance
        // must still carry this operation's tag before its only package upload.
        var existing = await cli("Cannot confirm the target is new.", "functionapp", "list",
            "--subscription", subscription, "--resource-group", group, "--query", "[].name");
        if (existing.EnumerateArray().Any(v => app.Equals(v.GetString(), StringComparison.OrdinalIgnoreCase)))
            throw new PublishError("The app already exists. Installation blocked.");
        var creation = Guid.NewGuid().ToString("N");
        await cli("Function App creation failed.", ["functionapp", "create", ..target,
            "--storage-account", storage, "--flexconsumption-location", region, "--runtime", "node",
            "--runtime-version", "22", "--https-only", "true", "--disable-app-insights", "true",
            "--tags", "PulseStudioInstall=" + creation, "--query", "name"]);
        var tag = await cli("Cannot verify the newly created app.", ["functionapp", "show", ..target,
            "--query", "tags.PulseStudioInstall"]);
        if (tag.ValueKind != JsonValueKind.String || tag.GetString() != creation)
            throw new PublishError("Cannot verify ownership of the new app. Upload blocked.");
        return await Host();
    }

    static async Task WithFile(string extension, byte[] bytes, Func<string, Task<JsonElement>> action)
    {
        var path = Path.Combine(Path.GetTempPath(), $"pulse-function-{Guid.NewGuid():N}{extension}");
        try
        {
            await File.WriteAllBytesAsync(path, bytes);
            await action(path);
        }
        finally { File.Delete(path); }
    }

    Task Save(string function, string definition) =>
        SetSettings(new() { [Prefix + function.ToUpperInvariant()] = definition });

    Task SetSettings(Dictionary<string, string> settings) =>
        WithFile(".json", JsonSerializer.SerializeToUtf8Bytes(settings), path =>
            cli("Setting update was not confirmed. Inspect the target in Azure before retrying.",
                ["functionapp", "config", "appsettings", "set", ..target, "--settings", "@" + path, "--query", "[].name"]));

    async Task<string> Verify(string host, string function, string[] before)
    {
        const string pending = "Definition saved. Trigger sync is unconfirmed. Check Azure before retrying.";
        try
        {
            for (var attempt = 0; attempt < 3; attempt++)
            {
                try
                {
                    await cli(pending, "rest", "--subscription", subscription, "--method", "post",
                        "--url", resource + "/syncfunctiontriggers?api-version=2024-11-01");
                    var (functions, _) = await Triggers();
                    if (functions.Contains(function) && before.All(n => functions.Contains(n)))
                        return $"Trigger registered at https://{host}/api/{function} · {functions.Length} registered. " +
                            "Send x-functions-key. Database connectivity and returned data are untested.";
                }
                catch (PublishError) when (attempt < 2) { }
                if (attempt < 2) await Task.Delay(TimeSpan.FromSeconds(5));
            }
        }
        catch (PublishError) { return pending; }
        return pending;
    }
}

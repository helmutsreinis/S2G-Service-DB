using System.IO.Compression;
using System.Text.Json;

namespace PulseDB.Studio;

// Part of --smoke-test. No credential lookup, cloud API calls or Azure resources.
internal static class AzurePublishChecks
{
    internal static async Task Run()
    {
        const string app = "studio-test";
        const string first = "GetOrders";
        var definitions = new Dictionary<string, string>();
        var prompts = true;
        var available = true;
        var install = "";
        int uploads = 0, writes = 0;
        var paths = new List<string>();
        var external = new List<string>();
        JsonElement Request(string name, bool update = false) => JsonSerializer.SerializeToElement(new
        {
            name, app, group = "test", subscription = "11111111-2222-3333-4444-555555555555",
            sql = "SELECT id\nFROM shop.products\nLIMIT " + (update ? "5" : "10"),
            update, region = "northeurope", storage = "teststorageaccount"
        });
        Task<JsonElement> Fake(string failure, params string[] args)
        {
            Task<JsonElement> Reply(object value) => Task.FromResult(JsonSerializer.SerializeToElement(value));
            string After(string key) => args[Array.IndexOf(args, key) + 1];
            if (args.Contains("rest") || args.Contains("check-name")) return Reply(available);
            if (args.Contains("create"))
            {
                if (args.Contains("functionapp")) install = After("--tags").Split('=')[1];
                return Reply(app);
            }
            if (args.Contains("config-zip"))
            {
                uploads++;
                var path = After("--src");
                paths.Add(path);
                using var zip = ZipFile.OpenRead(path);
                if (zip.GetEntry("pulse.cjs") == null || zip.GetEntry("query.json") != null)
                    throw new Exception("Invalid multi-function host");
                return Reply(true);
            }
            if (args.Contains("show"))
                return After("--query").Contains("tags.") ? Reply(install) : Reply(new {host = "example.invalid", https = true});
            if (args.Contains("appsettings"))
            {
                if (args.Contains("list")) return Reply(definitions.Keys);
                var path = After("--settings")[1..];
                paths.Add(path);
                var pair = JsonSerializer.Deserialize<Dictionary<string,string>>(File.ReadAllText(path))!.Single();
                definitions[pair.Key] = pair.Value;
                writes++;
                return Reply(true);
            }
            if (args.Contains("function"))
            {
                var names = definitions.Where(x => x.Key.StartsWith("PULSE_QUERY_"))
                    .Select(x => JsonSerializer.Deserialize<JsonElement>(x.Value).GetProperty("name").GetString()).Concat(external);
                return Reply(names.Select(n => new {name = app + "/" + n}));
            }
            if (args.Contains("list")) return Reply(Array.Empty<string>());
            throw new Exception(failure);
        }

        var publisher = new AzurePublisher(Fake, _ => prompts);
        async Task Blocked(string command, string name, bool update = false)
        {
            var count = writes;
            try { await publisher.Execute(command, Request(name, update)); }
            catch (AzureFunctions.PublishError) when (writes == count) { return; }
            throw new Exception("Failed to protect " + name);
        }
        await Blocked("deploy", first);
        available = false;
        await Blocked("create", first);
        available = true;
        await publisher.Execute("create", Request(first));
        var original = definitions["PULSE_QUERY_GETORDERS"];
        external.Add("ExistingWebhook");
        await Blocked("deploy", "existingwebhook");
        await Blocked("deploy", first);
        await publisher.Execute("deploy", Request("GetItems"));
        var other = definitions["PULSE_QUERY_GETITEMS"];
        if (definitions["PULSE_QUERY_GETORDERS"] != original) throw new Exception("Changed an unrelated function");
        await publisher.Execute("deploy", Request(first,true));
        prompts = false;
        await publisher.Execute("deploy", Request("Cancelled"));
        if (definitions["PULSE_QUERY_GETORDERS"] == original || definitions["PULSE_QUERY_GETITEMS"] != other ||
            writes != 4 || uploads != 1 || paths.Any(File.Exists))
            throw new Exception("Azure publish isolation failed");
    }
}

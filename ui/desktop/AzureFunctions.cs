using System.Diagnostics;
using System.IO.Compression;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Windows;

namespace PulseDB.Studio;

// WebView requests describe the selection only. Code, archive paths and CLI commands
// are fixed by the signed-in desktop application, never supplied by a database.
internal sealed class AzureFunctions
{
    internal sealed class PublishError(string message) : Exception(message);
    static readonly HashSet<string> Publishing = new(StringComparer.OrdinalIgnoreCase);
    bool busy;

    internal static string Read(JsonElement data, string key, string pattern)
    {
        if (!data.TryGetProperty(key, out var item) || item.ValueKind != JsonValueKind.String ||
            item.GetString() is not string text || !Regex.IsMatch(text, "\\A" + pattern + "\\z", RegexOptions.CultureInvariant))
            throw new PublishError("Check the selected " + key + ".");
        return text;
    }

    internal static string Definition(string name, string sql, JsonElement? values = null)
    {
        // Only the Studio builder's literal-free SELECT dialect. No SQL supplied by callers.
        sql = sql.Trim();
        if (sql.EndsWith(';')) sql = sql[..^1];
        if (!Regex.IsMatch(name, @"\A[A-Za-z][A-Za-z0-9_]{0,99}\z") ||
            sql.Length > 65536 || !sql.StartsWith("SELECT ", StringComparison.Ordinal) ||
            !Regex.IsMatch(sql, @"\A[a-zA-Z0-9_@.,()=<>* \r\n]+\z") ||
            !Regex.IsMatch(sql, @"\nLIMIT [0-9]{1,5}( OFFSET [0-9]+)?\z") ||
            Regex.IsMatch(sql, @"\b(INSERT|INTO|DELETE|UPDATE|CREATE|ALTER|DROP|TRUNCATE|CALL|EXEC|GRANT|REVOKE)\b", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant))
            throw new PublishError("Only a bounded SELECT generated in Studio can be packaged.");
        var parameters = Regex.Matches(sql, @"@p[0-9]+").Select(m => m.Value[1..]).Distinct().ToArray();
        if (values is { } v && (v.ValueKind != JsonValueKind.Object || v.GetRawText().Length > 262144 ||
            !v.EnumerateObject().Select(p => p.Name).Order().SequenceEqual(parameters.Order())))
            throw new PublishError("The included values must match the query parameters and fit in 256 KiB.");
        return values.HasValue ? JsonSerializer.Serialize(new { name, sql, parameters, values })
            : JsonSerializer.Serialize(new { name, sql, parameters });
    }

    internal static byte[] Package(string? definition = null)
    {
        using var buffer = new MemoryStream();
        using (var zip = new ZipArchive(buffer, ZipArchiveMode.Create, true))
        {
            void Write(string file, string text)
            {
                using var output = new StreamWriter(zip.CreateEntry(file).Open(), new UTF8Encoding(false));
                output.Write(text);
            }
            using var script = new StreamReader(typeof(AzureFunctions).Assembly.GetManifestResourceStream("azure-function.cjs")!);
            Write("pulse.cjs", script.ReadToEnd());
            if (definition != null) Write("query.json", definition);
            Write("index.js", definition == null ? "require('./pulse.cjs')();"
                : "require('./pulse.cjs')(require('./query.json'));");
            Write("host.json", """{"version":"2.0","extensionBundle":{"id":"Microsoft.Azure.Functions.ExtensionBundle","version":"[4.*, 5.0.0)"}}""");
            Write("package.json", """{"name":"pulsedb-query","private":true,"version":"1.0.0","main":"index.js","engines":{"node":"22.x"},"dependencies":{"@azure/functions":"^4.7.2"}}""");
        }
        return buffer.ToArray();
    }

    static async Task<JsonElement> Cli(string failure, params string[] arguments)
    {
        // Invoke the Microsoft MSI entry point directly. No cmd.exe or shell quoting.
        var python = new[] { Environment.SpecialFolder.ProgramFiles, Environment.SpecialFolder.ProgramFilesX86 }
            .Select(f => Path.Combine(Environment.GetFolderPath(f), "Microsoft SDKs", "Azure", "CLI2", "python.exe"))
            .FirstOrDefault(File.Exists) ?? throw new PublishError("Install the Microsoft Azure CLI for Windows (MSI) first.");
        var info = new ProcessStartInfo(python)
        {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = Path.GetDirectoryName(python)!,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true
        };
        info.Environment["AZURE_CORE_LOGIN_EXPERIENCE_V2"] = "off";
        info.Environment["AZURE_EXTENSION_USE_DYNAMIC_INSTALL"] = "no";
        info.Environment["AZ_INSTALLER"] = "MSI";
        foreach (var arg in new[] { "-IBm", "azure.cli" }.Concat(arguments).Concat(["--only-show-errors", "--output", "json"]))
            info.ArgumentList.Add(arg);
        using var cli = Process.Start(info) ?? throw new PublishError("Unable to start Azure CLI.");
        cli.StandardInput.Close();
        var output = cli.StandardOutput.ReadToEndAsync();
        var errors = cli.StandardError.BaseStream.CopyToAsync(Stream.Null);
        using var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(8));
        try { await cli.WaitForExitAsync(timeout.Token); }
        catch (OperationCanceledException)
        {
            if (!cli.HasExited) cli.Kill(true);
            throw new PublishError("Azure CLI timed out. Check the deployment in Azure before retrying.");
        }
        await errors;
        var text = await output;
        if (cli.ExitCode != 0) throw new PublishError(failure);
        return string.IsNullOrWhiteSpace(text) ? JsonSerializer.SerializeToElement<object?>(null)
            : JsonSerializer.Deserialize<JsonElement>(text);
    }

    internal async Task<object> Apply(Window owner, JsonElement message)
    {
        if (busy) throw new PublishError("An Azure operation is already in progress.");
        busy = true;
        try { return await Request(owner, message); }
        finally { busy = false; }
    }

    static async Task<object> Request(Window owner, JsonElement message)
    {
        var op = Read(message, "command", "[a-z]+");
        if (op is "login" or "subscriptions")
        {
            if (op == "login")
                await Cli("Azure sign-in failed or was cancelled.", "login", "--query", "[].id");
            return await Cli("Sign in with Azure CLI first.", "account", "list",
                "--query", "[?state=='Enabled'].{id:id,name:name}");
        }
        if (op == "export")
        {
            var name = Read(message, "name", "[A-Za-z][A-Za-z0-9_]{0,99}");
            var package = Package(Definition(name, message.GetProperty("sql").GetString()!,
                message.TryGetProperty("values", out var values) ? values : null));
            var picker = new Microsoft.Win32.SaveFileDialog { Filter = "Azure Functions package (*.zip)|*.zip", FileName = name + ".zip" };
            if (picker.ShowDialog(owner) != true) return "Export cancelled.";
            await File.WriteAllBytesAsync(picker.FileName, package);
            return "Standalone package saved. Deploy it only to an empty app.";
        }
        var publisher = new AzurePublisher(Cli, prompt =>
            owner.IsVisible && MessageBox.Show(owner, prompt, "Azure Functions", MessageBoxButton.YesNo,
                MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes);
        if (op is not ("deploy" or "create")) return await publisher.Execute(op, message);
        var app = Read(message, "app", "[a-zA-Z0-9][a-zA-Z0-9-]{0,59}");
        if (!Publishing.Add(app)) throw new PublishError("A deployment to this app is already in progress.");
        try { return await publisher.Execute(op, message); }
        finally { Publishing.Remove(app); }
    }
}

using Microsoft.Win32;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;

namespace PulseDB.Studio;

public partial class MigrationManager
{
    internal record EfStep(string Id, int Version, string? Name, string[]? Statements, string? Error);
    internal record EfContext(string Name, EfStep[] Steps);

    static async Task<(int Exit, string Output)> Dotnet(string directory, params string[] arguments)
    {
        var host = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "dotnet", "dotnet.exe");
        if (!File.Exists(host)) throw new IOException("Install the x64 ASP.NET Core 10 runtime and a compatible SDK for project builds.");
        var start = new ProcessStartInfo(host) {
            WorkingDirectory = directory, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
            StandardOutputEncoding = Encoding.UTF8
        };
        foreach (var argument in arguments) start.ArgumentList.Add(argument);
        foreach (var key in start.Environment.Keys.ToArray())
            if (key.StartsWith("PULSE_", StringComparison.OrdinalIgnoreCase) ||
                key.StartsWith("ConnectionStrings__", StringComparison.OrdinalIgnoreCase) ||
                key.Equals("DATABASE_URL", StringComparison.OrdinalIgnoreCase))
                start.Environment.Remove(key);
        start.Environment["DOTNET_CLI_TELEMETRY_OPTOUT"] = "1";
        start.Environment["DOTNET_NOLOGO"] = "1";
        using var process = Process.Start(start) ?? throw new IOException("Could not start dotnet.");
        process.StandardInput.Close();
        process.BeginErrorReadLine();
        var output = process.StandardOutput.ReadToEndAsync();
        using var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(3));
        try { await process.WaitForExitAsync(timeout.Token); }
        catch (OperationCanceledException)
        {
            if (!process.HasExited) process.Kill(entireProcessTree: true);
            throw new TimeoutException("Discovery exceeded three minutes. Build the project separately and choose the DLL.");
        }
        return (process.ExitCode, await output.WaitAsync(TimeSpan.FromSeconds(10)));
    }

    internal static async Task<EfContext[]> ReadProject(string file)
    {
        if (!Path.IsPathFullyQualified(file) || file.StartsWith(@"\\") || !File.Exists(file))
            throw new IOException("Choose a local project or DLL.");
        if (file.EndsWith(".csproj", StringComparison.OrdinalIgnoreCase))
        {
            var build = await Dotnet(Path.GetDirectoryName(file)!, "build", file, "-c", "Release", "-f", "net10.0",
                "--no-restore", "--disable-build-servers", "-m:1", "-t:Build", "-getProperty:TargetPath",
                "-p:CopyLocalLockFileAssemblies=true", "-nologo", "-v:q");
            var target = build.Output.Trim().Split('\n').Last().Trim();
            if (build.Exit != 0 || !Path.IsPathFullyQualified(target) || !File.Exists(target))
                throw new IOException("Release build failed. Restore dependencies and build net10.0 locally, or select the compiled migrations DLL.");
            file = target;
        }
        if (!file.EndsWith(".dll", StringComparison.OrdinalIgnoreCase) || file.StartsWith(@"\\"))
            throw new IOException("Choose a local .csproj or .dll file.");
        var worker = Path.Combine(AppContext.BaseDirectory, "EF", "PulseDB.Studio.Discovery.dll");
        if (!File.Exists(worker)) throw new IOException("The Studio EF discovery worker is missing. Check the EF folder.");
        var result = await Dotnet(Path.GetDirectoryName(worker)!, worker, file);
        if (string.IsNullOrWhiteSpace(result.Output))
            throw new IOException("Discovery could not start. Check the ASP.NET Core 10 runtime and project dependencies.");
        using var json = JsonDocument.Parse(result.Output);
        if (json.RootElement.TryGetProperty("error", out var error)) throw new IOException(error.GetString());
        if (result.Exit != 0) throw new IOException("Discovery failed.");
        var options = new JsonSerializerOptions(JsonSerializerDefaults.Web);
        return json.RootElement.GetProperty("contexts").EnumerateArray().Select(c =>
            new EfContext(c.GetProperty("context").GetString()!, c.GetProperty("migrations").Deserialize<EfStep[]>(options)!)).ToArray();
    }

    async void DiscoverClick(object sender, RoutedEventArgs args)
    {
        var file = new OpenFileDialog { Filter = "EF Core 10 project or assembly|*.csproj;*.dll", Title = "Choose the project containing the migrations" };
        if (file.ShowDialog(this) != true) return;
        if (MessageBox.Show(this, $"Trust and load this project?\n\n{file.FileName}\n\nStudio builds projects in Release without restoring packages. " +
            "MSBuild targets, assembly initializers and migration Up methods can execute arbitrary code with your Windows permissions. " +
            "Studio does not supply the store or password to the project. Discovery replaces the current plan.",
            "Run trusted migration code", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
        await Discover(file.FileName);
    }

    internal async Task Discover(string file)
    {
        if (busy) return;
        ResetEf();
        busy = true;
        IsEnabled = false;
        Progress.Visibility = Visibility.Visible;
        Status.Text = "Discovering EF Core 10 migrations…";
        try
        {
            var contexts = await ReadProject(file);
            EfFile.Text = Path.GetFileName(file) + "   /   DbContext";
            EfFile.ToolTip = file;
            EfHint.Visibility = Visibility.Collapsed;
            EfPanel.Visibility = Visibility.Visible;
            Plan.IsReadOnly = true;
            PlanTitle.Text = "EF plan   /   Read only";
            OpenPlan.IsEnabled = NewVersion.IsEnabled = false;
            Contexts.ItemsSource = contexts;
            if (contexts.Length == 1) Contexts.SelectedIndex = 0;
            else Status.Text = "Choose a DbContext. Each store has one migration history.";
        }
        catch (Exception ex) { Status.Text = ex.Message; }
        finally
        {
            busy = false;
            IsEnabled = true;
            Progress.Visibility = Visibility.Collapsed;
        }
        if (Plan.IsReadOnly && Plan.Text.Length > 0 && Password.Password.Length > 0) await Run("preview");
    }

    void ResetEf()
    {
        Contexts.ItemsSource = Targets.ItemsSource = null;
        Plan.IsReadOnly = false;
        Plan.Text = string.Empty;
        PlanTitle.Text = "Migration plan   /   JSON";
        OpenPlan.IsEnabled = true;
        NewVersion.IsEnabled = History.ItemsSource != null && History.Items.Count < 4096;
        EfHint.Visibility = Visibility.Visible;
        EfPanel.Visibility = Visibility.Collapsed;
        Invalidate(Plan, new RoutedEventArgs());
    }

    void CloseEf(object sender, RoutedEventArgs args) => ResetEf();

    void ContextChanged(object sender, SelectionChangedEventArgs args)
    {
        Plan.Text = string.Empty;
        Targets.ItemsSource = null;
        if (Contexts.SelectedItem is not EfContext context) return;
        Targets.ItemsSource = context.Steps.Select(m => $"v{m.Version}   {m.Id}" + (m.Error == null ? "" : "   ·   Blocked")).ToArray();
        Targets.SelectedIndex = context.Steps.Length - 1;
    }

    async void TargetChanged(object sender, SelectionChangedEventArgs args)
    {
        Invalidate(Plan, args);
        Plan.Text = string.Empty;
        if (Contexts.SelectedItem is not EfContext context || Targets.SelectedIndex < 0) return;
        var steps = context.Steps.Take(Targets.SelectedIndex + 1).ToArray();
        if (steps.Last().Error is string error)
        {
            Status.Text = "Cannot translate this target. Choose an earlier compatible version or fix the migration.";
            Review.Text = error;
            return;
        }
        Plan.Text = JsonSerializer.Serialize(steps.Select(m => new {
            version = m.Version, name = m.Name, statements = m.Statements
        }), new JsonSerializerOptions { WriteIndented = true });
        if (Password.Password.Length == 0) Status.Text = "Enter the store admin password and choose Preview to compare history.";
        else if (!busy) await Run("preview");
    }
}

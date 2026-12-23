using Microsoft.Win32;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Controls;

namespace PulseDB.Studio;

public partial class MainWindow
{
    void MigrationsClick(object sender, RoutedEventArgs e)
    {
        try
        {
            var path = Folder.Text.Trim();
            if (!Path.IsPathFullyQualified(path) || path.StartsWith(@"\\") || !File.Exists(Path.Combine(path,"pulse.wal")))
                throw new ArgumentException("Choose an existing local PulseDB store folder.");
            var folder = Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));
            if (workspaces.Any(w => w.Profile.Local && Path.TrimEndingDirectorySeparator(Path.GetFullPath(w.Profile.Folder))
                .Equals(folder, StringComparison.OrdinalIgnoreCase)))
                throw new IOException("Disconnect this store before opening Migration Manager.");
            new MigrationManager(this, folder).ShowDialog();
        }
        catch (Exception ex) { Report(ex.Message, true); }
    }
}

public partial class MigrationManager : Window
{
    readonly string folder;
    string approval = "", summary = "";
    bool busy;
    record Entry(string Heading, string Subtitle, string Details);

    public MigrationManager(Window owner, string source)
    {
        InitializeComponent();
        Owner = owner;
        Resources.MergedDictionaries.Add(owner.Resources);
        folder = source;
        LocationText.Text = folder;
        LocationText.ToolTip = folder;
        Closing += (_, e) => e.Cancel = busy;
    }

    void Invalidate(object sender, RoutedEventArgs args)
    {
        if (!IsInitialized) return;
        approval = "";
        Approve.IsEnabled = Simulate.IsEnabled = false;
        Review.Clear();
        Badge.Text = "";
        Status.Text = "Preview the current plan before simulation.";
        if (sender == Password)
        {
            History.ItemsSource = null;
            Stats.Text = "Load history to continue";
            NewVersion.IsEnabled = false;
        }
    }

    void SelectVersion(object sender, SelectionChangedEventArgs args) =>
        Details.Text = (History.SelectedItem as Entry)?.Details ?? "No version selected.";

    void ShowHistory(JsonElement result)
    {
        var entries = result.GetProperty("history").EnumerateArray().Select(row =>
        {
            string Field(string key) => row.GetProperty(key).ToString();
            var stamp = DateTimeOffset.FromUnixTimeSeconds(row.GetProperty("applied_at").GetInt64()).ToLocalTime();
            return new Entry($"v{Field("version")}    {Field("name")}", $"{stamp:yyyy-MM-dd HH:mm}   ·   {Field("applied_by")}",
                $"v{Field("version")}  {Field("name")}\nCommit {Field("commit_seq")}   ·   {Field("duration_ms")} ms prep\n\nSHA-256\n{Field("checksum")}");
        }).Reverse().ToArray();
        History.ItemsSource = entries;
        History.SelectedIndex = entries.Length > 0 ? 0 : -1;
        if (entries.Length == 0) Details.Text = "This store has no recorded migrations.";
        var stats = result.GetProperty("stats");
        Stats.Text = $"{entries.Length} applied   ·   Sequence {stats.GetProperty("seq")}\n" +
            $"{stats.GetProperty("tables")} tables   ·   {stats.GetProperty("rows").GetInt64():N0} rows";
        NewVersion.IsEnabled = !Plan.IsReadOnly && entries.Length < 4096;
    }

    void NewClick(object sender, RoutedEventArgs e)
    {
        if (Plan.Text.Length > 0 && MessageBox.Show(this, "Replace the current plan with a blank migration?",
            Title, MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) != MessageBoxResult.Yes) return;
        Plan.Text = JsonSerializer.Serialize(new { op = "migrate", version = History.Items.Count + 1,
            name = "change_name", statements = new[] { "" } }, new JsonSerializerOptions { WriteIndented = true });
        Plan.Focus();
    }

    void SaveClick(object sender, RoutedEventArgs e)
    {
        var file = new SaveFileDialog { Filter = "Migration plan (*.json)|*.json", DefaultExt = ".json",
            FileName = "migrations.json", OverwritePrompt = true };
        if (file.ShowDialog(this) != true) return;
        try
        {
            if (!file.FileName.EndsWith(".json", StringComparison.OrdinalIgnoreCase) ||
                file.FileName.StartsWith(folder + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                throw new IOException("Save a JSON plan outside the database directory.");
            File.WriteAllText(file.FileName, Plan.Text);
        }
        catch (Exception ex) { Status.Text = ex.Message; }
    }

    async void OpenClick(object sender, RoutedEventArgs e)
    {
        var file = new OpenFileDialog { Filter = "Migration plan (*.json)|*.json" };
        if (file.ShowDialog(this) != true) return;
        Invalidate(Plan, e);
        try
        {
            if (new FileInfo(file.FileName).Length > 16 * 1024 * 1024) throw new IOException("Open a smaller plan (16 MiB maximum).");
            Plan.Text = await File.ReadAllTextAsync(file.FileName);
        }
        catch (Exception ex) { Status.Text = ex.Message; }
    }

    async void HistoryClick(object sender, RoutedEventArgs e) => await Run("history");
    async void PreviewClick(object sender, RoutedEventArgs e) => await Run("preview");
    async void SimulateClick(object sender, RoutedEventArgs e) => await Run("simulate");

    async void ApproveClick(object sender, RoutedEventArgs e)
    {
        if (busy || approval.Length == 0) return;
        var picker = new OpenFolderDialog { Title = "Choose a private backup parent outside the store" };
        if (picker.ShowDialog(this) != true) return;
        var backup = Path.Combine(picker.FolderName, $"PulseDB-before-{DateTime.Now:yyyyMMdd-HHmmss}-{Guid.NewGuid():N}");
        if (MessageBox.Show(this, $"Apply {summary} to this store?\n\n{folder}\n\nStudio will repeat the simulation and verify a full backup at\n{backup}\n\n" +
            "This changes the original store. Dropped data can be lost. Earlier versions remain committed if a later version fails.",
            "Approve migration", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) == MessageBoxResult.Yes)
            await Run("apply", backup);
    }

    static async Task<JsonElement> Request(object payload)
    {
        var start = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "studio-migrations.exe")) {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true, RedirectStandardOutput = true,
            RedirectStandardError = true, StandardInputEncoding = new UTF8Encoding(false), StandardOutputEncoding = Encoding.UTF8
        };
        foreach (var key in start.Environment.Keys.ToArray())
            if (key.StartsWith("PULSE_", StringComparison.OrdinalIgnoreCase) || key.Equals("DATABASE_URL", StringComparison.OrdinalIgnoreCase))
                start.Environment.Remove(key);
        using var worker = Process.Start(start) ?? throw new IOException("Migration worker unavailable.");
        worker.BeginErrorReadLine();
        var output = worker.StandardOutput.ReadToEndAsync();
        using (var input = worker.StandardInput) await input.WriteAsync(JsonSerializer.Serialize(payload));
        await worker.WaitForExitAsync();
        var text = await output;
        if (text.Length == 0) throw new IOException("Worker stopped without a reply. Inspect history before retrying.");
        using var json = JsonDocument.Parse(text);
        if (json.RootElement.TryGetProperty("error", out var error)) throw new IOException(error.GetString());
        if (worker.ExitCode != 0) throw new IOException("Migration worker failed.");
        return json.RootElement.Clone();
    }

    internal async Task<bool> Run(string action, string? backup = null)
    {
        if (busy || (action == "apply" && approval.Length == 0)) return false;
        if (action != "history" && Plan.IsReadOnly && Plan.Text.Length == 0) return false;
        if (Password.Password.Length == 0) { Status.Text = "Enter the store admin password."; return false; }
        var token = approval;
        approval = "";
        busy = true;
        IsEnabled = false;
        Approve.IsEnabled = Simulate.IsEnabled = false;
        Badge.Text = "";
        Review.Clear();
        Progress.Visibility = Visibility.Visible;
        Status.Text = action switch {
            "simulate" => "Building a temporary copy, applying SQL and checking integrity…",
            "apply" => "Rechecking the plan, verifying the backup and applying approved versions…",
            _ => "Reading migration history…"
        };
        try
        {
            var result = await Request(new { action, folder, password = Password.Password, plan = Plan.Text, approval = token, backup });
            ShowHistory(result);
            if (action == "history")
            {
                Status.Text = Plan.IsReadOnly ? "History loaded. Choose a target and preview its pending SQL."
                    : "History loaded. Open a plan or create the next version.";
                return true;
            }
            if (action == "apply")
            {
                Badge.Text = "Applied";
                Review.Text = $"Applied {summary} and checked store integrity.\n\nVerified pre-migration backup\n{backup}";
                Status.Text = "Check application compatibility before reconnecting writers.";
                return true;
            }
            if (Plan.IsReadOnly && History.Items.Count > Targets.SelectedIndex + 1)
                throw new IOException("The store is ahead of this EF target. Downgrades are unsupported.");
            var pending = result.GetProperty("pending").EnumerateArray().ToArray();
            if (pending.Length == 0) { Status.Text = "No pending versions in this plan."; return true; }
            var simulated = result.TryGetProperty("report", out var report);
            var view = new StringBuilder();
            bool risk = false;
            for (int i = 0; i < pending.Length; i++)
            {
                var step = pending[i];
                view.AppendLine($"v{step.GetProperty("version")}   {step.GetProperty("name")}");
                foreach (var sql in step.GetProperty("statements").EnumerateArray())
                {
                    var statement = sql.GetString()!;
                    risk |= Regex.IsMatch(statement, @"\b(drop|truncate|rename|alter\s+column)\b", RegexOptions.IgnoreCase);
                    view.AppendLine(statement);
                }
                if (simulated)
                {
                    var item = report[i];
                    view.AppendLine($"→  {item.GetProperty("tables")} tables   ·   {item.GetProperty("rows").GetInt64():N0} total rows");
                    foreach (var change in item.GetProperty("changes").EnumerateArray()) view.AppendLine(change.GetString());
                }
                view.AppendLine();
            }
            summary = pending.Length == 1 ? $"v{pending[0].GetProperty("version")}" :
                $"v{pending[0].GetProperty("version")} through v{pending[^1].GetProperty("version")}";
            if (Plan.IsReadOnly && Contexts.SelectedItem is EfContext context)
                summary += $" for {context.Name} through {context.Steps[Targets.SelectedIndex].Id}";
            Review.Text = view.ToString();
            Review.ScrollToHome();
            Simulate.IsEnabled = true;
            Badge.Text = $"{pending.Length} pending   ·   " + (simulated ? "Copy verified" : "Preview only");
            Status.Text = (risk ? "Potential data loss or client incompatibility. " : "") +
                (simulated ? "Simulation passed. Review every statement before approval." : "SQL has not run. Simulation uses a full temporary copy.");
            if (simulated) approval = result.GetProperty("approval").GetString()!;
            Approve.IsEnabled = approval.Length > 0;
            return true;
        }
        catch (Exception ex)
        {
            Status.Text = ex.Message + (action == "apply" ? " Reload history before retrying. Check backup path " + backup : "");
            if (action == "apply") NewVersion.IsEnabled = false;
            return false;
        }
        finally
        {
            Progress.Visibility = Visibility.Collapsed;
            IsEnabled = true;
            busy = false;
        }
    }
}

using System.Diagnostics;
using System.IO;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;

namespace PulseDB.Studio;

public partial class MainWindow
{
    void ImportClick(object sender, RoutedEventArgs args)
    {
        if (active is not { NativeAddress: string native } tab) return;
        var dialog = new Window {
            Owner = this, Title = "Import PostgreSQL", Width = 650, Height = 735,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Background = Background, Foreground = Foreground, MinWidth = 500, MinHeight = 440
        };
        dialog.Resources.MergedDictionaries.Add(Resources);
        var body = new StackPanel { Margin = new Thickness(24) };
        var layout = new DockPanel();
        dialog.Content = layout;
        var form = new StackPanel();
        body.Children.Add(form);
        void Add(UIElement element) => form.Children.Add(element);
        void Caption(string label) => Add(new Label { Content = label });
        TextBox Field(string label, string value = "")
        {
            Caption(label);
            var box = new TextBox { Text = value };
            Add(box);
            return box;
        }
        Add(new TextBlock { Text = "PostgreSQL   →   " + tab.Profile.Name, FontSize = 19, FontWeight = FontWeights.SemiBold });
        Add(new TextBlock { Text = "Read-only source snapshot over TLS    /    Node.js 22+ required", Foreground = (Brush)Resources["Mint"] });
        var paste = new Expander { Header = "Paste a PostgreSQL URL or .NET connection string", Foreground = AccentBrush("#79BFFF"),
            Margin = new Thickness(0,14,0,0), IsExpanded = true };
        var pasted = new PasswordBox { MaxLength = 16384, Margin = new Thickness(0,7,0,6) };
        var apply = new Button { Content = "Fill connection fields", HorizontalAlignment = HorizontalAlignment.Left };
        var hint = new TextBlock { TextWrapping = TextWrapping.Wrap, Foreground = (Brush)Resources["Dim"],
            Text = "postgresql://… or Host=…;Database=…;Username=…;Password=…   •   TLS verification stays on. Other driver settings are ignored." };
        var panel = new StackPanel();
        panel.Children.Add(hint);
        panel.Children.Add(pasted);
        panel.Children.Add(apply);
        paste.Content = panel;
        Add(paste);
        var host = Field("PostgreSQL hostname");
        var port = Field("Port", "5432");
        var database = Field("Source database");
        var user = Field("PostgreSQL login");
        Caption("PostgreSQL password");
        var secret = new PasswordBox();
        Add(secret);
        var ca = Field("Optional trusted PostgreSQL CA file  ·  PEM path");
        var binding = new CheckBox { Content = "Require SCRAM channel binding", Foreground = (Brush)Resources["Ink"], Margin = new Thickness(0,10,0,0) };
        Add(binding);
        var target = Field("Destination database name  ·  lowercase letters, digits and underscores");
        NameScope.SetNameScope(dialog, new NameScope());
        dialog.RegisterName("ImportDestination", target);
        var warning = new TextBlock { Foreground = AccentBrush("#FFBE6A"), TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0,5,0,0), Visibility = Visibility.Collapsed };
        Add(warning);
        static bool ValidName(string name) => Regex.IsMatch(name, @"\A[a-z][a-z0-9_]{0,63}\z");
        string lastValid = "";
        bool correcting = false;
        void CheckName()
        {
            if (correcting) return;
            var input = target.Text;
            var candidate = input.ToLowerInvariant().Replace('-', '_').Replace(' ', '_');
            bool accepted = candidate.Length == 0 || ValidName(candidate);
            if (accepted) lastValid = candidate;
            warning.Visibility = input == lastValid && input.Length > 0 ? Visibility.Collapsed : Visibility.Visible;
            warning.Text = input.Length == 0 ? "Enter a destination database name."
                : input.Length > 64 ? "Use at most 64 characters. The edit was rejected."
                : !accepted ? "Edit rejected. Start with a letter and use only a–z, digits and underscores."
                : "Converted to lowercase and replaced spaces or hyphens with underscores. Review before importing.";
            if (input == lastValid) return;
            var caret = target.CaretIndex;
            correcting = true;
            target.Text = lastValid;
            target.CaretIndex = Math.Clamp(caret + lastValid.Length - input.Length, 0, lastValid.Length);
            correcting = false;
        }
        target.TextChanged += (_,_) => CheckName();
        var modes = new WrapPanel { Margin = new Thickness(0,12,0,0) };
        var fresh = new RadioButton { Content = "Create new database", IsChecked = true };
        var existing = new RadioButton { Content = "Add tables to existing database" };
        modes.Children.Add(fresh);
        modes.Children.Add(existing);
        Add(modes);
        Caption($"PulseDB password for {tab.Profile.User}");
        var password = new PasswordBox();
        Add(password);
        Add(new TextBlock { Text = "Back up first and pause other writers. Conflicting tables stop the import. Failed copies may leave partial tables. Roles, policies, views and trigger behavior are not migrated.",
            TextWrapping = TextWrapping.Wrap, Foreground = AccentBrush("#FFBE6A"), Margin = new Thickness(0,14,0,10) });
        var actions = new WrapPanel();
        var inspect = new Button { Content = "Inspect source" };
        var copy = new Button { Content = "Import and verify", Margin = new Thickness(10,0,0,0), IsEnabled = false };
        bool inspected = false;
        void EnableImport() => copy.IsEnabled = inspected && ValidName(target.Text) && password.Password.Length > 0;
        target.TextChanged += (_,_) => EnableImport();
        password.PasswordChanged += (_,_) => EnableImport();
        actions.Children.Add(inspect);
        actions.Children.Add(copy);
        Add(actions);
        Add(new TextBlock { Text = "Inspect reads the catalog only. Import scans rows as it copies them, then verifies the destination.",
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0,8,0,0) });
        var info = new TextBlock { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0,12,0,0) };
        var progress = new ImportProgress(AccentBrush("#50DFC1"));
        dialog.RegisterName("ImportProgress", progress);
        DockPanel.SetDock(progress, Dock.Bottom);
        layout.Children.Add(progress);
        layout.Children.Add(new ScrollViewer { Content = body, VerticalScrollBarVisibility = ScrollBarVisibility.Auto });
        body.Children.Add(info);
        var summary = new TextBox { IsReadOnly = true, Visibility = Visibility.Collapsed, FontFamily = new System.Windows.Media.FontFamily("Consolas"),
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            MaxHeight = 210, Margin = new Thickness(0,8,0,0) };
        body.Children.Add(summary);
        bool running = false;
        void InvalidateSource()
        {
            inspected = false;
            EnableImport();
            summary.Visibility = Visibility.Collapsed;
            if (!running) progress.Visibility = Visibility.Collapsed;
            info.Text = "";
        }
        pasted.PasswordChanged += (_,_) => { InvalidateSource(); inspect.IsEnabled = pasted.Password.Length == 0; };
        binding.Checked += (_,_) => InvalidateSource();
        binding.Unchecked += (_,_) => InvalidateSource();
        apply.Click += (_,_) =>
        {
            try
            {
                var parsed = PostgresSource.Parse(pasted.Password);
                host.Text = parsed.Host;
                port.Text = parsed.Port.ToString();
                database.Text = parsed.Database;
                user.Text = parsed.Login;
                secret.Password = parsed.Password;
                binding.IsChecked = parsed.RequireBinding;
                ca.Clear();
                pasted.Clear();
                paste.IsExpanded = false;
                info.Text = "Review the source fields and inspect before importing.";
                host.Focus();
            }
            catch (Exception)
            {
                hint.Text = "Check the connection string. Supply a single host, database, username and password. URL-encode special characters in URLs.";
            }
        };
        dialog.Closing += (_, e) => e.Cancel = running;
        foreach (var box in new[] {host, port, user, database, ca}) box.TextChanged += (_,_) => InvalidateSource();
        secret.PasswordChanged += (_,_) => InvalidateSource();
        async Task Transfer(bool write)
        {
            var name = target.Text.Trim();
            var server = host.Text.Trim().ToLowerInvariant();
            if (!Regex.IsMatch(server, @"\A[a-z0-9.-]+\z") || !ushort.TryParse(port.Text, out var number) || number == 0 ||
                user.Text.Length == 0 || database.Text.Length == 0 || secret.Password.Length == 0)
            { info.Text = "Complete the PostgreSQL connection fields."; return; }
            if (write && !ValidName(name))
            {
                CheckName();
                target.Focus();
                warning.BringIntoView();
                return;
            }
            if (write && password.Password.Length == 0)
            { info.Text = $"Enter the PulseDB password for {tab.Profile.User}."; password.Focus(); return; }
            bool append = existing.IsChecked == true;
            if (write && MessageBox.Show(dialog,
                $"Copy all supported tables from {server}/{database.Text} into {(append ? "existing" : "new")} database {name} in {tab.Profile.Folder}?\n\nReview access grants first. Existing users may gain access to imported data. This operation commits in batches.",
                "Confirm PostgreSQL import", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
            running = true;
            form.IsEnabled = false;
            bool success = false;
            if (write)
            {
                summary.Visibility = Visibility.Collapsed;
                progress.Begin();
            }
            else progress.Visibility = Visibility.Collapsed;
            inspected = false;
            EnableImport();
            info.Text = write ? "" : "Inspecting PostgreSQL catalog…";
            info.BringIntoView();
            try
            {
                var folder = Path.Combine(AppContext.BaseDirectory, "Transfer", "tools", "postgresql");
                var node = (Environment.GetEnvironmentVariable("PATH") ?? "").Split(';')
                    .Where(Path.IsPathFullyQualified).Select(dir => Path.Combine(dir, "node.exe")).FirstOrDefault(File.Exists);
                if (node == null) throw new IOException();
                var start = new ProcessStartInfo(node) {
                    WorkingDirectory = folder, UseShellExecute = false, CreateNoWindow = true,
                    RedirectStandardOutput = true, RedirectStandardError = true,
                    ArgumentList = { Path.Combine(folder, write ? "import.mjs" : "check.mjs"), write ? name : "inspect" }
                };
                if (write && append) start.ArgumentList.Add("--existing");
                var env = start.Environment;
                foreach (var key in env.Keys.ToArray())
                    if (key.StartsWith("PULSE_", StringComparison.OrdinalIgnoreCase) || key.StartsWith("PG",StringComparison.OrdinalIgnoreCase) ||
                        key.StartsWith("NODE_",StringComparison.OrdinalIgnoreCase) || key.Equals("DATABASE_URL",StringComparison.OrdinalIgnoreCase)) env.Remove(key);
                if (ca.Text.Trim() is string file && file.Length > 0) {
                    if (!Path.IsPathFullyQualified(file) || file.StartsWith(@"\\") || !File.Exists(file))
                    { info.Text = "Choose an existing local PEM certificate path."; return; }
                    env["NODE_EXTRA_CA_CERTS"] = file;
                }
                env["PULSE_MAPPING"] = "1";
                env["PULSE_PROGRESS"] = "1";
                env["PULSE_PROGRESS_NAMES"] = "1";
                env["PULSE_PG_HOST"] = server;
                env["PULSE_PG_DATABASE"] = database.Text;
                env["PULSE_PG_URL"] = $"postgresql://{Uri.EscapeDataString(user.Text)}:{Uri.EscapeDataString(secret.Password)}@{server}:{number}/{Uri.EscapeDataString(database.Text)}";
                if (binding.IsChecked == true) env["PULSE_PG_URL"] += "?channel_binding=require";
                if (write)
                {
                    env["PULSE_TARGET_USER"] = tab.Profile.User;
                    env["PULSE_TARGET_PASSWORD"] = password.Password;
                    env["PULSE_TARGET_PORT"] = native.Split(':').Last();
                    env["PULSE_TARGET_CERT"] = Path.Combine(tab.Profile.Folder, "server.der");
                }
                using var process = Process.Start(start) ?? throw new IOException();
                env.Clear();
                var stdout = process.StandardOutput.ReadToEndAsync();
                bool conflict = false;
                while (await process.StandardError.ReadLineAsync() is string line)
                {
                    if (!write || !line.StartsWith('{')) continue;
                    try
                    {
                        using var update = JsonDocument.Parse(line);
                        if (update.RootElement.TryGetProperty("code", out var code) && code.GetString() == "TABLE_CONFLICT")
                            conflict = true;
                        else progress.Update(update.RootElement);
                    }
                    catch (JsonException) { }
                }
                await process.WaitForExitAsync();
                var result = await stdout;
                if (process.ExitCode != 0)
                {
                    info.Text = conflict ? "Table or manifest already exists. Choose another database."
                        : write ? "Import failed. Check source and destination access, database mode and partial tables before retrying."
                        : "Inspection failed. Check the hostname, trusted TLS certificate, source login and Node.js 22+ installation.";
                    return;
                }
                using var json = JsonDocument.Parse(result);
                int Count(string key) => json.RootElement.GetProperty(key).GetInt32();
                int tables = Count("tables");
                if (write)
                {
                    password.Clear();
                    secret.Clear();
                    info.Text = $"Verified {tables} tables and {json.RootElement.GetProperty("rows").GetInt64():N0} rows. Refresh the navigator to see them.";
                    success = true;
                }
                else
                {
                    int blocked = Count("restricted") + Count("unreadable");
                    info.Text = $"{tables} tables · {Count("columns")} columns · {Count("noPrimaryKey")} without primary key · {blocked} access issues";
                    var lines = new System.Text.StringBuilder("Source → destination    /    key    /    columns    /    mapped to text");
                    foreach (var t in json.RootElement.GetProperty("mapping").EnumerateArray())
                    {
                        var sourceName = JsonSerializer.Serialize(t.GetProperty("source").GetString());
                        lines.AppendLine().Append(t.GetProperty("readable").GetBoolean() ? "" : "RESTRICTED  ")
                            .Append($"{sourceName} → {t.GetProperty("target")}    /    {t.GetProperty("key")}    /    {t.GetProperty("columns")}    /    {t.GetProperty("asText")}");
                    }
                    summary.Text = lines.ToString();
                    summary.Visibility = Visibility.Visible;
                    inspected = tables > 0 && blocked == 0;
                    EnableImport();
                }
            }
            catch (Exception) { info.Text = "Cannot complete the transfer. Check Node.js 22+ and the Studio Transfer folder."; }
            finally
            {
                if (write) progress.Finish(success);
                form.IsEnabled = true;
                running = false;
                if (summary.IsVisible) summary.BringIntoView(); else info.BringIntoView();
            }
        }
        inspect.Click += async (_,_) => await Transfer(false);
        copy.Click += async (_,_) => await Transfer(true);
        dialog.ShowDialog();
    }
}

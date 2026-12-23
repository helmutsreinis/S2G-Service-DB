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
        dialog.Content = new ScrollViewer { Content = body, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        void Add(UIElement element) => body.Children.Add(element);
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
        var scan = new Button { Content = "Scan all rows", Margin = new Thickness(10,0,0,0), ToolTip = "Read all accessible source rows to estimate counts and transfer volume. No destination writes." };
        actions.Children.Add(inspect);
        actions.Children.Add(scan);
        actions.Children.Add(copy);
        Add(actions);
        var info = new TextBlock { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0,12,0,0) };
        Add(info);
        var summary = new TextBox { IsReadOnly = true, Visibility = Visibility.Collapsed, FontFamily = new System.Windows.Media.FontFamily("Consolas"),
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            MaxHeight = 210, Margin = new Thickness(0,8,0,0) };
        Add(summary);
        void InvalidateSource()
        {
            copy.IsEnabled = false;
            summary.Visibility = Visibility.Collapsed;
            info.Text = "";
        }
        pasted.PasswordChanged += (_,_) => { InvalidateSource(); inspect.IsEnabled = scan.IsEnabled = pasted.Password.Length == 0; };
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
        bool running = false;
        dialog.Closing += (_, e) => e.Cancel = running;
        foreach (var box in new[] {host, port, user, database, ca}) box.TextChanged += (_,_) => InvalidateSource();
        secret.PasswordChanged += (_,_) => InvalidateSource();
        async Task Transfer(bool write, bool readRows = false)
        {
            var name = target.Text.Trim();
            var server = host.Text.Trim().ToLowerInvariant();
            if (!Regex.IsMatch(server, @"\A[a-z0-9.-]+\z") || !ushort.TryParse(port.Text, out var number) || number == 0 ||
                user.Text.Length == 0 || database.Text.Length == 0 || secret.Password.Length == 0)
            { info.Text = "Complete the PostgreSQL connection fields."; return; }
            if (write && (!Regex.IsMatch(name, @"\A[a-z][a-z0-9_]{0,63}\z") || password.Password.Length == 0))
            { info.Text = "Enter a valid destination starting with a letter and the PulseDB password."; return; }
            bool append = existing.IsChecked == true;
            if (write && MessageBox.Show(dialog,
                $"Copy all supported tables from {server}/{database.Text} into {(append ? "existing" : "new")} database {name} in {tab.Profile.Folder}?\n\nReview access grants first. Existing users may gain access to imported data. This operation commits in batches.",
                "Confirm PostgreSQL import", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
            running = true;
            body.IsEnabled = false;
            copy.IsEnabled = false;
            info.Text = write ? "Copying and verifying tables…" : readRows ? "Scanning all accessible source rows…" : "Inspecting PostgreSQL catalog…";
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
                    ArgumentList = { Path.Combine(folder, write ? "import.mjs" : "check.mjs"), write ? name : readRows ? "scan" : "inspect" }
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
                    if (line.Contains("TABLE_CONFLICT")) conflict = true;
                    if (!write || !line.StartsWith('{')) continue;
                    try
                    {
                        using var update = JsonDocument.Parse(line);
                        var item = update.RootElement;
                        if (!item.TryGetProperty("stage", out var stage)) continue;
                        long Number(string key) => item.TryGetProperty(key, out var val) && val.TryGetInt64(out long n) ? n : 0;
                        info.Text = stage.GetString() switch {
                            "catalog" => "Source catalog ready…",
                            "copy" => $"Copying table {Number("table")}   ·   {Number("rows"):N0} rows completed",
                            "readback" => $"Checked {Number("batches"):N0} batches",
                            "constraints" => $"Applying constraints and indexes to table {Number("table")}",
                            "verify" => $"Verifying schema and {Number("rows"):N0} rows…",
                            _ => info.Text
                        };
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
                    info.Text = $"Verified {tables} tables and {json.RootElement.GetProperty("rows")} rows. Refresh the navigator to see them.";
                }
                else
                {
                    int blocked = Count("restricted") + Count("unreadable");
                    info.Text = $"{tables} tables · {Count("columns")} columns · {Count("noPrimaryKey")} without primary key · {blocked} access issues";
                    if (readRows) info.Text += $"\n{json.RootElement.GetProperty("rows").GetInt64():N0} rows · {json.RootElement.GetProperty("bytes").GetInt64()/1048576d:N2} MiB projected · {Count("overLimit")} large rows";
                    var lines = new System.Text.StringBuilder("Source → destination    /    key    /    columns    /    mapped to text");
                    foreach (var t in json.RootElement.GetProperty("mapping").EnumerateArray())
                    {
                        var sourceName = JsonSerializer.Serialize(t.GetProperty("source").GetString());
                        lines.AppendLine().Append(t.GetProperty("readable").GetBoolean() ? "" : "RESTRICTED  ")
                            .Append($"{sourceName} → {t.GetProperty("target")}    /    {t.GetProperty("key")}    /    {t.GetProperty("columns")}    /    {t.GetProperty("asText")}");
                    }
                    summary.Text = lines.ToString();
                    summary.Visibility = Visibility.Visible;
                    copy.IsEnabled = tables > 0 && blocked == 0;
                }
            }
            catch (Exception) { info.Text = "Cannot complete the transfer. Check Node.js 22+ and the Studio Transfer folder."; }
            finally { body.IsEnabled = true; running = false; if (summary.IsVisible) summary.BringIntoView(); else info.BringIntoView(); }
        }
        inspect.Click += async (_,_) => await Transfer(false);
        scan.Click += async (_,_) => await Transfer(false,true);
        copy.Click += async (_,_) => await Transfer(true);
        dialog.ShowDialog();
    }
}

using Microsoft.Win32;
using System.ComponentModel;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace PulseDB.Studio;

public partial class MainWindow : Window
{
    static readonly string[] Palette = ["#57E4BB", "#79BFFF", "#CAABFF", "#FFBE6A", "#FF8798"];
    readonly string root;
    readonly Catalog catalog;
    readonly List<Workspace> workspaces = [];
    List<Connection> profiles;
    Workspace? active;
    Guid editing;
    string accent = Palette[0];
    bool busy, finished, filtering;
    static Brush Paint(string color) => (Brush)new BrushConverter().ConvertFromString(color)!;
    static Visibility ShowIf(bool value) => value ? Visibility.Visible : Visibility.Collapsed;

    public MainWindow(string root)
    {
        this.root = root;
        catalog = new(root);
        profiles = catalog.Read();
        InitializeComponent();
        ApplyTheme(File.Exists(Path.Combine(root,"light-mode")));
        VersionTag.Text = $"PulseDB Studio   /   v{Workspace.Version}   •   Windows x64";
        foreach (var color in Palette)
        {
            var swatch = new Button
            {
                Tag = color, Background = Paint(color), Foreground = Paint("#0A1520"),
                Height = 25, Width = 25, Margin = new Thickness(0, 5, 5, 4), Padding = new Thickness(0),
                ToolTip = color
            };
            swatch.Click += (_, _) => SetColor(color);
            Colors.Children.Add(swatch);
        }
        RefreshList();
        Display(null);
        if (profiles.Count == 0) Edit(null);
        else Saved.SelectedIndex = 0;
    }

    bool light;
    bool lastError;
    Brush AccentBrush(string hex)
    {
        if (!light) return Paint(hex);
        int i = Array.IndexOf(Palette, hex);
        return Paint(i switch { 1 => "#16599B", 2 => "#7045A0", 3 => "#8B5300", 4 => "#AC274B", _ => "#006C59" });
    }
    void ApplyTheme(bool useLight)
    {
        light = useLight;
        void Set(string key, string dark, string pale) => Resources[key] = Paint(light ? pale : dark);
        Set("Canvas","#10141B","#F4F7FB");
        Set("Ink","#DFE9F5","#152B43");
        Set("Edge","#344253","#C3D0DF");
        Set("FieldFill","#0E131A","#FAFCFF");
        Set("Bar","#11161F","#EDF2F8");
        Set("Panel","#161C25","#FFFFFF");
        Set("ButtonFill","#1C2632","#EAF0F7");
        Set("Hover","#202B38","#EFF5FA");
        Set("Selection","#21383F","#D7F3EB");
        Set("Dim","#9AAEC4","#4A6079");
        Set("Mint","#57E4BB","#006C59");
        Set("Danger","#FFB2A5","#AE2934");
        Set("PrimaryText","#09281F","#FFFFFF");
        Theme.Content = light ? "Dark mode" : "Light mode";
        Theme.ToolTip = "Switch all workspaces to " + (light ? "dark" : "light") + " mode";
        Feedback.Foreground = (Brush)Resources[lastError ? "Danger" : "Mint"];
    }
    async void ThemeClick(object sender, RoutedEventArgs args)
    {
        ApplyTheme(!light);
        Display(active);
        try {
            var file = Path.Combine(root,"light-mode");
            Directory.CreateDirectory(root);
            if (light) File.WriteAllText(file,"light");
            else File.Delete(file);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        { Status.Text = "Theme applied for this session. Could not save preference."; }
        foreach (var workspace in workspaces.ToArray())
            await workspace.ApplyTheme(light);
    }

    void SetColor(string value)
    {
        accent = value;
        foreach (Button b in Colors.Children) b.Content = value == (string)b.Tag ? "✓" : "";
    }

    void RefreshList()
    {
        filtering = true;
        var query = Filter.Text.Trim();
        var rows = profiles.Where(p => p.Name.Contains(query, StringComparison.OrdinalIgnoreCase) ||
                p.Endpoint.Contains(query, StringComparison.OrdinalIgnoreCase))
            .OrderBy(p => p.Name, StringComparer.CurrentCultureIgnoreCase).ToList();
        Count.Text = rows.Count.ToString();
        Empty.Text = rows.Count != 0 ? "" : profiles.Count == 0 ? "No saved connections yet" : "No matches";
        Saved.ItemsSource = rows;
        Saved.SelectedItem = rows.Find(p => p.Id == editing);
        filtering = false;
    }

    void Edit(Connection? p)
    {
        editing = p?.Id ?? Guid.Empty;
        Heading.Text = p?.Name ?? "New connection";
        Alias.Text = p?.Name ?? "";
        MaintenanceKey.Clear();
        Offline.IsExpanded = false;
        Folder.Text = p?.Folder ?? "";
        LargeScanCache.IsChecked = p is { Local: true, LargeScanCache: true };
        AdaptiveCommit.IsChecked = p is { Local: true, AdaptiveCommit: true };
        CheckpointSize.Text = (p?.CheckpointMiB ?? Connection.DefaultCheckpointMiB).ToString();
        ServerHost.Text = p?.Host ?? "127.0.0.1";
        Port.Text = p is { Local: false } ? p.Port.ToString() : "";
        User.Text = p?.User ?? "admin";
        Secret.Clear();
        Confirm.Clear();
        Sample.IsChecked = false;
        if (p?.Local == true) Local.IsChecked = true;
        else Remote.IsChecked = true;
        SetColor(p?.Color ?? Palette[profiles.Count % Palette.Length]);
        Remove.Visibility = Copy.Visibility = ShowIf(p != null);
        Create.Visibility = ShowIf(p == null);
        Feedback.Text = "";
        if (p == null || !ReferenceEquals(Saved.SelectedItem, p)) RefreshList();
    }

    void ModeChanged(object sender, RoutedEventArgs args)
    {
        bool remote = Remote.IsChecked == true, create = Create.IsChecked == true;
        Network.Visibility = ShowIf(remote);
        Disk.Visibility = ShowIf(!remote);
        Setup.Visibility = ShowIf(create);
        MaintenanceKey.Clear();
        Offline.Visibility = Migrations.Visibility = ShowIf(!remote && !create);
        Test.Visibility = ShowIf(remote);
        Save.Visibility = ShowIf(!create);
        Connect.Content = create ? "Create and connect" : "Save and connect";
        User.IsReadOnly = create;
        Secret.Clear();
        Confirm.Clear();
        Feedback.Text = "";
        if (create)
        {
            User.Text = "admin";
            if (Folder.Text == "") Folder.Text = Path.Combine(root, "demo.db");
        }
        Hint.Text = remote ? "Use a local HTTP port or a public HTTPS URL. Leave the port blank to use the URL."
            : create ? "Choose a new folder. Studio will initialize it with the bundled PulseDB server."
            : "Open an existing PulseDB store. Disconnect to stop its server.";
    }

    Connection ReadFields()
    {
        var name = Alias.Text.Trim();
        var user = User.Text.Trim();
        if (name == "" || user == "") throw new ArgumentException("Enter a connection name and database user.");
        if (profiles.Any(p => p.Id != editing && p.Name.Equals(name, StringComparison.OrdinalIgnoreCase)))
            throw new ArgumentException("Choose a unique connection name.");
        ushort port = 0;
        int checkpointMiB = Connection.DefaultCheckpointMiB;
        var folder = "";
        if (Remote.IsChecked == true) port = (ushort)ReadAddress().Port;
        else
        {
            folder = Folder.Text.Trim();
            if (!Path.IsPathFullyQualified(folder) || folder.StartsWith(@"\\"))
                throw new ArgumentException("Select a local folder using its full path.");
            folder = Path.GetFullPath(folder);
            if (!int.TryParse(CheckpointSize.Text, out checkpointMiB) || checkpointMiB < 0)
                throw new ArgumentException("Enter a whole number of MiB or 0 for manual checkpoints.");
        }
        return new(editing == Guid.Empty ? Guid.NewGuid() : editing, name, user, folder, port, accent, port == 0 ? "127.0.0.1" : ReadAddress().GetLeftPart(UriPartial.Scheme) + ReadAddress().Host,
            port == 0 && LargeScanCache.IsChecked == true, port == 0 && AdaptiveCommit.IsChecked == true, checkpointMiB);
    }

    Uri ReadAddress()
    {
        var port = string.IsNullOrWhiteSpace(Port.Text) ? (ushort)0 : ReadPort();
        return Connection.Resolve(ServerHost.Text, port);
    }
    ushort ReadPort()
    {
        if (!ushort.TryParse(Port.Text, out var port) || port == 0)
            throw new ArgumentException("Enter an HTTP port from 1 to 65535.");
        var native = workspaces.Find(w => w.NativeAddress == $"127.0.0.1:{port}");
        if (native != null && ServerHost.Text is "127.0.0.1" or "localhost" or "http://127.0.0.1")
            throw new ArgumentException($"Port {port} is the native TLS driver port for {native.Profile.Name}. Enter {native.Address.Port} in HTTP port to connect with Studio.");
        return port;
    }

    void Persist(Connection? p)
    {
        if (profiles.Find(item => item.Id == editing) is { } old &&
            (p == null || Vault.Key(p) != Vault.Key(old))) Vault.Forget(old);
        var next = profiles.Where(item => item.Id != editing).ToList();
        if (p != null) next.Add(p);
        catalog.Write(next);
        profiles = next;
        Filter.Clear();
        Edit(p);
    }

    async Task Apply(bool connect)
    {
        var profile = ReadFields();
        var existing = workspaces.Find(w => w.Profile.Id == profile.Id);
        if (existing != null && existing.Profile != profile)
            throw new ArgumentException("Disconnect this workspace before editing its connection.");
        if (Create.IsChecked == true)
        {
            if (Secret.Password != Confirm.Password) throw new ArgumentException("The passwords do not match.");
            try { await Server.Create(profile.Folder, Secret.Password, Sample.IsChecked == true); }
            finally { Secret.Clear(); Confirm.Clear(); }
        }
        if (existing == null) Persist(profile);
        if (connect) await Open(profile);
        else Report("Connection saved.");
    }

    async Task Open(Connection profile)
    {
        var existing = workspaces.Find(w => w.Profile.Id == profile.Id);
        if (existing != null) { Display(existing); return; }
        var server = new Server();
        var tab = new Workspace(profile, server, light);
        try
        {
            await server.Start(profile);
            Body.Children.Add(tab.View);
            await tab.Initialize(root);
        }
        catch
        {
            Body.Children.Remove(tab.View);
            await tab.DisposeAsync();
            throw;
        }
        tab.Tab.Click += (_, _) => Display(tab);
        tab.Tab.Margin = new Thickness(0, 0, 4, 0);
        tab.Tab.Padding = new Thickness(14, 5, 14, 5);
        tab.Tab.Foreground = Paint(profile.Color);
        Tabs.Children.Add(tab.Tab);
        workspaces.Add(tab);
        Display(tab);
        if (!tab.Opening.IsCompleted) _ = RefreshWhenOpen(tab);
    }

    async Task RefreshWhenOpen(Workspace tab)
    {
        await tab.Opening;
        if (!busy && workspaces.Contains(tab) && (active == tab || active == null))
            Display(active);
    }

    void Display(Workspace? current)
    {
        active = current;
        Manager.Visibility = ShowIf(current == null);
        Home.BorderBrush = (Brush)Resources[current == null ? "Mint" : "Edge"];
        CloseTab.Visibility = ShowIf(current != null);
        HttpEndpoint.Visibility = ShowIf(current?.Ready == true);
        Managed.Children.Clear();
        if (current == null)
        {
            foreach (var item in workspaces.Where(w => w.Profile.Local && w.Ready))
            {
                var button = new Button { Content = $"{item.Profile.Name}  ·  HTTP {item.Address.Port}",
                    ToolTip = "Use this running server's HTTP port", Padding = new Thickness(9,4,9,4),
                    Margin = new Thickness(0,7,7,0), Foreground = AccentBrush(item.Profile.Color) };
                button.Click += (_, _) => { ServerHost.Text = "127.0.0.1"; Port.Text = item.Address.Port.ToString(); Feedback.Text = ""; };
                Managed.Children.Add(button);
            }
        }
        ImportPg.Visibility = ShowIf(current is { Ready: true, Profile.Local: true });
        TlsEndpoint.Visibility = ShowIf(current?.NativeAddress != null);
        HttpEndpoint.Content = $"{current?.Address.Scheme.ToUpperInvariant()}  {current?.Address.Authority}";
        TlsEndpoint.Content = $"Native TLS  {current?.NativeAddress}";
        foreach (var tab in workspaces)
        {
            tab.View.Visibility = ShowIf(tab == current);
            tab.Tab.Foreground = AccentBrush(tab.Profile.Color);
            tab.Tab.Background = (Brush)Resources[tab == current ? "Selection" : "Panel"];
            tab.Tab.BorderBrush = tab == current ? AccentBrush(tab.Profile.Color) : (Brush)Resources["Edge"];
        }
        current?.Tab.BringIntoView();
        Title = current == null ? "PulseDB Studio" : $"{current.Profile.Name}  —  PulseDB Studio";
        Status.Text = current == null ? $"{workspaces.Count} open   •   Ctrl+N  New connection     Ctrl+Tab  Switch workspace"
            : $"{current.Profile.Name}    •    {(!current.Ready ? current.Opening.IsCompleted ? "Startup failed" : "Opening store…" : current.Profile.Local ? "Managed server" : "Attached server")}";
    }

    void CopyEndpoint(object sender, RoutedEventArgs args)
    {
        var address = sender == TlsEndpoint ? active?.NativeAddress : active?.Address.Authority;
        if (address == null) return;
        try { Clipboard.SetText(address); Status.Text = $"Copied  {address}"; }
        catch (System.Runtime.InteropServices.COMException) { Status.Text = "Clipboard is busy. Please try again."; }
    }

    void Report(string info, bool error = false)
    {
        Feedback.Text = info;
        lastError = error;
        Feedback.Foreground = (Brush)Resources[error ? "Danger" : "Mint"];
    }

    async Task Run(string message, Func<Task> action)
    {
        if (busy) return;
        busy = true;
        IsEnabled = false;
        Status.Text = message;
        Report(message);
        try { await action(); }
        catch (Exception ex) { Display(null); Report(ex.Message, true); }
        finally
        {
            busy = false;
            IsEnabled = true;
            Display(active);
        }
    }

    async Task CloseWorkspace(Workspace tab)
    {
        workspaces.Remove(tab);
        announced.Remove(tab);
        Tabs.Children.Remove(tab.Tab);
        Display(workspaces.LastOrDefault());
        try { await tab.DisposeAsync(); }
        finally { Body.Children.Remove(tab.View); }
    }

    bool ConfirmClose(string message) => MessageBox.Show(this, message + "\nUnsaved SQL and staged edits will be discarded.",
        "PulseDB Studio", MessageBoxButton.OKCancel, MessageBoxImage.Warning, MessageBoxResult.Cancel) == MessageBoxResult.OK;

    async void ClosingWindow(object? sender, CancelEventArgs args)
    {
        if (finished) return;
        if (busy) { args.Cancel = true; return; }
        if (tray != null && !exiting && workspaces.Count > 0)
        {
            args.Cancel = true;
            Hide();
            return;
        }
        if (workspaces.Count == 0) return;
        args.Cancel = true;
        if (!ConfirmClose("Close all workspaces and stop managed servers?")) return;
        await Run("Closing workspaces…", async () =>
        {
            foreach (var tab in workspaces.ToList()) await CloseWorkspace(tab);
            finished = true;
        });
        if (finished) await Dispatcher.InvokeAsync(Close);
    }

    void Shortcut(object sender, KeyEventArgs e)
    {
        if (busy || Keyboard.Modifiers != ModifierKeys.Control) return;
        switch (e.Key)
        {
            case Key.N: NewClick(sender, e); break;
            case Key.D1: Display(null); break;
            case Key.W: DisconnectClick(sender, e); break;
            case Key.Tab:
                int index = active == null ? 0 : workspaces.IndexOf(active) + 1;
                Display(workspaces.ElementAtOrDefault(index));
                break;
            default: return;
        }
        e.Handled = true;
    }

    void Search(object sender, TextChangedEventArgs args) => RefreshList();
    void SelectProfile(object sender, SelectionChangedEventArgs args)
    {
        if (!filtering && Saved.SelectedItem is Connection profile) Edit(profile);
    }
    void HomeClick(object sender, RoutedEventArgs args) => Display(null);
    void NewClick(object sender, RoutedEventArgs args) { Display(null); Filter.Clear(); Edit(null); Alias.Focus(); }
    async void SampleClick(object sender, RoutedEventArgs args)
    {
        string path = Path.Combine(root, "demo.db");
        Filter.Clear();
        var saved = profiles.Find(p => p.Folder.Equals(path, StringComparison.OrdinalIgnoreCase));
        if (saved != null)
        {
            Edit(saved);
            await Run("Opening sample…", () => Open(saved));
            return;
        }
        Edit(null);
        Alias.Text = "Retail sandbox";
        Folder.Text = path;
        if (Directory.Exists(path))
        {
            Local.IsChecked = true;
            Report("The demo folder already exists. Sign in with its current admin password.");
            return;
        }
        Create.IsChecked = true;
        Sample.IsChecked = true;
        Secret.Focus();
        Secret.BringIntoView();
    }
    void CopyClick(object sender, RoutedEventArgs args)
    {
        if (profiles.Find(p => p.Id == editing) is not { } p) return;
        Edit(null);
        Alias.Text = p.Name + " copy";
        User.Text = p.User;
        if (p.Local)
        {
            Local.IsChecked = true;
            Folder.Text = p.Folder;
            LargeScanCache.IsChecked = p.LargeScanCache;
            AdaptiveCommit.IsChecked = p.AdaptiveCommit;
            CheckpointSize.Text = p.CheckpointMiB.ToString();
        }
        else { ServerHost.Text = p.Host; Port.Text = p.Port.ToString(); }
    }
    async void RemoveClick(object sender, RoutedEventArgs args)
    {
        if (workspaces.Any(w => w.Profile.Id == editing)) { Report("Disconnect this workspace before removing its profile.", true); return; }
        if (MessageBox.Show(this, "Remove this connection from Studio? The database will remain untouched.",
            "Remove connection", MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) == MessageBoxResult.Yes)
            await Run("Removing connection…", () => { Persist(null); return Task.CompletedTask; });
    }
    void BrowseClick(object sender, RoutedEventArgs args)
    {
        var dialog = new OpenFolderDialog { Title = Create.IsChecked == true ? "Select a parent folder" : "Select a PulseDB store" };
        if (dialog.ShowDialog(this) == true)
            Folder.Text = Create.IsChecked == true ? Path.Combine(dialog.FolderName, "demo.db") : dialog.FolderName;
    }
    async void MaintainClick(object sender, RoutedEventArgs args)
    {
        var command = (string)((Button)sender).Tag;
        var source = Folder.Text.Trim();
        string? destination = null;
        if (command is not ("check" or "recover"))
        {
            var picker = new OpenFolderDialog { Title = $"Choose a private parent folder for {command}" };
            if (picker.ShowDialog(this) != true) return;
            destination = Path.Combine(picker.FolderName, $"PulseDB-{command}-{DateTime.Now:yyyyMMdd-HHmmss}");
            if (MessageBox.Show(this, $"Copy the entire store from {source} to {destination}?\n\nThe destination will contain sensitive data. The original store will remain in place.",
                "Confirm " + command, MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
        }
        var password = MaintenanceKey.Password;
        MaintenanceKey.Clear();
        await Run($"Offline {command} in progress…", async () =>
        {
            if (workspaces.Any(w => w.Profile.Local && Path.GetFullPath(w.Profile.Folder).Equals(Path.GetFullPath(source), StringComparison.OrdinalIgnoreCase)))
                throw new IOException("Disconnect this store first.");
            if (command == "recover")
            {
                var preview = await Server.Maintain(command, source, password);
                Report(preview);
                var picker = new OpenFolderDialog { Title = "Choose a private parent folder for a recovered copy" };
                if (MessageBox.Show(this, $"{source}\n\n{preview}\n\nKeep all writers stopped and preserve an independent backup. Select a destination for a new copy?",
                    "Read-only recovery preview", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes ||
                    picker.ShowDialog(this) != true) return;
                destination = Path.Combine(picker.FolderName, $"PulseDB-recovered-{DateTime.Now:yyyyMMdd-HHmmss}");
                if (MessageBox.Show(this, $"Recover into {destination}?\n\nThe original stays in place. Verify receipts and backups before using this copy. Studio will not switch stores.",
                    "Confirm recovery", MessageBoxButton.YesNo, MessageBoxImage.Warning, MessageBoxResult.No) != MessageBoxResult.Yes) return;
                if (await Server.Maintain(command, source, password) != preview)
                    throw new IOException("The source changed. Preview recovery again.");
            }
            Report(await Server.Maintain(command, source, password, destination));
        });
        Feedback.BringIntoView();
    }

    async void TestClick(object sender, RoutedEventArgs args) => await Run("Testing connection…", async () =>
    {
        var address = ReadAddress();
        await Server.Check(address);
        Report($"{address.Authority} is ready. Authentication is checked at sign-in.");
    });
    async void SaveClick(object sender, RoutedEventArgs args) => await Run("Saving…", () => Apply(false));
    async void ConnectClick(object sender, RoutedEventArgs args) => await Run("Opening workspace…", () => Apply(true));
    async void DoubleClickProfile(object sender, MouseButtonEventArgs args)
    {
        if (Saved.SelectedItem is Connection profile) await Run("Opening workspace…", () => Open(profile));
    }
    async void DisconnectClick(object sender, RoutedEventArgs args)
    {
        if (active is { } tab && ConfirmClose($"Disconnect {tab.Profile.Name}?"))
            await Run("Disconnecting…", () => CloseWorkspace(tab));
    }
}

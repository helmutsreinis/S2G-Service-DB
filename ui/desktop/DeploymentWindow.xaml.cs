using Microsoft.Win32;
using System.Windows;
using System.Windows.Controls;

namespace PulseDB.Studio;

public partial class MainWindow
{
    void DeployClick(object sender, RoutedEventArgs e) => new DeploymentWindow(this).ShowDialog();
}

public partial class DeploymentWindow : Window
{
    bool busy;
    string? hash;
    SshDeployment? reviewed;

    public DeploymentWindow(Window owner)
    {
        InitializeComponent();
        Owner = owner;
        Resources.MergedDictionaries.Add(owner.Resources);
        Closing += (_, e) => e.Cancel = busy;
        Settings.AddHandler(TextBox.TextChangedEvent, new TextChangedEventHandler((_,_) => Reset()));
        Linux.Checked += (_,_) => Reset();
        WindowsTarget.Checked += (_,_) => Reset();
        Reset();
    }

    void Reset()
    {
        hash = null;
        reviewed = null;
        Deploy.IsEnabled = Secrets.IsEnabled = false;
        Secret.Clear();
        Repeat.Clear();
        bool windows = WindowsTarget.IsChecked == true;
        Package.Visibility = windows ? Visibility.Collapsed : Visibility.Visible;
        Requirements.Text = "Use a verified OpenSSH host key and a key loaded in your SSH agent. " +
            (windows ? "Sign in as an administrator. Studio uploads its bundled Windows server."
                     : "Use root or passwordless sudo. Select a Linux pulsedb build supporting init --database.");
        Summary.Text = "Check the target before deployment";
        Detail.Text = "Checks service name, installation paths and ports. Both listeners stay on 127.0.0.1.";
        Status.Text = "";
    }

    SshDeployment ReadPlan()
    {
        static int Number(TextBox field) => int.TryParse(field.Text,out int n) ? n : 0;
        bool windows = WindowsTarget.IsChecked == true;
        return new(Host.Text.Trim(), Login.Text.Trim(), Number(Port), windows, Database.Text.Trim(),
            Number(Native), Number(Http), windows ? Path.Combine(AppContext.BaseDirectory, "pulsedb.exe") : Binary.Text.Trim());
    }

    void BrowseClick(object sender, RoutedEventArgs e)
    {
        var picker = new OpenFileDialog { Title="Select a Linux pulsedb executable", Filter="PulseDB server|pulsedb*|All files|*.*" };
        if (picker.ShowDialog(this) == true) Binary.Text = picker.FileName;
    }

    void CopyClick(object sender, RoutedEventArgs e)
    {
        try { Clipboard.SetText(Tunnel.Text); }
        catch { Status.Text = "Clipboard unavailable. Select and copy the command below."; }
    }

    void CheckClick(object sender, RoutedEventArgs e) { Reset(); _ = Execute(false); }

    void DeployClick(object sender, RoutedEventArgs e)
    {
        if (busy || hash == null || reviewed == null || reviewed != ReadPlan()) return;
        if (Secret.Password != Repeat.Password || Secret.Password.Length == 0) {
            Status.Text = "Enter the same new admin password twice.";
            return;
        }
        if (MessageBox.Show(this, $"Install {reviewed.Service} on {reviewed.User}@{reviewed.Host}:{reviewed.Port}?\n\n" +
            $"{Summary.Text}\n{Detail.Text}\n\nThis creates a persistent service and an empty database. A failed deployment may leave files or a service. Review the host before retrying.",
            "Approve deployment",MessageBoxButton.YesNo,MessageBoxImage.Warning,MessageBoxResult.No)==MessageBoxResult.Yes)
            _ = Execute(true);
    }

    async Task Execute(bool apply)
    {
        if (busy) return;
        busy = true;
        Check.IsEnabled = Deploy.IsEnabled = Settings.IsEnabled = Secrets.IsEnabled = CloseButton.IsEnabled = false;
        Spinner.Visibility = Visibility.Visible;
        var plan = ReadPlan();
        Status.Text = apply ? "Rechecking host and executable…" : "Checking SSH access, ports and prerequisites…";
        try {
            var progress = new Progress<string>(message => { if (busy) Status.Text = message; });
            hash = await plan.Run(apply ? hash : null,apply ? Secret.Password : null,progress);
            if (!apply) {
                reviewed = plan;
                Summary.Text = $"{plan.Service}   ·   {(plan.Windows ? "Windows service" : "systemd")}   ·   Automatic startup";
                Detail.Text = $"{plan.PathOnHost}\nLoopback   ·   TLS {plan.Native}   ·   HTTP {plan.Http}\nSHA-256   {hash}";
                Status.Text = "Host check passed. Verify the package hash and set the PulseDB admin password.";
            } else {
                After.Visibility = Visibility.Visible;
                Tunnel.Text = plan.Tunnel;
                Status.Text = $"Healthy   ·   {plan.Service} starts at boot. After opening the tunnel, choose Running server at 127.0.0.1:{plan.Http} and sign in as admin.";
            }
        } catch (Exception ex) {
            hash = null;
            reviewed = null;
            Status.Text = (ex is OperationCanceledException ? "SSH request timed out." : ex.Message) +
                (apply ? $" Check {plan.Service} on the host before retrying." : "");
        } finally {
            busy = false;
            Secret.Clear();
            Repeat.Clear();
            Spinner.Visibility = Visibility.Collapsed;
            CloseButton.IsEnabled = true;
            Check.IsEnabled = Settings.IsEnabled = After.Visibility != Visibility.Visible;
            Deploy.IsEnabled = Secrets.IsEnabled = Check.IsEnabled && reviewed != null;
        }
    }
}

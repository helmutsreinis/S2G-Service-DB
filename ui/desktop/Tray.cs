using System.Text.Json;
using System.Windows;
using System.Windows.Threading;
using Forms = System.Windows.Forms;

namespace PulseDB.Studio;

public partial class MainWindow
{
    static readonly string[] AlertNames = ["Slow query", "Blocked request", "Idle transaction", "Mean sync time",
        "Writer queue", "Active WAL", "Webhook backlog", "Check failed. Verify sign-in and permissions."];
    readonly DispatcherTimer heartbeat = new() { Interval = TimeSpan.FromSeconds(5) };
    readonly Dictionary<Workspace, HashSet<int>> announced = new();
    Forms.NotifyIcon? tray;
    bool exiting, sampling;
    bool smokeMode;
    readonly List<string> testNotices = [];

    internal void RestoreStudio()
    {
        if (finished) return;
        Show();
        if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
        Activate();
    }

    async void TrayClick(object sender, RoutedEventArgs args)
    {
        if (tray != null) { await StopTray(); return; }
        if (MessageBox.Show(this,
            "Keep all open workspaces signed in and local servers running when the window closes?\n\n" +
            "Windows can show connection names and rule names on your lock screen. Enable rules under the bell. " +
            "Use Exit in the tray to disconnect and stop monitoring.",
            "Enable tray alerts for this launch?", MessageBoxButton.OKCancel, MessageBoxImage.Question,
            MessageBoxResult.Cancel) == MessageBoxResult.OK)
            StartTray();
    }

    void StartTray()
    {
        if (tray != null) return;
        var menu = new Forms.ContextMenuStrip();
        menu.Items.Add("Open PulseDB Studio", null, (_,_) => RestoreStudio());
        menu.Items.Add("Send test notification", null, (_,_) =>
            tray?.ShowBalloonTip(8000, "PulseDB Studio", "Tray alerts are enabled. This is a test notification.", Forms.ToolTipIcon.Info));
        menu.Items.Add("Stop monitoring and open Studio", null, async (_,_) => { RestoreStudio(); await StopTray(); });
        menu.Items.Add("Exit PulseDB Studio…", null, (_,_) =>
        {
            RestoreStudio();
            exiting = true;
            try { Close(); } finally { exiting = false; }
        });
        tray = new Forms.NotifyIcon {
            Text = "PulseDB Studio · Tray alerts",
            Icon = System.Drawing.Icon.ExtractAssociatedIcon(Environment.ProcessPath!) ?? System.Drawing.SystemIcons.Application,
            ContextMenuStrip = menu, Visible = !smokeMode
        };
        tray.DoubleClick += (_,_) => RestoreStudio();
        tray.BalloonTipClicked += (_,_) => RestoreStudio();
        TrayButton.Content = "Tray alerts · On";
        heartbeat.Tick += OnHeartbeat;
        heartbeat.Start();
        _ = SampleTray();
    }

    void DisposeTray()
    {
        heartbeat.Stop();
        heartbeat.Tick -= OnHeartbeat;
        if (tray == null) return;
        tray.Visible = false;
        tray.ContextMenuStrip?.Dispose();
        tray.Icon?.Dispose();
        tray.Dispose();
        tray = null;
        announced.Clear();
    }

    protected override void OnClosed(EventArgs e)
    {
        DisposeTray();
        base.OnClosed(e);
    }

    async Task StopTray()
    {
        DisposeTray();
        TrayButton.Content = "Tray alerts";
        foreach (var tab in workspaces.ToArray())
            try { await tab.View.ExecuteScriptAsync("delete document.body.dataset.tray;window.dispatchEvent(new Event('studio-tray'))"); }
            catch (Exception ex) when (ex is InvalidOperationException or System.Runtime.InteropServices.COMException) { }
    }

    async void OnHeartbeat(object? sender, EventArgs args) => await SampleTray();

    async Task SampleTray()
    {
        if (sampling || tray == null) return;
        var current = tray;
        sampling = true;
        try
        {
            var messages = new List<string>();
            foreach (var tab in workspaces.ToArray())
            {
                if (tray != current) return;
                if (!tab.Ready) continue;
                int[] ids;
                try
                {
                    // A native timer keeps the checks moving even when WebView timers are throttled.
                    const string script = """
                        (() => {
                          const d=document.body?.dataset;
                          if(!d)return [];
                          if(d.tray!=='on'){
                            d.tray='on';
                            window.dispatchEvent(new Event('studio-tray'));
                          }else window.dispatchEvent(new Event('studio-check'));
                          return JSON.parse(d.alerts||'[]');
                        })()
                        """;
                    var result = await tab.View.ExecuteScriptAsync(script).WaitAsync(TimeSpan.FromSeconds(3));
                    ids = JsonSerializer.Deserialize<int[]>(result) ?? [7];
                }
                catch (Exception ex) when (ex is InvalidOperationException or TimeoutException or JsonException or System.Runtime.InteropServices.COMException)
                { ids = [7]; }
                if (!workspaces.Contains(tab) || tray != current) continue;
                var next = ids.Where(i => i >= 0 && i < AlertNames.Length).ToHashSet();
                var fresh = next.Except(announced.GetValueOrDefault(tab) ?? []).Select(i => AlertNames[i]).ToArray();
                announced[tab] = next;
                if (fresh.Length != 0) messages.Add(tab.Profile.Name + " · " + string.Join(", ",fresh));
            }
            if (messages.Count > 0 && tray == current)
            {
                string text = string.Join("\n",messages);
                if (text.Length > 240) text = text[..237] + "…";
                if (smokeMode) testNotices.Add(text);
                else current.ShowBalloonTip(8000,"PulseDB Studio · Alerts",text,Forms.ToolTipIcon.Warning);
            }
        }
        finally { sampling = false; }
    }
}

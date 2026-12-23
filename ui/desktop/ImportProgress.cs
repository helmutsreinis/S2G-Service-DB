using System.Diagnostics;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;

namespace PulseDB.Studio;

internal sealed class ImportProgress : StackPanel
{
    readonly TextBlock heading = new() { FontWeight = FontWeights.SemiBold };
    readonly TextBlock tableName = new() { TextWrapping = TextWrapping.Wrap };
    readonly ProgressBar bar = new() { Height = 8, Margin = new Thickness(0,7,0,7) };
    readonly TextBlock detail = new() { TextWrapping = TextWrapping.Wrap };
    readonly TextBlock timing = new() { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0,4,0,0) };
    readonly Stopwatch clock = new();
    readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromSeconds(1) };
    double phaseStart, rate, remaining, completed;
    long rows, tables;
    string phase = "";

    public ImportProgress(Brush accent)
    {
        Visibility = Visibility.Collapsed;
        Margin = new Thickness(24,12,24,16);
        bar.Foreground = accent;
        timing.Foreground = accent;
        Children.Add(heading);
        Children.Add(tableName);
        Children.Add(bar);
        Children.Add(detail);
        Children.Add(timing);
        timer.Tick += (_,_) => RefreshTime();
    }

    public void Begin()
    {
        phase = "";
        rate = rows = 0;
        heading.Text = "Preparing import…";
        tableName.Text = detail.Text = timing.Text = "";
        bar.Value = 0;
        bar.IsIndeterminate = true;
        Visibility = Visibility.Visible;
        clock.Restart();
        timer.Start();
    }

    static string Duration(double seconds) =>
        seconds >= 86400 ? $"{seconds / 86400:N1} days" : TimeSpan.FromSeconds(seconds).ToString(@"hh\:mm\:ss");

    void RefreshTime()
    {
        var elapsed = clock.Elapsed.TotalSeconds;
        var span = elapsed - phaseStart;
        if (phase == "Copy" && span >= .5) rate = rows / span;
        var eta = "Estimating…";
        if (span >= 1 && phase != "")
        {
            double seconds = phase == "Copy" && remaining > 0 && rate > 0
                ? remaining / rate
                : completed > 0 ? span * (tables - completed) / completed : 0;
            if (seconds > 0) eta = $"~{Duration(Math.Ceiling(seconds))} left in phase";
        }
        var speed = rate > 0 ? $"{rate:N0} rows/s average" : "Measuring speed…";
        timing.Text = $"{speed}  ·  {Duration(elapsed)} elapsed  ·  {eta}";
    }

    public void Update(JsonElement item)
    {
        long N(string key) => item.TryGetProperty(key, out var v) && v.TryGetInt64(out var n) ? n : 0;
        string Name(string key) => item.TryGetProperty(key, out var v)
            ? Regex.Replace(v.GetString() ?? "", @"[\p{C}\p{Zl}\p{Zp}]", " ") : "";
        var stage = Name("stage");
        var next = stage switch {
            "copy" or "readback" or "write" or "count" => "Copy",
            "constraints" => "Indexes and constraints",
            "verify" => "Verification",
            _ => ""
        };
        if (next == "") return;
        if (phase != next)
        {
            RefreshTime();
            if (phase == "Copy") rate = rows / Math.Max(.001, clock.Elapsed.TotalSeconds - phaseStart);
            phaseStart = clock.Elapsed.TotalSeconds;
            phase = next;
        }
        long table = N("table"), local = N("tableRows"), estimate = N("estimate");
        tables = N("tables");
        rows = N("rows");
        completed = table - 1;
        remaining = 0;
        tableName.Text = Name("target");
        if (phase == "Copy")
        {
            tableName.Text = $"{Name("source")}  →  {Name("target")}";
            var action = stage switch {
                "count" => "Checking count", "write" => "Writing batch",
                "readback" => "Batch checked", _ => "Reading"
            };
            detail.Text = $"{action}  ·  {local:N0} rows in table  ·  {N("batches"):N0} batches checked\n" +
                $"{N("scanned"):N0} scanned  ·  {rows:N0} checked  ·  {N("bytes") / 1048576d:N2} MiB mapped";
            if (estimate > 0 && local < estimate && N("unknown") == 0)
                remaining = (double)N("remaining") + estimate - local;
            if (estimate > 0) completed += Math.Min(.99, (double)local / estimate);
        }
        else detail.Text = phase == "Verification" ? $"{rows:N0} rows verified" : $"{rows:N0} rows copied";
        heading.Text = $"{phase}  ·  Table {table:N0} of {tables:N0}";
        bar.IsIndeterminate = false;
        bar.Value = Math.Clamp(100 * completed / Math.Max(1, tables), 0, 100);
        RefreshTime();
    }

    public void Finish(bool success)
    {
        timer.Stop();
        clock.Stop();
        bar.IsIndeterminate = false;
        if (success)
        {
            heading.Text = "Verification complete";
            bar.Value = 100;
            tableName.Text = detail.Text = "";
        }
        else heading.Text = "Stopped  ·  " + heading.Text;
        timing.Text = $"{rate:N0} rows/s average  ·  {Duration(clock.Elapsed.TotalSeconds)} elapsed";
    }
}

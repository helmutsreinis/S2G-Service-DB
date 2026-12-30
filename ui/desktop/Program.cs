using System.IO;
using System.Windows;

namespace PulseDB.Studio;

static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        var root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "PulseDB", "Studio");
        bool smoke = args.SequenceEqual(new[] { "--smoke-test" });
        bool demo = args.SequenceEqual(new[] { "--orbit-demo" });
        if (smoke || demo) root = Directory.CreateTempSubdirectory("pulsedb-studio-").FullName;
        using var mutex = new Mutex(true, smoke || demo ? null : @"Local\PulseDB.Studio.Connections", out bool first);
        if (!first)
        {
            if (EventWaitHandle.TryOpenExisting(@"Local\PulseDB.Studio.Restore", out var signal))
            {
                using (signal) signal.Set();
            }
            else MessageBox.Show("PulseDB Studio is already open. Use the Connections tab to add another server.", "PulseDB Studio");
            return 0;
        }
        try
        {
            var app = new Application();
            var main = new MainWindow(root);
            using var restore = new EventWaitHandle(false, EventResetMode.AutoReset, smoke || demo ? null : @"Local\PulseDB.Studio.Restore");
            var listener = ThreadPool.RegisterWaitForSingleObject(restore,
                (_,_) => main.Dispatcher.BeginInvoke(main.RestoreStudio), null, Timeout.Infinite, false);
            if (smoke) main.ConfigureSmokeTest();
            if (demo) main.OpenOrbitDemo();
            try { return app.Run(main); }
            finally { listener.Unregister(null); }
        }
        catch (Exception ex)
        {
            if (smoke) Console.Error.WriteLine(ex);
            else MessageBox.Show(ex.Message, "Unable to start PulseDB Studio", MessageBoxButton.OK, MessageBoxImage.Error);
            return 1;
        }
    }
}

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
        if (smoke) root = Directory.CreateTempSubdirectory("pulsedb-studio-").FullName;
        using var mutex = new Mutex(true, smoke ? null : @"Local\PulseDB.Studio.Connections", out bool first);
        if (!first)
        {
            MessageBox.Show("PulseDB Studio is already open. Use the Connections tab to add another server.", "PulseDB Studio");
            return 0;
        }
        try
        {
            var app = new Application();
            var main = new MainWindow(root);
            if (smoke) main.ConfigureSmokeTest();
            return app.Run(main);
        }
        catch (Exception ex)
        {
            if (smoke) Console.Error.WriteLine(ex);
            else MessageBox.Show(ex.Message, "Unable to start PulseDB Studio", MessageBoxButton.OK, MessageBoxImage.Error);
            return 1;
        }
    }
}

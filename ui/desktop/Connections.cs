using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Text;
using System.Text.Json;

namespace PulseDB.Studio;

// Only connection metadata belongs here. Optional credentials live in Windows Credential Manager.
internal sealed record Connection(Guid Id, string Name, string User, string Folder, ushort Port, string Color, string Host = "127.0.0.1", bool LargeScanCache = false, bool AdaptiveCommit = false)
{
    public bool Local => Port == 0;
    public string Endpoint => Local ? Folder : Address.GetLeftPart(UriPartial.Authority);
    public Uri Address => Resolve(Host, Port);
    public static Uri Resolve(string host, ushort port)
    {
        host = host.Trim();
        if (host.Length == 0 || host.Contains('\\') || host.Contains('@') || host.Contains('?') || host.Contains('#'))
            throw new ArgumentException("Enter a host or root HTTPS URL without credentials.");
        var local = host is "127.0.0.1" or "localhost";
        var value = host.Contains("://") ? host : (local ? "http://" : "https://") + host;
        if (!Uri.TryCreate(value, UriKind.Absolute, out var uri) || uri.AbsolutePath != "/" ||
            !string.IsNullOrEmpty(uri.UserInfo) || uri.Port <= 0 ||
            (uri.Scheme != "https" && !(uri.Scheme == "http" && uri.Host is "127.0.0.1" or "localhost")))
            throw new ArgumentException("Public servers require a root HTTPS URL. HTTP is available on localhost.");
        if (port == 0 && !host.Contains("://") && local)
            throw new ArgumentException("Enter the local HTTP port.");
        if (port != 0 && !uri.IsDefaultPort && uri.Port != port)
            throw new ArgumentException("Port differs from the URL. Clear the port field to use the URL.");
        return port == 0 ? uri : new UriBuilder(uri) { Port = port }.Uri;
    }
    public string Icon => Local ? "\uEDA2" : "\uE968";
}

internal sealed class Catalog(string root)
{
    readonly string file = Path.Combine(root, "connections.json");
    static readonly JsonSerializerOptions Options = new() { WriteIndented = true, IgnoreReadOnlyProperties = true };

    public List<Connection> Read() => File.Exists(file)
        ? JsonSerializer.Deserialize<List<Connection>>(File.ReadAllBytes(file), Options) ?? throw new InvalidDataException()
        : [];

    public void Write(List<Connection> profiles)
    {
        Directory.CreateDirectory(root);
        var temp = file + ".tmp";
        File.WriteAllBytes(temp, JsonSerializer.SerializeToUtf8Bytes(profiles, Options));
        File.Move(temp, file, true);
    }
}

internal sealed class Server : IAsyncDisposable
{
    static readonly HttpClient Client = new(new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false })
    {
        Timeout = TimeSpan.FromSeconds(5), MaxResponseContentBufferSize = 128
    };

    Process? owned;
    public Uri Address { get; private set; } = null!;
    public string? NativeAddress { get; private set; }

    static Process Launch(string command, string folder, string? password = null, string? destination = null, bool largeScanCache = false, bool adaptiveCommit = false)
    {
        var info = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "pulsedb.exe"))
        {
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(false),
            ArgumentList = { command, folder }
        };
        if (destination != null) info.ArgumentList.Add(destination);
        foreach (var key in info.Environment.Keys.ToArray())
            if (key.StartsWith("PULSE_", StringComparison.OrdinalIgnoreCase) || key.Equals("DATABASE_URL", StringComparison.OrdinalIgnoreCase))
                info.Environment.Remove(key);
        if (password != null) info.Environment["PULSE_PASSWORD"] = password;
        if (command == "serve")
        {
            info.Environment["PULSE_SHUTDOWN_STDIN"] = "parent";
            if (largeScanCache) info.Environment["PULSE_SCAN_CACHE_BYTES"] = "268435456";
            if (adaptiveCommit) info.Environment["PULSE_GROUP_ADAPTIVE"] = "1";
        }
        var proc = Process.Start(info) ?? throw new IOException("Unable to start the bundled server.");
        info.Environment.Remove("PULSE_PASSWORD");
        proc.BeginErrorReadLine();
        return proc;
    }

    public static async Task<string> Maintain(string command, string source, string password, string? destination = null)
    {
        if (command is not ("check" or "backup" or "restore" or "compact" or "recover") || password.Length == 0)
            throw new ArgumentException("Enter the store admin password.");
        if (!Path.IsPathFullyQualified(source) || source.StartsWith(@"\\") || !Directory.Exists(source))
            throw new ArgumentException("Select an existing local store folder.");
        source = Path.TrimEndingDirectorySeparator(Path.GetFullPath(source));
        if (command != "check" && !(command == "recover" && destination == null))
        {
            if (string.IsNullOrWhiteSpace(destination) || !Path.IsPathFullyQualified(destination) || destination.StartsWith(@"\\"))
                throw new ArgumentException("Choose a new local destination.");
            destination = Path.GetFullPath(destination);
            if (Path.Exists(destination) || destination.StartsWith(source + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                throw new ArgumentException("Choose an unused path outside the source store.");
        }
        else destination = null;
        using var process = Launch(command, source, password, destination);
        var text = await process.StandardOutput.ReadToEndAsync();
        await process.WaitForExitAsync();
        if (process.ExitCode != 0)
            throw new IOException("Operation failed. Check the admin password, store integrity, free space and folder permissions. Close active connections. A partial destination may remain.");
        if (command == "recover")
        {
            using var recovery = JsonDocument.Parse(text);
            var result = recovery.RootElement;
            long Number(string key) => result.GetProperty(key).GetInt64();
            var tail = Number("zero_tail_bytes");
            var summary = $"{result.GetProperty("wal").GetString()}   ·   Checkpoint {Number("checkpoint_seq"):N0}   ·   Sequence {Number("seq"):N0}\nValid bytes {Number("valid_bytes"):N0}   ·   Trailing zeros {tail:N0} bytes";
            if (destination != null) {
                if (result.GetProperty("copy_integrity").GetProperty("seq").GetInt64() != Number("seq"))
                    throw new IOException("Recovery sequence mismatch. Keep the copy offline.");
                summary += $"\n{await Maintain("check", destination, password)}\n{destination}";
            }
            return summary + (tail == 0 ? "\nNo zero-filled suffix found." : "\n" + result.GetProperty("warning").GetString());
        }
        if (destination != null)
        {
            var verified = await Maintain("check", destination, password);
            return $"{verified}\n{destination}";
        }
        using var report = JsonDocument.Parse(text);
        long Count(string key) => report.RootElement.GetProperty(key).GetInt64();
        return $"Verified sequence {Count("seq"):N0}   ·   {Count("tables"):N0} tables   ·   {Count("rows"):N0} rows   ·   {Count("store_bytes") / 1048576d:N2} MiB";
    }

    public static async Task Create(string folder, string password, bool sample)
    {
        if (Path.Exists(folder)) throw new IOException("Choose a new folder name for the database.");
        if (Encoding.UTF8.GetByteCount(password) is < 12 or > 256)
            throw new ArgumentException("Choose an admin password of 12 to 256 UTF-8 bytes.");
        foreach (string command in sample ? new[] { "init", "seed" } : new[] { "init" })
        {
            using var proc = Launch(command, folder, password);
            proc.BeginOutputReadLine();
            await proc.WaitForExitAsync();
            if (proc.ExitCode != 0) throw new IOException(command == "init"
                ? "Initialization failed. Check the destination and folder permissions."
                : "Created the database, but sample loading failed. Open the existing folder to inspect it.");
        }
    }

    public static async Task Check(Uri address)
    {
        try
        {
            if (await Client.GetStringAsync(new Uri(address, "/health")) != "ready")
                throw new IOException("The server did not return the expected PulseDB health response.");
        }
        catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException)
        {
            throw new IOException($"No PulseDB HTTP response from {address.Authority}. Check that the server is running and use the HTTP port shown in its workspace. The native TLS port is for drivers.", ex);
        }
    }

    public async Task Start(Connection profile)
    {
        var port = profile.Port;
        if (profile.Local)
        {
            if (!Directory.Exists(profile.Folder)) throw new IOException("Select an existing database folder.");
            owned = Launch("serve", profile.Folder, largeScanCache: profile.LargeScanCache, adaptiveCommit: profile.AdaptiveCommit);
            var line = await owned.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(45));
            if (line == null)
                throw new IOException("Could not open this store. Check its format and whether another process is using it. For custom server settings, attach to a running server.");
            using var message = JsonDocument.Parse(line);
            var http = message.RootElement.GetProperty("http").GetString();
            NativeAddress = message.RootElement.GetProperty("native").GetString();
            const string prefix = "127.0.0.1:";
            if (http == null || !http.StartsWith(prefix) || !ushort.TryParse(http[prefix.Length..], out port) || port == 0)
                throw new IOException("Invalid management address.");
        }
        Address = profile.Local ? new Uri($"http://127.0.0.1:{port}/") : profile.Address;
        await Check(Address);
    }

    public async ValueTask DisposeAsync()
    {
        if (owned == null) return;
        using var proc = owned;
        owned = null;
        if (!proc.HasExited)
        {
            try
            {
                await proc.StandardInput.WriteAsync("shutdown\n");
                proc.StandardInput.Close();
            }
            catch (IOException) { /* Already closing. */ }
        }
        await proc.WaitForExitAsync();
        if (proc.ExitCode != 0) throw new IOException("Local server exited with an error. Verify the store before retrying writes.");
    }
}

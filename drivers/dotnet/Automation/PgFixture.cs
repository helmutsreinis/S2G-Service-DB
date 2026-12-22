using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using Npgsql;

// Only start a private, authenticated instance. Never read an application connection string.
internal sealed class PgFixture(string bin, string root) : IAsyncDisposable
{
    readonly string data = Path.Combine(root, "pg");
    // Restrict pg_ctl's option string to known constants. Leave the default
    // unset so SHOW measures the actual selection made by this build.
    readonly string? requested = Environment.GetEnvironmentVariable("BENCH_WAL_SYNC") switch
    {
        null or "" or "default" => null,
        "fsync_writethrough" => "fsync_writethrough",
        "fsync" => "fsync",
        "fdatasync" => "fdatasync",
        _ => throw new ArgumentException("Unsupported BENCH_WAL_SYNC")
    };
    string? observed;
    bool started;
    async Task Run(string tool, string[] arguments)
    {
        var info = new ProcessStartInfo(Path.Combine(bin, tool + (OperatingSystem.IsWindows() ? ".exe" : "")))
        {
            UseShellExecute = false, CreateNoWindow = true,
            WorkingDirectory = root
        };
        foreach (var k in info.Environment.Keys.Where(k => k.StartsWith("PG") || k == "DATABASE_URL").ToArray())
            info.Environment.Remove(k);
        foreach (var arg in arguments) info.ArgumentList.Add(arg);
        using var p = Process.Start(info)!;
        await p.WaitForExitAsync();
        if (p.ExitCode != 0) throw new InvalidOperationException(tool + " failed");
    }

    // Trust only this trial's CA in Npgsql. The signing key stays in memory.
    async Task<string> ConfigureTls()
    {
        var now = DateTimeOffset.UtcNow;
        using var caKey = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var issuer = new CertificateRequest("CN=Automation fixture CA", caKey, HashAlgorithmName.SHA256);
        issuer.CertificateExtensions.Add(new X509BasicConstraintsExtension(true, true, 0, true));
        issuer.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.KeyCertSign, true));
        using var ca = issuer.CreateSelfSigned(now.AddMinutes(-5), now.AddDays(1));
        using var key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        var request = new CertificateRequest("CN=127.0.0.1", key, HashAlgorithmName.SHA256);
        var names = new SubjectAlternativeNameBuilder();
        names.AddIpAddress(IPAddress.Loopback);
        request.CertificateExtensions.Add(names.Build());
        request.CertificateExtensions.Add(new X509BasicConstraintsExtension(false, false, 0, true));
        request.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.DigitalSignature, true));
        request.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(new OidCollection { new("1.3.6.1.5.5.7.3.1") }, false));
        using var cert = request.Create(ca, now.AddMinutes(-1), now.AddHours(2), RandomNumberGenerator.GetBytes(16));
        var rootCertificate = Path.Combine(root, "ca.crt");
        await File.WriteAllTextAsync(rootCertificate, ca.ExportCertificatePem());
        await File.WriteAllTextAsync(Path.Combine(data, "server.crt"), cert.ExportCertificatePem());
        var keyFile = Path.Combine(data, "server.key");
        await File.WriteAllTextAsync(keyFile, key.ExportPkcs8PrivateKeyPem());
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(keyFile, UnixFileMode.UserRead | UnixFileMode.UserWrite);
        // This is a new initdb directory in the temporary fixture. No plaintext fallback.
        await File.WriteAllTextAsync(Path.Combine(data, "pg_hba.conf"),
            "hostssl postgres fixture 127.0.0.1/32 scram-sha-256\n");
        return rootCertificate;
    }

    public async Task<string> Start()
    {
        var pw = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
        var pwfile = Path.Combine(root, "init-secret");
        try
        {
            await File.WriteAllTextAsync(pwfile, pw + "\n");
            await Run("initdb", ["-D", data, "-U", "fixture", "-A", "scram-sha-256", "--pwfile=" + pwfile,
                "--locale=C", "-E", "UTF8"]);
        }
        finally { File.Delete(pwfile); }
        var ca = await ConfigureTls();
        using var socket = new TcpListener(IPAddress.Loopback, 0);
        socket.Start();
        var port = ((IPEndPoint)socket.LocalEndpoint).Port;
        socket.Stop();
        var walOption = requested == null ? "" : $" -c wal_sync_method={requested}";
        await Run("pg_ctl", ["start", "-w", "-D", data, "-l", Path.Combine(root, "pg.log"),
            "-o", $"-h 127.0.0.1 -p {port} -c ssl=on -c fsync=on -c synchronous_commit=on{walOption}"]);
        started = true;
        var cs = new NpgsqlConnectionStringBuilder
        {
            Host = "127.0.0.1", Port = port, Database = "postgres", Username = "fixture",
            Password = pw, SslMode = SslMode.VerifyFull, RootCertificate = ca, MaxPoolSize = 4, Enlist = false
        }.ToString();
        await Verify(cs, "before");
        return cs;
    }

    public async Task Verify(string cs, string phase)
    {
        await using var db = new NpgsqlConnection(cs);
        await db.OpenAsync();
        await using var show = new NpgsqlCommand("SHOW wal_sync_method;", db);
        var method = await show.ExecuteScalarAsync() as string;
        if (string.IsNullOrEmpty(method) || requested != null && method != requested ||
            observed != null && method != observed)
            throw new InvalidOperationException($"Unexpected wal_sync_method {method}");
        observed = method;
        Console.WriteLine($"WAL {phase} requested={requested ?? "default"} wal_sync_method={method}");
        await using var check = new NpgsqlCommand("""
            select current_setting('fsync'), current_setting('synchronous_commit'),
                   s.ssl, s.version, s.cipher, current_setting('full_page_writes')
            from pg_stat_activity a left join pg_stat_ssl s using (pid)
            where a.backend_type = 'client backend' and a.datname = current_database()
            """, db);
        await using var reader = await check.ExecuteReaderAsync();
        int sessions = 0;
        var protocols = new HashSet<string>();
        while (await reader.ReadAsync())
        {
            if (reader.GetString(0) != "on" || reader.GetString(1) != "on" ||
                reader.IsDBNull(2) || !reader.GetBoolean(2) || reader.GetString(5) != "on")
                throw new InvalidOperationException("Expected synchronous PostgreSQL over TLS");
            protocols.Add($"{reader.GetString(3)} {reader.GetString(4)}");
            sessions++;
        }
        if (sessions == 0) throw new InvalidOperationException("No PostgreSQL clients found");
        Console.WriteLine($"PostgreSQL {db.PostgreSqlVersion} {phase} sessions={sessions} fsync=on synchronous_commit=on full_page_writes=on {string.Join(", ", protocols)}");
    }

    public async ValueTask DisposeAsync()
    {
        NpgsqlConnection.ClearAllPools();
        if (started || File.Exists(Path.Combine(data, "postmaster.pid")))
            await Run("pg_ctl", ["stop", "-D", data, "-m", "fast", "-w"]);
    }
}

using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

namespace PulseDB.Studio;

internal sealed record SshDeployment(string Host, string User, int Port, bool Windows,
    string Database, int Native, int Http, string Binary)
{
    internal string Service => "pulsedb-" + Database;
    internal string PathOnHost => Windows ? $@"%ProgramFiles%\{Service}\data\store" : $"/var/lib/{Service}/store";
    internal string Tunnel => $"ssh -N -o StrictHostKeyChecking=yes -o ExitOnForwardFailure=yes -p {Port} -L 127.0.0.1:{Http}:127.0.0.1:{Http} {User}@{Host}";

    internal void Validate()
    {
        if (!Regex.IsMatch(Host, @"\A[A-Za-z0-9][A-Za-z0-9.-]{0,252}\z") ||
            Uri.CheckHostName(Host) is not (UriHostNameType.Dns or UriHostNameType.IPv4) ||
            !Regex.IsMatch(User, @"\A[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}\z"))
            throw new ArgumentException("Enter a DNS name or IPv4 address and a simple SSH login.");
        if (!Regex.IsMatch(Database, @"\A[a-z][a-z0-9_]{0,21}\z"))
            throw new ArgumentException("Use 1–22 lowercase letters, digits or underscores, starting with a letter.");
        if (Port is < 1 or > 65535 || Native is < 1024 or > 65535 || Http is < 1024 or > 65535 ||
            Native == Http || Port == Native || Port == Http)
            throw new ArgumentException("Choose distinct ports. Database ports must be 1024–65535.");
    }

    internal static string Resource(string name)
    {
        using var input = typeof(SshDeployment).Assembly.GetManifestResourceStream("Deploy." + name)
            ?? throw new IOException("Missing deployment script.");
        using var reader = new StreamReader(input);
        return reader.ReadToEnd().Replace("\r\n","\n");
    }

    internal string Script(bool apply, string digest, string arch)
    {
        Validate();
        if (!Regex.IsMatch(digest, @"\A[a-f0-9]{64}\z") || arch is not ("x86_64" or "aarch64"))
            throw new ArgumentException("Invalid package metadata.");
        var args = $"db='{Database}'\nnative={Native}\nhttp={Http}\napply={(apply ? 1 : 0)}\ndigest='{digest}'\narch='{arch}'";
        if (!Windows) return args + "\n" + Resource("linux.sh");
        return "$" + args.Replace("\n","\n$") + "\n" + Resource("windows.ps1")
            .Replace("__SERVICE__", Resource("Service.cs.txt"))
            .Replace("__DB__", Database).Replace("__NATIVE__", Native.ToString()).Replace("__HTTP__", Http.ToString());
    }

    internal ProcessStartInfo Command()
    {
        Validate();
        string loader = "$ErrorActionPreference='Stop';try { $s=[Console]::ReadLine(); & ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($s)))) } catch {exit 1}";
        string command = Windows
            ? "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand " + Convert.ToBase64String(Encoding.Unicode.GetBytes(loader))
            : (User == "root" ? "" : "sudo -n ") + "/bin/bash -c 'IFS= read -r code && /bin/bash -c \"$(printf %s \"$code\" | base64 -d)\"'";
        var ssh = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"OpenSSH","ssh.exe")) {
            UseShellExecute=false, CreateNoWindow=true, RedirectStandardInput=true,
            RedirectStandardOutput=true, RedirectStandardError=true, StandardInputEncoding=new UTF8Encoding(false)
        };
        foreach (var arg in new[] {"-T","-o","StrictHostKeyChecking=yes","-o","BatchMode=yes","-o","ClearAllForwardings=yes",
            "-o","ForwardAgent=no","-o","ConnectTimeout=12","-o","ServerAliveInterval=15","-o","ServerAliveCountMax=3",
            "-p",Port.ToString(),"-l",User,Host,command}) ssh.ArgumentList.Add(arg);
        return ssh;
    }

    static string Failure(string reason) => reason switch {
        "platform" => "Use a systemd host with non-interactive sudo or a Windows x64 administrator.",
        "architecture" => "The Linux executable does not match the host architecture.",
        "tools" => "A required deployment tool is missing. See the Studio guide.",
        "exists" => "That service, directory or account already exists. Choose a new name.",
        "port" => "A database port is already in use.",
        "digest" => "Uploaded file failed SHA-256 verification.",
        "version" => "This server build lacks named initialization. Use a matching build.",
        "init" => "Store initialization failed. Inspect the new directory.",
        "acl" => "Could not restrict the store permissions.",
        "health" => "The new service failed its local health check.",
        "service" or "enable" => "Could not install, start or enable the service.",
        _ => "SSH or deployment failed. Check the host key, login, privileges and service logs."
    };

    internal async Task<string> Run(string? approvedHash, string? password, IProgress<string> progress)
    {
        Validate();
        bool apply = approvedHash != null;
        if (apply && (password == null || Encoding.UTF8.GetByteCount(password) is < 12 or > 256 ||
            password.IndexOfAny(['\r','\n','\0']) >= 0))
            throw new ArgumentException("Use a single-line PulseDB password of 12–256 UTF-8 bytes.");
        using var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(apply ? 8 : 1));
        var token = timeout.Token;
        await using var file = new FileStream(Binary,FileMode.Open,FileAccess.Read,FileShare.Read,65536,true);
        if (file.Length is < 64 or > 536870912) throw new IOException("Choose a PulseDB executable up to 512 MiB.");
        var header = new byte[20];
        await file.ReadExactlyAsync(header,token);
        var arch = "x86_64";
        if (Windows) {
            if (header[0]!=77 || header[1]!=90) throw new IOException("Expected the bundled Windows server.");
        } else {
            if (!header.AsSpan(0,6).SequenceEqual(new byte[]{127,69,76,70,2,1}) ||
                header[19]!=0 || header[18] is not (62 or 183))
                throw new IOException("Select a trusted Linux x64 or ARM64 ELF build of pulsedb.");
            if (header[18]==183) arch="aarch64";
        }
        file.Position=0;
        var hash=Convert.ToHexStringLower(await SHA256.HashDataAsync(file,token));
        if (apply && hash!=approvedHash) throw new IOException("Server binary changed. Check the host again.");
        using var proc = Process.Start(Command()) ?? throw new IOException("OpenSSH did not start.");
        using var cancel = token.Register(()=> { try {proc.Kill(true);} catch {} });
        // Do not surface remote output or send the password as an argument.
        var errors = proc.StandardError.BaseStream.CopyToAsync(Stream.Null);
        string reason="";
        var ready = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        bool healthy=false;
        async Task ReadStatus() {
            while (await proc.StandardOutput.ReadLineAsync(token) is string line) {
                switch(line) {
                    case "PULSE_READY": ready.TrySetResult(true); break;
                    case "PULSE_VERIFIED": progress.Report("SHA-256 verified. Initializing the store…"); break;
                    case "PULSE_INITIALIZED": progress.Report("Starting the service and checking /health…"); break;
                    case "PULSE_HEALTHY": healthy=true; break;
                    default: if (line.StartsWith("PULSE_FAIL ")) reason=line[11..]; break;
                }
            }
            ready.TrySetResult(false);
        }
        var status = ReadStatus();
        try {
            var input = proc.StandardInput;
            input.NewLine="\n";
            await input.WriteLineAsync(Convert.ToBase64String(Encoding.UTF8.GetBytes(Script(apply,hash,arch))));
            await input.FlushAsync(token);
            if (!await ready.Task.WaitAsync(token)) throw new InvalidOperationException(Failure(reason));
            if (apply) {
                await input.WriteLineAsync(Convert.ToBase64String(Encoding.UTF8.GetBytes(password!)));
                file.Position=0;
                var chunk=new byte[48*1024];
                int last=-1;
                while (file.Position<file.Length) {
                    int size=(int)Math.Min(chunk.Length,file.Length-file.Position);
                    await file.ReadExactlyAsync(chunk.AsMemory(0,size),token);
                    await input.WriteLineAsync(Convert.ToBase64String(chunk,0,size));
                    int pct=(int)(file.Position*100/file.Length);
                    if (pct!=last) progress.Report($"Uploading server   ·   {last=pct}%");
                }
            }
            input.Close();
            await proc.WaitForExitAsync(token);
            await Task.WhenAll(errors,status);
            if (proc.ExitCode!=0 || apply && !healthy) throw new InvalidOperationException(Failure(reason));
            return hash;
        } catch (IOException) {
            throw new IOException(Failure(reason));
        } finally {
            if (!proc.HasExited) {try {proc.Kill(true);} catch {}}
        }
    }
}

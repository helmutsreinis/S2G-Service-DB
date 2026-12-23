using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace PulseDB.Studio;

// A protected summary and an optional protected payload share one atomic file.
// Listing tasks never needs to open the full set of captured row values.
internal static class TraceStorage
{
    static byte[] Protect(JsonElement value, byte[] scope) =>
        ProtectedData.Protect(JsonSerializer.SerializeToUtf8Bytes(value), scope, DataProtectionScope.CurrentUser);

    static JsonElement Read(string file, byte[] scope, bool summary)
    {
        using var reader = new BinaryReader(File.OpenRead(file));
        var length = reader.ReadInt32();
        if (length <= 0 || length > 1024 * 1024 || length > reader.BaseStream.Length - 4)
            throw new InvalidDataException();
        if (!summary) reader.BaseStream.Seek(length, SeekOrigin.Current);
        var bytes = reader.ReadBytes(summary ? length : checked((int)(reader.BaseStream.Length - reader.BaseStream.Position)));
        return JsonSerializer.Deserialize<JsonElement>(ProtectedData.Unprotect(bytes, scope, DataProtectionScope.CurrentUser));
    }

    public static object Apply(string root, Connection profile, JsonElement request)
    {
        try
        {
            var account = request.GetProperty("account").GetString();
            if (string.IsNullOrEmpty(account)) throw new InvalidDataException();
            var scope = SHA256.HashData(Encoding.UTF8.GetBytes($"{profile.Id:N}\0{profile.Endpoint}\0{account}"));
            var folder = Path.Combine(root, Convert.ToHexString(scope));
            var operation = request.GetProperty("operation").GetString();
            if (operation == "list")
            {
                var summaries = new List<JsonElement>();
                var damaged = 0;
                if (Directory.Exists(folder))
                    foreach (var path in Directory.EnumerateFiles(folder, "*.trace"))
                    {
                        try { summaries.Add(Read(path, scope, true)); }
                        catch (Exception) { damaged++; }
                    }
                return new { summaries, damaged };
            }
            var key = request.GetProperty("key").GetGuid();
            var file = Path.Combine(folder, $"{key:N}.trace");
            if (operation == "get") return Read(file, scope, false);
            if (operation == "remove") { File.Delete(file); return true; }
            if (operation != "put") throw new InvalidDataException();
            var meta = request.GetProperty("meta");
            if (meta.GetProperty("id").GetGuid() != key) throw new InvalidDataException();
            var summary = Protect(meta, scope);
            if (summary.Length > 1024 * 1024) throw new InvalidDataException();
            var payload = Protect(request.GetProperty("payload"), scope);
            Directory.CreateDirectory(folder);
            var temp = file + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try
            {
                using (var writer = new BinaryWriter(File.Create(temp)))
                {
                    writer.Write(summary.Length);
                    writer.Write(summary);
                    writer.Write(payload);
                    writer.Flush();
                    ((FileStream)writer.BaseStream).Flush(true);
                }
                File.Move(temp, file, true);
            }
            finally { File.Delete(temp); }
            return true;
        }
        catch (Exception) { return new { failed = true }; }
    }
}

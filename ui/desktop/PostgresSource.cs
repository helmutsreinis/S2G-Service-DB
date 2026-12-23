using System.Data.Common;
using System.Text.RegularExpressions;

namespace PulseDB.Studio;

// Only connection fields cross into the transfer worker. Never pass through
// arbitrary startup settings, trust overrides, file references or log options.
internal sealed class PostgresSource
{
    internal string Host { get; private init; } = "";
    internal ushort Port { get; private init; }
    internal string Database { get; private init; } = "";
    internal string Login { get; private init; } = "";
    internal string Password { get; private init; } = "";
    internal bool RequireBinding { get; private init; }

    internal static PostgresSource Parse(string input)
    {
        input = input.Trim();
        string host, port, database, login, password;
        bool binding;
        if (input.StartsWith("postgres://", StringComparison.OrdinalIgnoreCase) ||
            input.StartsWith("postgresql://", StringComparison.OrdinalIgnoreCase))
        {
            var uri = new Uri(input, UriKind.Absolute);
            string[] pair = uri.UserInfo.Split(':', 2);
            if (pair.Length != 2 || uri.Fragment.Length != 0 || uri.AbsolutePath.Count(c => c == '/') != 1)
                throw new FormatException();
            host = uri.Host;
            port = uri.Port == -1 ? "5432" : uri.Port.ToString();
            login = Uri.UnescapeDataString(pair[0]);
            password = Uri.UnescapeDataString(pair[1]);
            database = Uri.UnescapeDataString(uri.AbsolutePath[1..]);
            binding = uri.Query.TrimStart('?').Split('&')
                .Any(p => Uri.UnescapeDataString(p).Equals("channel_binding=require", StringComparison.OrdinalIgnoreCase));
        }
        else
        {
            var fields = new DbConnectionStringBuilder { ConnectionString = input };
            string Pick(params string[] names)
            {
                var values = names.Where(fields.ContainsKey).Select(key => (string)fields[key]).ToList();
                return values.Count switch { 0 => "", 1 => values[0], _ => throw new FormatException() };
            }
            host = Pick("Host","Server");
            port = Pick("Port");
            if (port.Length == 0) port = "5432";
            database = Pick("Database","Initial Catalog","dbname");
            login = Pick("Username","User ID","UserID","User","UID");
            password = Pick("Password","Pwd");
            binding = Pick("Channel Binding","ChannelBinding","channel_binding").Equals("require",StringComparison.OrdinalIgnoreCase);
        }
        if (!Regex.IsMatch(host, @"\A[a-zA-Z0-9.-]+\z") || !ushort.TryParse(port,out var n) || n == 0 ||
            new[] { login, password, database }.Any(value => value.Length == 0 || value.Any(char.IsControl)))
            throw new FormatException();
        return new PostgresSource { Host = host.ToLowerInvariant(), Port = n, Login = login, Password = password,
            Database = database, RequireBinding = binding };
    }
}

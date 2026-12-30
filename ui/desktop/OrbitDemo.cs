using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text.Json;

namespace PulseDB.Studio;

public partial class MainWindow
{
    // --orbit-demo always starts in a new, empty profile directory.
    // The sample account is generated in memory and never saved to the vault.
    internal void OpenOrbitDemo()
    {
        Title = "PulseDB Studio · Temporary retail sample";
        Loaded += async (_, _) => await Run("Starting Orbit sample…", async () =>
        {
            var profile = new Connection(Guid.NewGuid(), "Temporary retail sample", "admin",
                Path.Combine(root, "retail.db"), 0, Palette[0]);
            var password = Guid.NewGuid().ToString("N");
            await Server.Create(profile.Folder, password, true);
            await Open(profile);
            var workspace = active!;
            await workspace.Opening;
            if (!workspace.Ready || !workspace.Address.IsLoopback)
                throw new InvalidOperationException("The private sample server did not start.");
            await SignIn(workspace, password);
            await Until(workspace, "document.querySelector('.tree .leaf')");
            await workspace.View.ExecuteScriptAsync("document.querySelector('.session-toggle').click()");
            await Until(workspace, "document.querySelector('.sessions .orbit-launch')");
            await workspace.View.ExecuteScriptAsync("document.querySelector('.sessions .orbit-launch').click()");

            using var client = new HttpClient(new HttpClientHandler {
                AllowAutoRedirect = false, UseCookies = false, UseProxy = false
            }) { BaseAddress = workspace.Address, Timeout = TimeSpan.FromSeconds(15) };
            using var login = await client.PostAsJsonAsync("/login", new { user = profile.User, password });
            var auth = await login.EnsureSuccessStatusCode().Content.ReadFromJsonAsync<JsonElement>();
            client.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", auth.GetProperty("token").GetString());
            client.DefaultRequestHeaders.Accept.ParseAdd("application/json, text/event-stream");
            const string query = """
                SELECT COUNT(*) AS items, COUNT(o.id) AS orders, COUNT(c.id) AS buyers,
                       COUNT(p.orderid) AS payments, COUNT(a.customerid) AS addresses,
                       COUNT(r.id) AS products, COUNT(v.productid) AS stock
                FROM retail.orderitems i
                JOIN retail.orders o ON i.orderid = o.id
                JOIN retail.customers c ON o.customerid = c.id
                LEFT JOIN retail.payments p ON p.orderid = o.id
                LEFT JOIN retail.customeraddresses a ON a.customerid = c.id
                LEFT JOIN retail.products r ON i.productid = r.id
                LEFT JOIN retail.inventory v ON v.productid = r.id
                """;
            // Keep both calls on the same real MCP login for comparison in Orbit.
            int id = 0;
            foreach (var sql in new[] { query, query + " WHERE p.orderid IS NULL" })
            {
                var tool = new { name = "execute_readonly_sql", arguments = new { sql } };
                using var response = await client.PostAsJsonAsync("/mcp",
                    new { jsonrpc = "2.0", id = ++id, method = "tools/call", @params = tool });
                var reply = await response.EnsureSuccessStatusCode().Content.ReadFromJsonAsync<JsonElement>();
                if (!reply.TryGetProperty("result", out var result) ||
                    result.TryGetProperty("isError", out var error) && error.GetBoolean())
                    throw new InvalidOperationException("The sample MCP query failed.");
            }
        });
    }
}

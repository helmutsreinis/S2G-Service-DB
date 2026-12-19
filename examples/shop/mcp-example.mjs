// Optional: read-only MCP access for an AI agent.
//
//   node examples/shop/mcp-example.mjs target/release/pulsedb[.exe]
//
// Starts a disposable shop, creates a separate AI principal that can read only
// the public catalogue columns, and queries it through PulseDB's Streamable
// HTTP MCP endpoint (/mcp) on loopback. The agent never sees the shop's own
// credentials and cannot write.
import { randomBytes } from "node:crypto";
import { withShop } from "./launch.mjs";
import { accounts, retry } from "./schema.mjs";

async function mcpClient(httpPort, user, password) {
  const base = "http://127.0.0.1:" + httpPort;
  const login = await fetch(base + "/login", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ user, password }),
  });
  const { token } = await login.json();
  if (!token) throw Error("MCP login failed");
  let id = 0;
  async function rpc(method, params) {
    const response = await fetch(base + "/mcp", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        Authorization: "Bearer " + token,
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params }),
    });
    const text = await response.text();
    if (!response.ok) throw Error("MCP HTTP " + response.status + " " + text);
    // The reply is plain JSON or a single server-sent event.
    const payload = text.includes("data:")
      ? text.split("\n").find((l) => l.startsWith("data:")).slice(5)
      : text;
    const message = JSON.parse(payload);
    if (message.error) throw Error("MCP " + JSON.stringify(message.error));
    return message.result;
  }
  await rpc("initialize", {
    protocolVersion: "2025-03-26",
    capabilities: {},
    clientInfo: { name: "shop-mcp-example", version: "0.0.1" },
  });
  const call = async (name, args = {}) => {
    const result = await rpc("tools/call", { name, arguments: args });
    const text = result.content?.[0]?.text;
    const body = text === undefined ? {} : JSON.parse(text);
    // PulseDB reports a refusal inside the text as {"error":...}; isError
    // stays unset, so check both.
    if (result.isError || body.error)
      throw Object.assign(Error("Tool refused: " + text), { isError: !!result.isError });
    return body.ok;
  };
  return { rpc, call };
}

export async function demo(executable, log = console.log) {
  return withShop(executable, {}, async ({ admin, ports }) => {
    const user = "shop_agent",
      password = randomBytes(32).toString("hex");
    // `ai: true` makes this an agent identity: read-only tools, no bulk writes.
    await retry(() => admin({ op: "user", user, password, ai: true }));
    for (const [table, level, read, write] of accounts.catalog) {
      await retry(() => admin({ op: "grant", user, scope: table, level }));
      await retry(() =>
        admin({ op: "set_columns", user, table, read, write }),
      );
    }
    const mcp = await mcpClient(ports().http, user, password);
    const tools = (await mcp.rpc("tools/list", {})).tools.map((t) => t.name);
    log("tools:", tools.join(", "));
    log("tables:", JSON.stringify(await mcp.call("list_tables")));
    const lamps = await mcp.call("execute_readonly_sql", {
      sql: "SELECT id, sku, name, price_cents FROM shop.products WHERE categoryid = @c ORDER BY id LIMIT 5",
      params: { c: 2 },
    });
    log("lighting:", JSON.stringify(lamps));
    const one = await mcp.call("get_record", { table: "shop.products", id: 1 });
    log("product 1:", JSON.stringify(one));
    const refused = [];
    for (const [name, args] of [
      ["execute_readonly_sql", { sql: "SELECT cost_cents FROM shop.products LIMIT 1" }],
      ["execute_readonly_sql", { sql: "SELECT id FROM shop.orders LIMIT 1" }],
      ["execute_readonly_sql", { sql: "UPDATE shop.stock SET available = 0 WHERE id = 1" }],
    ])
      refused.push(await mcp.call(name, args).then(() => "ALLOWED", (e) => "refused" + (e.isError ? "" : " (isError unset)")));
    log("hidden column, orders table, write:", refused.join(", "));
    return { tools, lamps, one, refused };
  });
}

if (import.meta.filename === process.argv[1]) await demo(process.argv[2]);

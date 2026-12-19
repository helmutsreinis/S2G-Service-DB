// Server-side Node.js example for a local, seeded development store.
// Import this in a backend process only. Keep the token inside this session.
export async function connectCatalog({port, user, password}) {
  if (!Number.isInteger(port) || port < 1 || port > 65535 || !user || !password) {
    throw new Error("Expected a local HTTP port and a product reader account");
  }
  const base = `http://127.0.0.1:${port}`;
  async function post(path, body, token) {
    const headers = {"Content-Type": "application/json"};
    if (token) headers.Authorization = `Bearer ${token}`;
    const response = await fetch(base + path, {
      method: "POST", headers, body: JSON.stringify(body),
      redirect: "error", cache: "no-store", signal: AbortSignal.timeout(10000),
    });
    if (!response.ok) throw new Error(`PulseDB HTTP ${response.status}`);
    const result = await response.json();
    if (result.error) throw new Error(`PulseDB ${result.error}`);
    return result;
  }

  const {token} = await post("/login", {user, password});
  if (!token) throw new Error("Missing session token");
  return {
    async product(id) {
      if (!Number.isSafeInteger(id)) throw new TypeError("Expected integer product ID");
      const {ok} = await post("/api", {
        op: "sql",
        sql: "SELECT id, name FROM retail.products WHERE id=@id",
        params: {id},
      }, token);
      return ok[0] ?? null;
    },
    async productViaProcedure(id) {
      if (!Number.isSafeInteger(id)) throw new TypeError("Expected integer product ID");
      const {ok} = await post("/api", {
        op: "call", name: "retail.find_product", args: [id],
      }, token);
      if (ok[0] === null) return null;
      if (ok.length !== 1 || ok[0]?.id !== id || typeof ok[0].name !== "string") {
        throw new Error("Unexpected product response");
      }
      return {id, name: ok[0].name};
    },
    async close() {
      await post("/api", {op: "logout"}, token);
    },
  };
}

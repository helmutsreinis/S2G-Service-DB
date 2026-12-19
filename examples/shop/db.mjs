// Connection helpers that survive a database restart.
//
// By default PulseDB writes a new server.der (and may choose new ports) on
// every start, and the stock driver pins the exact certificate bytes it was
// created with. A pool therefore becomes permanently useless after a restart.
// This wrapper asks an `endpoint()` callback for the current port and
// certificate and rebuilds the pool when the old one can no longer connect.
//
// With a stable identity (PULSE_TLS_CERT_DER and PULSE_TLS_KEY_DER, engine
// 4023056+) and fixed ports the stock pool reconnects by itself and this
// wrapper never rebuilds. It still retries requests that never left.
import { createPool, PulseError } from "../../drivers/node/index.mjs";
import { setTimeout as delay } from "node:timers/promises";

// Codes raised before any command reached the engine. Safe to retry anything.
// LOGIN_BUSY: the server's login queue was full, which says nothing about the
// credentials. (Before 4023056 this surfaced as DENIED and needed a
// process-wide login gate here.)
const NOT_SENT = new Set([
  "CONNECT_FAILED",
  "DISCONNECTED",
  "CLOSED",
  "LOGIN_BUSY",
]);

/**
 * A read has no effect to duplicate, so a lost reply (UNKNOWN) can simply be
 * asked again. Never wrap a write in this.
 */
export async function retryRead(fn, attempts = 3) {
  for (let i = 1; ; i++) {
    try {
      return await fn();
    } catch (error) {
      if (error?.code !== "UNKNOWN" || i >= attempts) throw error;
      await delay(40 * i);
    }
  }
}

/**
 * endpoint(): { port, certificate } for the server that is running now.
 * It may throw while the server is down or still writing its certificate.
 */
export function createResilientPool({
  endpoint,
  user,
  password,
  size = 4,
  reconnectMs = 1500,
  ...limits
}) {
  let pool, signature;
  const counters = { rebuilds: 0, reconnectFailures: 0, loginBusy: 0 };
  const retired = [];
  let closed = false;

  function build() {
    const { port, certificate } = endpoint();
    const next = port + ":" + Buffer.from(certificate).toString("base64");
    if (pool && next === signature) return false;
    const fresh = createPool({
      port,
      certificate,
      user,
      password,
      size,
      ...limits,
    });
    if (pool) {
      retired.push(pool.stats());
      pool.close();
      counters.rebuilds++;
    }
    pool = fresh;
    signature = next;
    return true;
  }
  function current() {
    if (closed) throw new PulseError("CLOSED");
    if (!pool) build();
    return pool;
  }
  // Reading the endpoint is synchronous, so concurrent callers cannot race.
  function refresh() {
    try {
      return build();
    } catch {
      return false; // server down or certificate half written
    }
  }
  async function attempt(fn) {
    const deadline = performance.now() + reconnectMs;
    for (let i = 0; ; i++) {
      try {
        return await fn(current());
      } catch (error) {
        if (closed || !NOT_SENT.has(error?.code)) throw error;
        if (error.code === "LOGIN_BUSY") {
          counters.loginBusy++;
          if (performance.now() >= deadline) throw error;
          await delay(40 + Math.random() * 80 * (i + 1));
          continue;
        }
        counters.reconnectFailures++;
        const changed = refresh();
        if (performance.now() >= deadline) throw error;
        if (!changed) await delay(Math.min(200, 25 * (i + 1)));
      }
    }
  }
  const run = (command) => attempt((p) => p.run(command));
  return {
    run,
    sql: (sql, params = {}) => run({ op: "sql", sql, params }),
    getMany: (table, ids, select) =>
      run({ op: "get_many", table, ids, select }),
    // The callback may run more than once only when no statement was sent.
    transaction: (fn) =>
      attempt((p) =>
        p.transaction(fn),
      ),
    // One guarded batch in one request. Not retried here on UNKNOWN.
    atomic: (commands, operationId) =>
      attempt((p) => p.atomic(commands, operationId)),
    monitor: () => attempt((p) => p.monitor()),
    ready: () => attempt((p) => p.ready()),
    stats() {
      const totals = { ...counters };
      for (const s of [...retired, ...(pool ? [pool.stats()] : [])])
        for (const [k, v] of Object.entries(s))
          if (typeof v === "number")
            totals[k] =
              k.startsWith("peak") || k.startsWith("max")
                ? Math.max(totals[k] ?? 0, v)
                : (totals[k] ?? 0) + v;
      return totals;
    },
    close() {
      closed = true;
      pool?.close();
    },
  };
}

/**
 * Administrator commands over loopback HTTP. Used at deploy time and by the
 * ops page. The bearer token dies with the server, so sign in again on demand.
 * httpPort(): the current HTTP port.
 */
export function createAdmin({ httpPort, user = "admin", password }) {
  let token, port;
  async function post(path, body, headers = {}) {
    const response = await fetch("http://127.0.0.1:" + port + path, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...headers },
      body: JSON.stringify(body),
      redirect: "error",
      signal: AbortSignal.timeout(30000),
    });
    if (response.status === 401) throw new PulseError("SESSION");
    if (!response.ok) throw new PulseError("HTTP_" + response.status);
    return response.json();
  }
  async function login() {
    port = httpPort();
    const reply = await post("/login", { user, password });
    if (!reply.token) throw new PulseError(reply.error || "LOGIN_FAILED");
    token = reply.token;
  }
  async function run(command) {
    for (let attempt = 0; ; attempt++) {
      try {
        if (!token || port !== httpPort()) await login();
        const reply = await post("/api", command, {
          Authorization: "Bearer " + token,
        });
        if (reply.error) throw new PulseError(reply.error, reply.message);
        return reply.ok;
      } catch (error) {
        // A dead token or a restarted server: sign in once more. A command
        // that reached the engine and failed is reported as is.
        const stale =
          error.code === "SESSION" ||
          error.code === "DENIED" ||
          !(error instanceof PulseError);
        if (!stale || attempt >= 1) throw error;
        token = undefined;
      }
    }
  }
  run.logout = async () => {
    if (!token) return;
    await post("/api", { op: "logout" }, { Authorization: "Bearer " + token })
      .catch(() => {});
    token = undefined;
  };
  return run;
}

// PulseDB native protocol v1. One outstanding request per TLS session.
import { connect } from "node:tls";
import { X509Certificate } from "node:crypto";
import { once } from "node:events";

export class PulseError extends Error {
  constructor(code, message = code, options) {
    super(message, options);
    this.name = "PulseError";
    this.code = code;
  }
}
function integer(value, max) {
  if (!Number.isSafeInteger(value) || value < 1 || value > max)
    throw new RangeError("Invalid driver limit or port");
  return value;
}
const MAX = 4 << 20;
function frame(value, limit) {
  const payload = JSON.stringify(value, (_, v) => {
    if (typeof v === "bigint") {
      if (v < -(1n << 63n) || v >= 1n << 64n)
        throw new PulseError("INTEGER_RANGE");
      return JSON.rawJSON(v.toString());
    }
    if (
      typeof v === "number" &&
      (!Number.isFinite(v) || (Number.isInteger(v) && !Number.isSafeInteger(v)))
    )
      throw new PulseError(
        "UNSAFE_INTEGER",
        "Use bigint for exact integers outside the safe Number range",
      );
    return v;
  });
  return packetFor(payload, limit);
}
function packetFor(payload, limit) {
  const length = Buffer.byteLength(payload);
  if (length > limit) throw new PulseError("FRAME_LIMIT");
  const packet = Buffer.allocUnsafe(length + 4);
  packet.writeUInt32BE(length);
  packet.write(payload, 4);
  return packet;
}

class Connection {
  constructor(socket, timeout, counters, losslessNumbers) {
    this.losslessNumbers = losslessNumbers;
    this.counters = counters;
    this.socket = socket;
    this.timeout = timeout;
    this.created = Date.now();
    this.id = 0;
    this.statements = new Map();
    socket.on("error", () => socket.destroy());
    socket.on("end", () => socket.destroy());
    // Each lease has at most one outstanding frame. Keep one listener for
    // the session so a burst of replies needs only one wakeup per request.
    this.pending = null;
    this.header = Buffer.allocUnsafe(4);
    socket.on("close", () => {
      this.pending?.reject(new Error("Disconnected"));
      this.pending = null;
    });
    socket.on("data", (chunk) => this.receive(chunk));
  }
  receive(chunk) {
    const p = this.pending;
    if (!p) return this.socket.destroy();
    let start = 0;
    if (!p.length) {
      start = chunk.copy(this.header, p.offset);
      p.offset += start;
      if (p.offset < 4) return;
      p.length = this.header.readUInt32BE();
      if (!p.length || p.length > MAX) return this.socket.destroy();
      p.offset = 0;
    }
    const available = chunk.length - start;
    if (available > p.length - p.offset) return this.socket.destroy();
    if (p.offset === 0 && available === p.length) {
      this.pending = null;
      p.resolve(chunk.toString("utf8", start));
      return;
    }
    p.body ??= Buffer.allocUnsafe(p.length);
    p.offset += chunk.copy(p.body, p.offset, start);
    if (p.offset === p.length) {
      this.pending = null;
      p.resolve(p.body.toString("utf8"));
    }
  }
  async prepared(sql, params, operationId) {
    if (typeof sql !== "string") throw new PulseError("INVALID");
    let name = this.statements.get(sql);
    if (!name) {
      if (this.statements.size === 16) {
        const [first, oldest] = this.statements.entries().next().value;
        await this.request({ op: "deallocate", name: oldest }, true);
        this.statements.delete(first);
      }
      name = "stmt_" + this.id;
      await this.request({ op: "prepare", name, sql }, true);
      this.statements.set(sql, name);
    }
    return this.request(
      { op: "execute_prepared", name, params, operation_id: operationId },
      true,
    );
  }
  directSql(sql) {
    // Only primitive strings without parameters enter this path. Build a
    // fixed envelope to keep user-defined JSON conversion out of it.
    checkCommand({ op: "sql", sql });
    const request = ++this.id;
    const payload = `{"request":${request},"command":{"op":"sql","sql":${JSON.stringify(sql)},"params":{}}}`;
    return this.exchange(packetFor(payload, MAX), request);
  }
  async request(command, internal = false) {
    const request = ++this.id;
    const packet = frame({ request, command }, MAX);
    // Check the serialized command, including any custom JSON conversion.
    if (!internal)
      checkCommand(JSON.parse(packet.subarray(4).toString()).command);
    return this.exchange(packet, request);
  }
  async exchange(data, id) {
    const socket = this.socket;
    if (socket.destroyed) throw new PulseError("DISCONNECTED");
    const timer = setTimeout(() => socket.destroy(), this.timeout);
    try {
      if (id !== undefined) this.counters.requests++;
      const text = await new Promise((resolve, reject) => {
        this.pending = { resolve, reject, offset: 0, length: 0 };
        socket.write(data);
      });
      // Every unsafe integer token contains at least 16 consecutive digits.
      // Lossless mode also needs the original spelling of short decimals.
      const reply =
        !this.losslessNumbers && !/\d{16}/.test(text)
          ? JSON.parse(text)
          : JSON.parse(text, (_, v, context) => {
              if (
                this.losslessNumbers &&
                typeof v === "number" &&
                (!/^-?\d+$/.test(context.source) ||
                  (!Number.isSafeInteger(v) &&
                    (BigInt(context.source) < -(1n << 63n) ||
                      BigInt(context.source) >= 1n << 64n)))
              )
                return JSON.rawJSON(context.source);
              if (
                typeof v === "number" &&
                Number.isInteger(v) &&
                !Number.isSafeInteger(v) &&
                /^-?\d+$/.test(context.source)
              )
                return BigInt(context.source);
              return v;
            });
      if (
        reply.request !== id ||
        (typeof reply.error !== "string" && !Object.hasOwn(reply, "ok"))
      )
        throw new Error("Invalid reply");
      if (reply.error) {
        const error = new PulseError(reply.error, reply.message);
        if (
          reply.error === "GUARD_FAILED" &&
          Number.isInteger(reply.step) &&
          reply.step >= 0 &&
          reply.step < 64
        ) {
          error.step = reply.step;
          if (typeof reply.missing === "boolean") error.missing = reply.missing;
        }
        throw error;
      }
      return reply.ok;
    } catch (error) {
      if (error instanceof PulseError && error.code !== "UNKNOWN") throw error;
      socket.destroy();
      throw new PulseError(
        id === undefined ? "DISCONNECTED" : "UNKNOWN",
        "No definitive reply from PulseDB",
        { cause: error },
      );
    } finally {
      clearTimeout(timer);
      this.last = Date.now();
    }
  }
}

async function open(cfg, counters) {
  const socket = connect({
    host: "127.0.0.1",
    port: cfg.port,
    servername: "localhost",
    ca: cfg.cert.toString(),
    rejectUnauthorized: true,
    minVersion: "TLSv1.2",
  });
  const timer = setTimeout(
    () => socket.destroy(new Error("TLS timeout")),
    cfg.timeout,
  );
  try {
    await once(socket, "secureConnect");
    if (!socket.getPeerCertificate().raw.equals(cfg.cert.raw))
      throw new Error("Certificate mismatch");
    clearTimeout(timer);
    socket.setNoDelay(true);
    const connection = new Connection(
      socket,
      cfg.timeout,
      counters,
      cfg.losslessNumbers,
    );
    const version = await connection.exchange(
      frame({ version: 1, user: cfg.user, password: cfg.password }, 4096),
    );
    if (version !== 1) throw new PulseError("VERSION");
    return connection;
  } catch (error) {
    socket.destroy();
    if (error instanceof PulseError) throw error;
    throw new PulseError(
      "CONNECT_FAILED",
      "Could not establish trusted PulseDB session",
      { cause: error },
    );
  } finally {
    clearTimeout(timer);
  }
}

function checkCommand(q) {
  if (
    !q ||
    typeof q.op !== "string" ||
    [
      "begin",
      "commit",
      "rollback",
      "use",
      "prepare",
      "execute_prepared",
      "deallocate",
      "prepared_stats",
    ].includes(q.op) ||
    (q.op === "sql" &&
      (typeof q.sql !== "string" ||
        /^[\s\u0085]*(begin|commit|rollback|use)\b/i.test(q.sql)))
  )
    throw new PulseError("SESSION_CONTROL");
}
function reads(run) {
  return {
    run,
    sql: (sql, params = {}) => run({ op: "sql", sql, params }),
    bulkInsert: (table, columns, rows, { upsert = false, operationId } = {}) =>
      run({
        op: "bulk_insert",
        table,
        columns,
        rows,
        upsert,
        operation_id: operationId,
      }),
    readBatch: (table, commands) => run({ op: "read_batch", table, commands }),
    getMany: (table, ids, select) =>
      run({ op: "get_many", table, ids, select }),
  };
}
export function createPool({
  port,
  user,
  password,
  certificate,
  losslessNumbers = false,
  size = 4,
  maxQueue = 128,
  timeout = 10000,
  acquireTimeout = 15000,
}) {
  if (
    typeof JSON.rawJSON !== "function" ||
    JSON.parse("0", (_, v, c) => c?.source) !== "0"
  )
    throw new Error("PulseDB requires Node.js 22+ with lossless JSON support");
  if (!user || !password) throw new TypeError("Credentials required");
  const cfg = {
    losslessNumbers,
    port: integer(port, 65535),
    user,
    password,
    cert: new X509Certificate(certificate),
    timeout: integer(timeout, 300000),
  };
  integer(maxQueue, 10000);
  integer(acquireTimeout, 300000);
  const slots = Array.from({ length: integer(size, 64) }, () => ({}));
  const idle = slots.slice(),
    waiting = [];
  let closed = false;
  const counters = {
    connections: 0,
    transactions: 0,
    commits: 0,
    conflicts: 0,
    unknown: 0,
    peakQueue: 0,
    requests: 0,
    queueTimeouts: 0,
    queueFull: 0,
    queueMs: 0,
    maxWaitMs: 0,
    connectMs: 0,
  };
  function acquire() {
    if (closed) throw new PulseError("CLOSED");
    if (idle.length) return idle.pop();
    if (waiting.length >= maxQueue) {
      counters.queueFull++;
      throw new PulseError("POOL_FULL");
    }
    return new Promise((resolve, reject) => {
      const w = { resolve, reject, start: performance.now() };
      w.timer = setTimeout(() => {
        waiting.splice(waiting.indexOf(w), 1);
        counters.queueTimeouts++;
        reject(new PulseError("POOL_TIMEOUT"));
      }, acquireTimeout);
      waiting.push(w);
      counters.peakQueue = Math.max(counters.peakQueue, waiting.length);
    });
  }
  async function lease(fn) {
    const candidate = acquire();
    const slot = candidate instanceof Promise ? await candidate : candidate;
    try {
      if (closed) throw new PulseError("CLOSED");
      const c = slot.connection;
      if (
        !c ||
        c.socket.destroyed ||
        Date.now() - c.last > 240000 ||
        Date.now() - c.created > 3300000
      ) {
        c?.socket.destroy();
        const start = performance.now();
        slot.connection = await open(cfg, counters);
        counters.connectMs += performance.now() - start;
        counters.connections++;
      }
      if (closed) throw new PulseError("CLOSED");
      return await fn(slot.connection);
    } catch (error) {
      if (error?.code === "CONFLICT") counters.conflicts++;
      if (error?.code === "UNKNOWN") counters.unknown++;
      throw error;
    } finally {
      if (closed) slot.connection?.socket.destroy();
      const w = waiting.shift();
      if (w) {
        clearTimeout(w.timer);
        const wait = performance.now() - w.start;
        counters.queueMs += wait;
        counters.maxWaitMs = Math.max(counters.maxWaitMs, wait);
        w.resolve(slot);
      } else idle.push(slot);
    }
  }
  const run = (q) => lease((c) => c.request(q));
  // Only increments explicitly submitted here share a pipeline. Limit the
  // pending turn to one frame and leave all backpressure to the usual pool.
  let increments = [];
  async function flushIncrements() {
    const group = increments;
    increments = [];
    if (!group.length) return;
    try {
      const results = await run({
        op: "write_pipeline",
        commands: group.map((item) => item.command),
      });
      if (!Array.isArray(results) || results.length !== group.length)
        throw new PulseError("UNKNOWN");
      for (const [i, { resolve, reject }] of group.entries()) {
        const result = results[i];
        if (typeof result?.error === "string")
          reject(new PulseError(result.error));
        else if (result?.ok?.affected === 0 || result?.ok?.affected === 1)
          resolve(result.ok);
        else reject(new PulseError("UNKNOWN"));
      }
    } catch (error) {
      for (const item of group) item.reject(error);
    }
  }
  async function increment(table, id, column, amount = 1, operationId) {
    if (closed) throw new PulseError("CLOSED");
    const int64 = (v) =>
      Number.isSafeInteger(v) ||
      (typeof v === "bigint" && v >= -(1n << 63n) && v < 1n << 63n);
    const text = (v) => typeof v === "string" && v.length > 0 && v.length <= 4096;
    if (
      !text(table) || !text(column) || !(text(id) || int64(id)) ||
      !int64(amount) || amount <= 0 ||
      (operationId !== undefined && !text(operationId))
    )
      throw new PulseError("INVALID");
    const command = { op: "increment", table, id, column, amount, operation_id: operationId };
    return new Promise((resolve, reject) => {
      if (!increments.length) queueMicrotask(flushIncrements);
      increments.push({ command, resolve, reject });
      if (increments.length === 32) void flushIncrements();
    });
  }
  return {
    ...reads(run),
    increment,
    async writePipeline(commands) {
      if (!Array.isArray(commands) || !commands.length || commands.length > 32)
        throw new RangeError("Expected 1..32 writes");
      const count = commands.length;
      const results = await run({ op: "write_pipeline", commands });
      if (
        !Array.isArray(results) || results.length !== count ||
        results.some((item) =>
          !item || Object.keys(item).length !== 1 ||
          !(Object.hasOwn(item, "ok") || typeof item.error === "string")
        )
      ) throw new PulseError("UNKNOWN");
      return results;
    },
    sql: (sql, params) =>
      typeof sql === "string" && params === undefined
        ? lease((c) => c.directSql(sql))
        : run({ op: "sql", sql, params: params === undefined ? {} : params }),
    prepared: (sql, params = {}, operationId) =>
      lease((c) => c.prepared(sql, params, operationId)),
    atomic: (commands, operationId) =>
      run({ op: "atomic", commands, operation_id: operationId }),
    monitor: () => run({ op: "monitor" }),
    // Call before serving traffic. Each lease claims its slot synchronously.
    async ready() {
      const results = await Promise.allSettled(
        slots.map(() => lease(() => {})),
      );
      const failure = results.find((r) => r.status === "rejected");
      if (failure) throw failure.reason;
    },
    stats: () => ({
      ...counters,
      waiting: waiting.length,
      active: size - idle.length,
    }),
    transaction: (fn) =>
      lease(async (c) => {
        counters.transactions++;
        let active = true,
          busy = false,
          failed;
        async function send(q) {
          if (!active || busy || failed) {
            failed ??= new PulseError("TRANSACTION_STATE");
            throw failed;
          }
          busy = true;
          try {
            return await c.request(q);
          } catch (error) {
            failed = error;
            throw error;
          } finally {
            busy = false;
          }
        }
        await c.request({ op: "begin" }, true);
        try {
          const result = await fn({
            ...reads(send),
            async *pages(sql, params = {}, size = 256) {
              let cursor = null;
              do {
                const page = await send({
                  op: "stream_page",
                  sql,
                  params,
                  page: { size, cursor },
                });
                if (!Array.isArray(page.rows) || !Object.hasOwn(page, "next"))
                  throw new PulseError("INVALID_STREAM");
                cursor = page.next;
                if (page.rows.length) yield page.rows;
              } while (cursor !== null);
            },
          });
          active = false;
          if (failed) throw failed;
          if (busy) throw new PulseError("TRANSACTION_STATE");
          await c.request({ op: "commit" }, true);
          counters.commits++;
          return result;
        } catch (error) {
          active = false;
          // Never put a session with an unfinished transaction back in the pool.
          if (busy || error?.code === "UNKNOWN") c.socket.destroy();
          else if (!c.socket.destroyed)
            await c
              .request({ op: "rollback" }, true)
              .catch(() => c.socket.destroy());
          throw error;
        }
      }),
    close() {
      closed = true;
      for (const w of waiting.splice(0)) {
        clearTimeout(w.timer);
        w.reject(new PulseError("CLOSED"));
      }
      for (const slot of idle) slot.connection?.socket.destroy();
    },
  };
}

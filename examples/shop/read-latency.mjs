// Engine experiment: what does a point read cost, alone and next to writers,
// before and after column policies make reads audited?
//
//   node examples/shop/read-latency.mjs target/release/pulsedb[.exe]
//
// Uses its own disposable loopback store and synthetic rows. Prints one JSON
// line per case. Optional: READ_SECONDS (default 6), READ_WRITERS (default 16).
import { randomBytes, randomUUID } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import { createPool } from "../../drivers/node/index.mjs";
import { createAdmin } from "./db.mjs";
import { retry } from "./schema.mjs";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const seconds = Number(process.env.READ_SECONDS ?? 6);
const writers = Number(process.env.READ_WRITERS ?? 16);
if (!Number.isFinite(seconds) || seconds <= 0 || !Number.isInteger(writers) || writers < 1 || writers > 128)
  throw new RangeError("Expected positive READ_SECONDS and READ_WRITERS in 1..128");
const secret = () => randomBytes(24).toString("hex");
const tmp = mkdtempSync(join(realpathSync(tmpdir()), "pulse-shop-read-"));
const dir = join(tmp, "store");
const passwords = { admin: secret(), plain: secret(), cols: secret(), writer: secret() };
const env = { PATH: "", PULSE_SHUTDOWN_STDIN: "1" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const round = (x) => Math.round(x * 100) / 100;
function percentiles(values) {
  const s = [...values].sort((a, b) => a - b);
  const at = (p) => (s.length ? round(s[Math.min(s.length, Math.ceil((p / 100) * s.length)) - 1]) : null);
  return { n: s.length, p50: at(50), p95: at(95), p99: at(99), max: at(100) };
}

execFileSync(exe, ["init", dir], { env: { ...env, PULSE_PASSWORD: passwords.admin }, windowsHide: true });
const child = spawn(exe, ["serve", dir], { env, windowsHide: true, stdio: ["pipe", "pipe", "inherit"] });
const lines = createInterface({ input: child.stdout });
const [first] = await once(lines, "line");
lines.on("line", () => {});
const address = JSON.parse(first);
const port = (text) => Number(text.split(":")[1]);
const admin = createAdmin({ httpPort: () => port(address.http), password: passwords.admin });
const pools = [];
const pool = (user, size = 1) => {
  const p = createPool({
    port: port(address.native),
    certificate: readFileSync(join(dir, "server.der")),
    user,
    password: passwords[user],
    size,
  });
  pools.push(p);
  return p;
};

try {
  await retry(() =>
    admin({
      op: "migrate",
      version: 1,
      name: "read_latency",
      statements: [
        "CREATE DATABASE bench",
        "CREATE TABLE bench.items (id INT PRIMARY KEY, name TEXT, price BIGINT, secret TEXT)",
        "CREATE TABLE bench.events (id TEXT PRIMARY KEY, n BIGINT)",
      ],
    }),
  );
  await admin({
    op: "insert_many",
    table: "bench.items",
    rows: Array.from({ length: 200 }, (_, i) => ({ id: i + 1, name: "item " + (i + 1), price: 100 + i, secret: "s" })),
  });
  const user = async (name, grants) => {
    await retry(() => admin({ op: "user", user: name, password: passwords[name] }));
    for (const [scope, level] of grants) await retry(() => admin({ op: "grant", user: name, scope, level }));
  };
  await user("plain", [["bench.items", "select"]]);
  await user("writer", [["bench.events", "select,insert"]]);

  const stats = async () => (await admin({ op: "write_stats" })).writes;
  const read = async (db) => {
    const id = 1 + Math.floor(Math.random() * 200);
    const row = await db.run({ op: "get", table: "bench.items", id, select: ["id", "name", "price"] });
    if (row?.id !== id || row.name !== "item " + id || row.price !== 99 + id || "secret" in row)
      throw new Error("Point read returned unexpected data");
  };

  // Closed-loop reader with a 5 ms pause after each completed request.
  async function measure(label, db, { load }) {
    const reads = [], writes = [];
    let n = 0;
    const writerPool = load ? pool("writer", 4) : null;
    await writerPool?.ready();
    await db.ready();
    for (let i = 0; i < 20; i++) await read(db);
    const before = await stats();
    const start = performance.now();
    const end = start + seconds * 1000;
    const reader = async () => {
      do {
        const t = performance.now();
        await read(db);
        reads.push(performance.now() - t);
        await sleep(5);
      } while (performance.now() < end);
    };
    const writer = async () => {
      while (performance.now() < end) {
        const t = performance.now();
        await writerPool.run({ op: "insert", table: "bench.events", row: { id: randomUUID(), n: n++ } });
        writes.push(performance.now() - t);
      }
    };
    await Promise.all([reader(), ...Array.from({ length: load ? writers : 0 }, writer)]);
    const elapsed = (performance.now() - start) / 1000;
    const after = await stats();
    writerPool?.close();
    const delta = (key) => Number.isFinite(after[key]) && Number.isFinite(before[key]) ? after[key] - before[key] : null;
    const result = {
      case: label,
      read: percentiles(reads),
      ...(load ? { write: percentiles(writes), writesPerSecond: Math.round(writes.length / elapsed) } : {}),
      // At idle, flushes per read shows whether a read costs a durable sync.
      ...(load || delta("flushes") === null ? {} : { flushesPerRead: round(delta("flushes") / reads.length) }),
      auditFrames: delta("audit_frames"),
      sharedAuditFrames: delta("shared_audit_frames"),
      mixedGroups: delta("mixed_groups"),
    };
    console.log(JSON.stringify(result));
    return result;
  }

  const plain = pool("plain");
  console.log("# Phase A: no column policy anywhere in the store");
  await measure("A plain reader, idle", plain, { load: false });
  await measure("A plain reader, with writers", plain, { load: true });

  console.log("# Phase B: one account gets a column list (policy catalog active)");
  await user("cols", [["bench.items", "select"]]);
  await retry(() => admin({ op: "set_columns", user: "cols", table: "bench.items", read: ["id", "name", "price"], write: [] }));
  const cols = pool("cols");
  const plain2 = pool("plain"); // the policy change may have revoked sessions
  await measure("B plain reader, idle", plain2, { load: false });
  await measure("B plain reader, with writers", plain2, { load: true });
  await measure("B column-restricted reader, idle", cols, { load: false });
  await measure("B column-restricted reader, with writers", cols, { load: true });
} finally {
  for (const p of pools) p.close();
  await admin.logout().catch(() => {});
  child.stdin.end("shutdown\n");
  await Promise.race([once(child, "exit"), sleep(15000, undefined, { ref: false })]);
  if (child.exitCode === null) child.kill("SIGKILL");
  rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
}

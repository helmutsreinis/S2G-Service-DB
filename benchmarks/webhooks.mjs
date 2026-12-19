// Node 22. Measure public HTTP request-to-commit latency separately from the receiver.
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve, dirname, join } from "node:path";
import { spawn, execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
import { once } from "node:events";
import { createServer } from "node:http";
import { performance } from "node:perf_hooks";
import { setTimeout as sleep } from "node:timers/promises";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import assert from "node:assert/strict";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const base = realpathSync(tmpdir());
const root = mkdtempSync(join(base, "pulse-webhook-bench-"));
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "", PULSE_PASSWORD: pw };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const seen = new Set();
let last = 0;
const receiver = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const bytes = Buffer.concat(chunks),
    h = req.headers,
    id = h["idempotency-key"];
  const sig = createHmac("sha256", key)
    .update("v1." + h["x-pulsedb-timestamp"] + "." + id + ".")
    .update(bytes)
    .digest();
  assert.ok(timingSafeEqual(sig, Buffer.from(h["x-pulsedb-signature"], "hex")));
  const payload = JSON.parse(bytes);
  assert.equal(payload.order, seen.size + 1);
  assert.ok(!seen.has(id));
  seen.add(id);
  last = performance.now();
  res.writeHead(204).end();
});
const summary = (a) => {
  a.sort((x, y) => x - y);
  const at = (q) => a[Math.ceil(a.length * q) - 1];
  return {
    samples: a.length,
    p50_ms: at(0.5),
    p99_ms: at(0.99),
    max_ms: at(1),
  };
};
async function trial(n, online) {
  const dir = join(root, online ? "online" : "offline");
  execFileSync(exe, ["init", dir], { env, windowsHide: true });
  const server = spawn(exe, ["serve", dir], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "inherit"],
    env: {
      ...env,
      PULSE_PASSWORD: "",
      ...(online
        ? {
            PULSE_FIXTURE_ADDR: "127.0.0.1:" + receiver.address().port,
            PULSE_HOOK_KEY: key,
          }
        : {}),
    },
  });
  try {
    const [line] = await once(
      createInterface({ input: server.stdout }),
      "line",
      { signal: AbortSignal.timeout(15000) },
    );
    const { http, fixture } = JSON.parse(line);
    assert.equal(fixture, online);
    assert.match(http, /^127\.0\.0\.1:\d+$/);
    let token;
    async function run(body) {
      const res = await fetch("http://" + http + (token ? "/api" : "/login"), {
        method: "POST",
        body: JSON.stringify(body),
        redirect: "error",
        headers: {
          "Content-Type": "application/json",
          ...(token ? { Authorization: "Bearer " + token } : {}),
        },
        signal: AbortSignal.timeout(30000),
      });
      assert.equal(res.status, 200);
      const data = await res.json();
      assert.ok(!data.error, data.message || data.error);
      return token ? data.ok : data.token;
    }
    token = await run({ user: "admin", password: pw });
    for (const sql of [
      "create database d",
      "create table d.orders (id int primary key, state text, note text)",
    ])
      await run({ op: "sql", sql });
    const add = (id) =>
      run({
        op: "insert",
        table: "d.orders",
        row: { id, state: "paid", note: "x".repeat(256) },
      });
    for (let i = 1; i <= 8; i++) await add(-i);
    let installed = 0,
      id = 0,
      total = 0;
    for (const hooks of online ? [1] : [0, 1, 10, 100, 1000]) {
      for (; installed < hooks; installed++) {
        await run({
          op: "save_hook",
          name: "hook_" + installed,
          revision: 0,
          config: {
            table: "d.orders",
            events: ["INSERT"],
            fields: ["id"],
            groups: [
              [{ source: "NEW", field: "state", op: "eq", value: "paid" }],
            ],
            request: {
              url: "fixture",
              method: "POST",
              auth: "hmac",
              secret_ref: "fixture",
              headers: {},
              query: {},
              timeout_ms: 5000,
              max_attempts: 1,
              delay_s: 1,
            },
            template: { order: "{{NEW.id}}" },
          },
        });
      }
      const count = online
        ? n
        : Math.min(n, Math.max(5, Math.floor(1000 / Math.max(1, hooks))));
      const before = await run({ op: "stats" }),
        durations = [];
      const start = performance.now();
      for (let j = 0; j < count; j++) {
        const t = performance.now();
        const reply = await add(++id);
        durations.push(performance.now() - t);
        assert.equal(reply.id, id);
      }
      const elapsed = performance.now() - start;
      total += count * hooks;
      const after = await run({ op: "stats" });
      const result = {
        mode: online ? "loopback" : "queued",
        hooks,
        commit: summary(durations),
        elapsed_ms: elapsed,
        rows_s: (count * 1000) / elapsed,
        wal_growth_bytes: after.wal_bytes - before.wal_bytes,
        expected: count * hooks,
      };
      if (online) {
        let acknowledged = 0;
        while (performance.now() - start < 60000) {
          acknowledged =
            (await run({ op: "delivery_history" })).counts.delivered || 0;
          if (acknowledged === count) break;
          await sleep(20);
        }
        assert.equal(acknowledged, count);
        assert.equal(seen.size, count);
        result.last_receive_ms = last - start;
        result.signed_requests_s = (count * 1000) / (last - start);
        result.observed_drain_ms = performance.now() - start;
      } else {
        assert.equal(
          (await run({ op: "delivery_history" })).counts.suspended || 0,
          total,
        );
      }
      assert.ok(Number.isFinite(result.wal_growth_bytes));
      console.log(JSON.stringify(result));
    }
  } finally {
    if (server.exitCode === null) {
      const exited = once(server, "exit");
      server.kill();
      await exited;
    }
  }
}
try {
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");
  await trial(100, false);
  await trial(100, true);
} finally {
  receiver.close();
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-webhook-bench-"))
  )
    rmSync(root, { recursive: true, force: true });
}

// Node 22. Measure TCP connections at a signing-aware loopback receiver.
// The same ordered hook and durable acknowledgments are used in each trial.
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const base = realpathSync(tmpdir()),
  root = mkdtempSync(join(base, "pulse-traffic-"));
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const metrics = (api) => api({ op: "webhook_workspace", workers_only: true });

async function trial(run, mode) {
  const close = mode === "close",
    limited = mode === "limited",
    n = limited ? 21 : 128;
  const rps = limited ? 20 : 1000,
    burst = limited ? 1 : 16;
  const dir = join(root, mode + run);
  const pw = randomBytes(32).toString("hex"),
    key = randomBytes(32).toString("hex");
  const config = { exe, dir, env, key, pw, workers: 4, limit: 4 };
  const ids = new Set();
  let sockets = 0,
    first,
    last,
    error,
    queued;
  const receiver = createServer(async (req, res) => {
    first ??= performance.now();
    try {
      const chunks = [];
      for await (const b of req) chunks.push(b);
      const bytes = Buffer.concat(chunks),
        h = req.headers,
        id = h["idempotency-key"];
      const sig = createHmac("sha256", key)
        .update("v1." + h["x-pulsedb-timestamp"] + "." + id + ".")
        .update(bytes)
        .digest();
      assert.ok(
        timingSafeEqual(sig, Buffer.from(h["x-pulsedb-signature"], "hex")),
      );
      assert.ok(id && !ids.has(id));
      assert.equal(h["x-pulsedb-delivery-attempt"], "1");
      assert.deepEqual(JSON.parse(bytes), { order: 1000 + ids.size });
      ids.add(id);
      if (close) res.setHeader("Connection", "close");
      res.writeHead(204).end();
      last = performance.now();
    } catch (e) {
      error = e;
      res.writeHead(400).end();
    }
  });
  receiver.on("connection", () => sockets++);
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");
  try {
    execFileSync(exe, ["init", dir], {
      env: { ...env, PULSE_PASSWORD: pw },
      windowsHide: true,
    });
    await serveWebhookStore(config, async (api) => {
      for (const sql of [
        "create database d",
        "create table d.jobs (id int primary key)",
      ])
        await api({ op: "sql", sql });
      await api({
        op: "set_delivery_policy",
        confirm: true,
        limits: {
          ...(await metrics(api)).queue.limits,
          max_pending: n,
          hosts: { fixture: { rps, burst, failures: 5, cooldown_ms: 30000 } },
        },
      });
      await api({
        op: "save_hook",
        name: "orders",
        revision: 0,
        config: {
          table: "d.jobs",
          fields: ["id"],
          events: ["INSERT"],
          groups: [],
          template: { order: "{{NEW.id}}" },
          request: {
            url: "fixture",
            method: "POST",
            auth: "hmac",
            secret_ref: "fixture",
            headers: {},
            query: {},
            timeout_ms: 15000,
            max_attempts: 1,
            delay_s: 1,
            max_in_flight: 4,
            order: "hook",
          },
        },
      });
      const rows = Array.from({ length: n }, (_, i) => ({ id: 1000 + i }));
      await api({ op: "insert_many", table: "d.jobs", rows });
      queued = (await metrics(api)).queue;
      assert.equal(queued.pending, n);
      await api(
        { op: "insert", table: "d.jobs", row: { id: 2000 } },
        "OUTBOX_FULL",
      );
      assert.equal((await api({ op: "stats" })).rows, n);
    });
    await serveWebhookStore({ ...config, receiver }, async (api) => {
      const start = performance.now();
      while ((await api({ op: "stats" })).pending) {
        if (error) throw error;
        assert.ok(performance.now() - start < 60000, "drain deadline");
        await sleep(20);
      }
      if (error) throw error;
      const { queue, workers } = await metrics(api);
      assert.equal(queue.records, n);
      assert.equal(queue.pending, 0);
      assert.equal(ids.size, n);
      assert.equal(workers.destinations.fixture.starts, n);
      assert.equal(workers.clients.built, 1);
      assert.equal(sockets, close ? n : 1);
      const elapsed = last - first;
      if (limited) assert.ok(elapsed >= 950, "rate budget exceeded");
      console.log(
        JSON.stringify({
          run,
          mode,
          rps,
          burst,
          verified: ids.size,
          sockets,
          client_hits: workers.clients.hits,
          elapsed_ms: +elapsed.toFixed(2),
          intervals_s: +(((n - 1) * 1000) / elapsed).toFixed(2),
          queued_bytes: queued.reserved_bytes,
          retained_bytes: queue.reserved_bytes,
          pending: queue.pending,
        }),
      );
    });
  } finally {
    receiver.close();
  }
}
try {
  for (let run = 1; run <= 3; run++) {
    for (const mode of run % 2
      ? ["close", "keep", "limited"]
      : ["keep", "close", "limited"])
      await trial(run, mode);
  }
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-traffic-"))
  )
    rmSync(root, { recursive: true, force: true });
}

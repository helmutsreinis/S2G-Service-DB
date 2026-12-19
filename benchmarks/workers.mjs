// Public HTTP API and a signed loopback receiver. Node 22, release server.
// The receiver pauses the store while acknowledging request 35. Only one
// request can be outstanding during this restart check.
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve, dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { once } from "node:events";
import { createServer } from "node:http";
import { performance } from "node:perf_hooks";
import { setTimeout as sleep } from "node:timers/promises";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import assert from "node:assert/strict";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const base = realpathSync(tmpdir());
const root = mkdtempSync(join(base, "pulse-worker-bench-"));
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const clock = () => performance.now();
const round = (x) => Number(x.toFixed(2));
async function trial(run, n, workers, limit, batch, delay, restart = false) {
  const dir = join(
    root,
    run + "-" + n + "-" + workers + "-" + limit + "-" + batch,
  );
  const rows = new Set(),
    events = new Set(),
    deliveries = new Set(),
    requests = new Set();
  const sizes = {};
  let active = 0,
    peak = 0,
    first,
    last,
    error,
    segment = 0,
    partial = 0,
    elapsed = 0;
  const loggedIn = Promise.withResolvers();
  function add(seen, id) {
    assert.ok(id && !seen.has(id), "missing or duplicate identifier");
    seen.add(id);
  }
  const receiver = createServer(async (req, res) => {
    const start = clock();
    first ??= start;
    peak = Math.max(peak, ++active);
    try {
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const bytes = Buffer.concat(chunks),
        h = req.headers,
        id = h["idempotency-key"];
      assert.equal(req.method, "POST");
      assert.equal(req.url, "/events");
      assert.equal(h["x-pulsedb-delivery-attempt"], "1");
      assert.equal(h["x-pulsedb-webhook-id"], "orders");
      const sig = createHmac("sha256", key)
        .update("v1." + h["x-pulsedb-timestamp"] + "." + id + ".")
        .update(bytes)
        .digest();
      assert.ok(
        timingSafeEqual(sig, Buffer.from(h["x-pulsedb-signature"], "hex")),
      );
      const v = JSON.parse(bytes);
      add(requests, id);
      const members = batch
        ? v.events
        : [{ deliveryId: id, eventId: h["x-pulsedb-event-id"], body: v }];
      if (batch) {
        assert.equal(v.version, 1);
        assert.equal(h["x-pulsedb-batch-size"], String(members.length));
        assert.equal(h["x-pulsedb-event-id"], id);
        assert.ok(
          members.length <= batch &&
            members.length > 0 &&
            bytes.length <= 1048576,
        );
        if (members.length < batch) partial++;
      }
      sizes[members.length] = (sizes[members.length] || 0) + 1;
      for (const m of members) {
        assert.ok(
          Number.isInteger(m.body.order) &&
            m.body.order >= 1 &&
            m.body.order <= n,
        );
        add(rows, m.body.order);
        add(events, m.eventId);
        add(deliveries, m.deliveryId);
      }
      if (restart && requests.size === 35) {
        assert.equal(rows.size, 17500);
        const api = await loggedIn.promise;
        await api({ op: "pause", name: "orders" });
      }
      if (delay) await sleep(delay);
      last = clock();
      res.writeHead(204).end();
    } catch (e) {
      error = e;
      res.writeHead(400).end();
    } finally {
      active--;
    }
  });
  const serve = (online, fn) =>
    serveWebhookStore(
      {
        exe,
        dir,
        env,
        workers,
        limit,
        receiver: online ? receiver : null,
        pw,
        key,
      },
      async (api) => {
        if (online) loggedIn.resolve(api);
        return fn(api);
      },
    );
  try {
    receiver.listen(0, "127.0.0.1");
    await once(receiver, "listening");
    execFileSync(exe, ["init", dir], {
      env: { ...env, PULSE_PASSWORD: pw },
      windowsHide: true,
    });
    let enqueueMs, walBytes;
    await serve(false, async (api) => {
      for (const sql of [
        "create database d",
        "create table d.orders (id int primary key)",
      ])
        await api({ op: "sql", sql });
      const request = {
        url: "fixture",
        method: "POST",
        auth: "hmac",
        secret_ref: "fixture",
        headers: {},
        query: {},
        timeout_ms: 15000,
        max_attempts: 1,
        delay_s: 1,
        max_in_flight: restart ? 1 : 4,
      };
      if (batch)
        request.batch = {
          max_events: batch,
          max_bytes: 1048576,
          flush_ms: restart ? 60000 : 100,
        };
      await api({
        op: "save_hook",
        name: "orders",
        revision: 0,
        config: {
          table: "d.orders",
          fields: ["id"],
          events: ["INSERT"],
          groups: [],
          template: { order: "{{NEW.id}}" },
          request,
        },
      });
      const before = await api({ op: "stats" }),
        start = clock();
      for (let i = 0; i < n; i += 500) {
        const group = Array.from({ length: Math.min(500, n - i) }, (_, k) => ({
          id: i + k + 1,
        }));
        const saved = await api({
          op: "insert_many",
          table: "d.orders",
          rows: group,
        });
        assert.equal(saved.ids.length, group.length);
      }
      enqueueMs = clock() - start;
      const after = await api({ op: "stats" });
      assert.equal(after.pending, n);
      walBytes = after.wal_bytes - before.wal_bytes;
    });
    for (const pending of restart ? [17500, 0] : [0]) {
      await serve(true, async (api) => {
        if (segment) {
          assert.equal((await api({ op: "stats" })).pending, 17500);
          await api({ op: "resume", name: "orders" });
        }
        const start = clock();
        while ((await api({ op: "stats" })).pending !== pending) {
          if (error) throw error;
          assert.ok(clock() - start < 180000, "drain timed out");
          await sleep(20);
        }
        if (error) throw error;
        assert.equal(rows.size, n - pending);
        assert.equal(
          (await api({ op: "delivery_history" })).counts.delivered,
          n - pending,
        );
        assert.ok(last >= first);
        elapsed += last - first;
        first = undefined;
        segment++;
      });
    }
    assert.equal(requests.size, Math.ceil(n / (batch || 1)));
    assert.equal(events.size, n);
    assert.equal(deliveries.size, n);
    assert.equal(partial, batch && n % batch ? 1 : 0);
    assert.ok(peak <= Math.min(workers, limit, restart ? 1 : 4));
    if (workers > 1 && limit > 1 && !restart) assert.ok(peak > 1);
    console.log(
      JSON.stringify({
        run,
        rows: n,
        workers,
        per_host: limit,
        per_hook: restart ? 1 : 4,
        batch,
        delay_ms: delay,
        enqueue_ms: round(enqueueMs),
        wal_bytes: walBytes,
        requests: requests.size,
        sizes,
        peak,
        restart_after: restart ? 35 : null,
        receiver_ms: round(elapsed),
        events_s: round((n * 1000) / elapsed),
        verified: rows.size,
        pending: 0,
      }),
    );
  } finally {
    receiver.close();
  }
}
try {
  if (process.argv[3] !== "restart") {
    for (let i = 1; i <= 3; i++) {
      const modes = [
        [1, 4, 0],
        [4, 4, 0],
        [4, 2, 0],
        [4, 4, 25],
      ];
      for (let j = 0; j < modes.length; j++)
        await trial(i, 203, ...modes[(j + i - 1) % modes.length], 15);
    }
  }
  if (process.argv[3] !== "timing") await trial(1, 35000, 4, 4, 500, 0, true);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-worker-bench-"))
  )
    rmSync(root, { recursive: true, force: true });
}

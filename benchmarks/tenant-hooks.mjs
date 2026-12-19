// End-to-end tenant-filtered ingestion and signed delivery. Node 22.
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
  root = mkdtempSync(join(base, "pulse-tenant-trial-"));
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;

const binding = { principal: "north_export", tenant: "north" };
const table = "shop.orders",
  rows = 8192,
  batch = 128;
env.PULSE_FIXTURE_BINDING = JSON.stringify(binding);
async function trial(run) {
  const dir = join(root, String(run));
  const ids = new Set(),
    deliveries = new Set(),
    requests = new Set();
  let failure;
  const receiver = createServer(async (req, res) => {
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

      assert.equal(h["x-pulsedb-batch-size"], String(batch));
      assert.equal(h["x-pulsedb-delivery-attempt"], "1");
      assert.ok(!requests.has(id));
      requests.add(id);
      const { events } = JSON.parse(bytes);
      assert.equal(events.length, batch);
      for (const { body, deliveryId } of events) {
        const k = body.key;
        assert.ok(Number.isInteger(k) && k >= 0 && k < rows && k % 2 === 0);
        assert.deepEqual(body.current, { id: k, title: "north" + k });
        assert.ok(!("tenant" in body));
        assert.ok(!ids.has(k) && !deliveries.has(deliveryId));
        ids.add(k);
        deliveries.add(deliveryId);
      }
      res.writeHead(204).end();
    } catch (e) {
      failure = e;
      res.writeHead(400).end();
    }
  });
  try {
    receiver.listen(0, "127.0.0.1");
    await once(receiver, "listening");
    execFileSync(exe, ["init", dir], {
      env: { ...env, PULSE_PASSWORD: pw },
      windowsHide: true,
    });
    const options = { exe, dir, env, key, pw, workers: 4, limit: 4, receiver };
    let metrics;
    await serveWebhookStore(options, async (api) => {
      await api({ op: "sql", sql: "create database shop" });
      await api({
        op: "sql",
        sql: "create table shop.orders(id int primary key, org text not null, title text, flag int, notes text)",
      });
      await api({ op: "protect_table", table, column: "org" });
      await api({
        op: "issue_service_key",
        table,
        user: binding.principal,
        tenant: "north",
        level: "r",
        expires: Math.floor(Date.now() / 1000) + 3600,
      });
      await api({
        op: "set_columns",
        user: binding.principal,
        table,
        read: ["id", "title", "flag"],
        write: [],
      });
      await api({
        op: "save_hook",
        name: "orders",
        revision: 0,
        config: {
          table,
          fields: ["id", "title"],
          events: ["INSERT"],
          groups: [[{ source: "NEW", field: "flag", op: "eq", value: 1 }]],
          template: null,
          request: {
            url: "fixture",
            method: "POST",
            auth: "hmac",
            secret_ref: "fixture",
            headers: {},
            query: {},
            max_in_flight: 4,
            timeout_ms: 15000,
            max_attempts: 1,
            delay_s: 1,
            binding,
            batch: { max_events: batch, max_bytes: 1048576, flush_ms: 60000 },
          },
        },
      });
      const before = await api({ op: "stats" });
      const start = performance.now();
      for (let offset = 0; offset < rows; offset += 512) {
        const group = Array.from({ length: 512 }, (_, j) => {
          const id = offset + j,
            org = id % 2 === 0 ? "north" : "south";
          return { id, org, title: org + id, flag: 1, notes: "withheld" };
        });
        const saved = await api({ op: "insert_many", table, rows: group });
        assert.equal(saved.ids.length, group.length);
      }
      const written = performance.now();
      let after = await api({ op: "stats" });
      while (after.pending) {
        if (failure) throw failure;
        assert.ok(performance.now() - start < 90000, "drain timeout");
        await sleep(10);
        after = await api({ op: "stats" });
      }
      const total = performance.now() - start;
      if (failure) throw failure;
      assert.equal(after.rows, rows);
      assert.equal(ids.size, rows / 2);
      assert.equal(requests.size, rows / 2 / batch);
      const round = (n) => Number(n.toFixed(3));
      metrics = {
        run,
        rows,
        batch,
        delivered: ids.size,
        requests: requests.size,
        ingest_ms: round(written - start),
        total_ms: round(total),
        delivered_per_s: round((ids.size * 1000) / total),
        wal_bytes: after.wal_bytes - before.wal_bytes,
      };
      await api({ op: "checkpoint" });
    });
    await serveWebhookStore(options, async (api) => {
      const history = await api({ op: "delivery_history" });
      assert.deepEqual(history.counts, { delivered: rows / 2 });
      assert.ok(
        history.records.every(
          (d) =>
            d.binding.tenant === "north" &&
            d.binding.principal === binding.principal,
        ),
      );
      assert.equal((await api({ op: "stats" })).pending, 0);
    });
    if (failure) throw failure;
    console.log(JSON.stringify({ ...metrics, recovered: true }));
  } finally {
    receiver.closeAllConnections();
    receiver.close();
  }
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-tenant-trial-"))
  )
    rmSync(root, { recursive: true, force: true });
}

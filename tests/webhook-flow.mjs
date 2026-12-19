// End-to-end dispatcher tests with a private receiver, a held response
// and multiple hooks sharing a single destination budget. Node.js 22.
import { serveWebhookStore } from "./webhook-server.mjs";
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
  root = mkdtempSync(join(base, "pulse-flow-")),
  dir = join(root, "store");
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const config = { exe, dir, env, key, pw, workers: 4, limit: 4 };
const release = Promise.withResolvers(),
  probe = Promise.withResolvers();
const events = [],
  limited = [],
  sockets = new Set();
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
    const { tag } = JSON.parse(bytes);
    sockets.add(req.socket);
    events.push({ tag, id, hook: h["x-pulsedb-webhook-id"] });
    if (
      id.includes("-test-") &&
      events.filter((e) => e.id === id).length === 1
    ) {
      res.writeHead(422).end();
      return;
    }
    if (tag === "old" && h["x-pulsedb-delivery-attempt"] === "1") {
      await release.promise;
      res.writeHead(503).end();
      return;
    }
    if (tag === "limited") {
      limited.push(performance.now());
      if (limited.length === 1) {
        res.writeHead(503).end();
        return;
      }
      if (limited.length === 2) await probe.promise;
    }
    res.writeHead(204).end();
  } catch (e) {
    failure = e;
    res.writeHead(400).end();
  }
});
async function waitFor(ok) {
  const start = performance.now();
  while (!(await ok())) {
    if (failure) throw failure;
    assert.ok(performance.now() - start < 20000, "receiver progress deadline");
    await sleep(20);
  }
  if (failure) throw failure;
}
const metrics = (api) => api({ op: "webhook_workspace", workers_only: true });
const queued = (api) =>
  waitFor(async () => (await api({ op: "stats" })).pending === 0);
const write = (api, id, tag) =>
  api({ op: "insert", table: "d.jobs", row: { id, tag } });
const register = (api, name) =>
  api({
    op: "save_hook",
    name,
    revision: 0,
    config: {
      table: "d.jobs",
      events: ["INSERT", "UPDATE"],
      fields: ["tag"],
      groups: [],
      template: { tag: "{{NEW.tag}}" },
      request: {
        url: "fixture",
        method: "POST",
        auth: "hmac",
        secret_ref: "fixture",
        headers: {},
        query: {},
        timeout_ms: 15000,
        max_attempts: 3,
        delay_s: 2,
        max_in_flight: 4,
        order: "key",
      },
    },
  });
async function setLimits(api, changes) {
  const before = await metrics(api);
  return api({
    op: "set_delivery_policy",
    limits: { ...before.queue.limits, ...changes },
    confirm: true,
  });
}
try {
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  await serveWebhookStore({ ...config, receiver }, async (api) => {
    for (const sql of [
      "create database d",
      "create table d.jobs (id int primary key, tag text)",
    ])
      await api({ op: "sql", sql });
    await register(api, "first");
    await write(api, 1, "old");
    await waitFor(() => events.length === 1);
    // The writer must complete before we release the receiver.
    await api({ op: "sql", sql: "update d.jobs set tag='new' where id=1" });
    await write(api, 2, "other");
    await waitFor(() => events.some((e) => e.tag === "other"));
    assert.deepEqual(
      events.map((e) => e.tag),
      ["old", "other"],
    );
    release.resolve();
    await queued(api);
    assert.deepEqual(
      events.map((e) => e.tag),
      ["old", "other", "old", "new"],
    );
    assert.equal(events[0].id, events[2].id);
    await register(api, "second");
    await setLimits(api, {
      hosts: { fixture: { rps: 5, burst: 1, failures: 1, cooldown_ms: 900 } },
    });
    const rows = [3, 4, 5].map((id) => ({ id, tag: "limited" }));
    await api({ op: "insert_many", table: "d.jobs", rows });
    const circuit = async () =>
      (await metrics(api)).workers.destinations.fixture;
    await waitFor(async () => (await circuit()).state === "open");
    await waitFor(() => limited.length === 2);
    assert.ok(limited[1] - limited[0] >= 850);
    await sleep(320);
    assert.equal((await circuit()).state, "probing");
    assert.equal(limited.length, 2);
    probe.resolve();
    await queued(api);
    assert.equal(limited.length, 7);
    assert.ok(
      limited.at(-1) - limited[2] >= 750,
      "the two hooks did not share the rate",
    );
    assert.equal(new Set(events.slice(4).map((e) => e.hook)).size, 2);
    assert.equal((await circuit()).state, "closed");
    assert.equal((await circuit()).opens, 1);
    assert.ok(sockets.size < events.length);
    assert.equal((await metrics(api)).workers.clients.built, 1);
    const before = await metrics(api);
    await setLimits(api, { max_pending: 1 });
    await api(
      { op: "insert", table: "d.jobs", row: { id: 6, tag: "rejected" } },
      "OUTBOX_FULL",
    );
    assert.equal((await api({ op: "stats" })).rows, 5);
    assert.equal(
      (await metrics(api)).queue.reserved_bytes,
      before.queue.reserved_bytes,
    );
    await setLimits(api, {
      max_pending: 2,
      max_records: before.queue.records + 1,
    });
    await api(
      { op: "insert", table: "d.jobs", row: { id: 6, tag: "rejected" } },
      "OUTBOX_FULL",
    );
    await api({
      op: "retain_history",
      max_audit: 20,
      max_receipts: 2,
      max_delivered: 2,
      max_dead_letters: 2,
      max_plans: 2,
      max_events: 2,
      max_terminal_bytes: 65536,
      accept_expiry: true,
      expire_dead_letters: true,
      expire_slow: true,
    });
    const trimmed = (await metrics(api)).queue;
    assert.equal(trimmed.records, 2);
    assert.ok(trimmed.reserved_bytes < before.queue.reserved_bytes);
    await write(api, 6, "after-trim");
    await queued(api);
    assert.ok(!events.some((e) => e.tag === "rejected"));
    assert.equal(events.filter((e) => e.tag === "after-trim").length, 2);
    // Test sends and dead-letter replays must respect the same byte budget.
    const workspace = await api({ op: "webhook_workspace" });
    const saved = workspace.hooks.find((h) => h.id === "first").hook;
    const sample = {
      name: "first",
      revision: saved.revision,
      config: saved.config,
      id: 6,
      event: "INSERT",
      sample: randomBytes(16).toString("hex"),
    };
    const preview = await api({ ...sample, op: "preview_hook" });
    const send = { ...sample, op: "test_hook", preview, confirm: true };
    const quota = workspace.queue.limits.max_bytes;
    await setLimits(api, { max_bytes: 4096 });
    await api(send, "OUTBOX_FULL");
    await setLimits(api, { max_bytes: quota });
    await api(send);
    await queued(api);
    const replay = {
      op: "replay_hook",
      delivery: preview.delivery,
      confirm: true,
      replays: 0,
    };
    await setLimits(api, { max_bytes: 4096 });
    await api(replay, "OUTBOX_FULL");
    const dead = await api({ op: "delivery_history", status: "dead_letter" });
    assert.equal(dead.records.length, 1);
    assert.equal((await api({ op: "monitor" })).deliveries.dead_letters, 1);
    assert.equal(dead.records[0].id, preview.delivery);
    assert.equal(dead.records[0].code, 422);
    await setLimits(api, { max_bytes: quota });
    await api(replay);
    await queued(api);
    assert.equal(events.filter((e) => e.id === preview.delivery).length, 2);
    await api({ op: "checkpoint" });
  });
  await serveWebhookStore(config, async (api) => {
    const { queue, workers } = await metrics(api);
    assert.equal(queue.pending, 0);
    assert.equal(queue.records, 2);
    assert.equal((await api({ op: "monitor" })).deliveries.dead_letters, 0);
    assert.equal(queue.limits.hosts.fixture.rps, 5);
    assert.equal(workers.requests, 0);
  });
  console.log(
    "Verified concurrent writer, ordered retry, shared rate, single probe, connection reuse, atomic backpressure, retention and replay quotas.",
  );
} finally {
  release.resolve();
  probe.resolve();
  receiver.close();
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-flow-"))
  )
    rmSync(root, { recursive: true, force: true });
}

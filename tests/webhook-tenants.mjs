// Signed loopback delivery, revocation during a request and recovery.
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
  root = mkdtempSync(join(base, "pulse-binding-")),
  dir = join(root, "store");
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const config = { exe, dir, env, key, pw, workers: 4, limit: 4 };

const table = "shop.orders",
  binding = { principal: "north_export", tenant: "north" };
const release = Promise.withResolvers(),
  messages = [];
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

    const payload = JSON.parse(bytes);
    for (const row of [payload.current, payload.previous]) {
      if (row) assert.deepEqual(Object.keys(row).sort(), ["id", "status"]);
    }
    assert.equal(payload.key, 2);
    assert.ok(!bytes.toString().includes("private"));
    assert.ok(!("tenant" in payload));
    messages.push({ id, bytes, payload });
    if (messages.length === 1) {
      await release.promise;
      res.writeHead(503).end();
      return;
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

const serve = (approval, run) =>
  serveWebhookStore(
    {
      ...config,
      receiver,
      env: { ...env, PULSE_FIXTURE_BINDING: JSON.stringify(approval) },
    },
    run,
  );
const allow = (read) => ({
  op: "set_columns",
  user: binding.principal,
  table,
  read,
  write: [],
});
const history = (api) => api({ op: "delivery_history" });
const drain = (api) =>
  waitFor(async () => (await api({ op: "stats" })).pending === 0);
const write = (api, id, org) =>
  api({
    op: "insert",
    table,
    row: { id, org, status: "created", notes: "private" },
  });
try {
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  await serve(binding, async (api) => {
    await api({ op: "sql", sql: "create database shop" });
    await api({
      op: "sql",
      sql: "create table shop.orders(id int primary key, org text not null, status text, notes text)",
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
    await api(allow(["id", "status"]));
    const request = {
      url: "fixture",
      method: "POST",
      auth: "hmac",
      secret_ref: "fixture",
      headers: {},
      query: {},
      timeout_ms: 15000,
      max_attempts: 3,
      delay_s: 1,
      order: "hook",
      binding,
    };
    const config = {
      table,
      events: ["INSERT", "UPDATE", "DELETE"],
      fields: ["id", "status"],
      groups: [],
      template: null,
      request,
    };
    const name = "north_orders";
    const q = { op: "save_hook", name, revision: 0, config };
    const workspace = await api({ op: "webhook_workspace" });
    assert.deepEqual(workspace.fixture_binding, binding);
    assert.equal(workspace.protected_tables[table], "org");
    await api(
      { ...q, config: { ...config, request: { ...request, binding: null } } },
      "DENIED",
    );
    await api({ ...q, config: { ...config, fields: ["notes"] } }, "DENIED");
    const saved = await api(q);
    await write(api, 1, "south");
    await write(api, 2, "north");
    await waitFor(() => messages.length === 1);
    // Revocation cannot recall a request that crossed the send boundary.
    await api(allow(["id"]));
    release.resolve();
    await waitFor(async () => {
      const h = await history(api);
      return h.counts.suspended === 1 && h.records[0].attempts === 1;
    });
    await write(api, 3, "north");
    assert.equal((await history(api)).total, 1);
    await api({ op: "checkpoint" });
    assert.deepEqual(saved.config.request.binding, binding);
  });
  await serve({ ...binding, tenant: "south" }, async (api) => {
    await api(allow(["id", "status"]));
    await sleep(1200);
    assert.equal((await history(api)).counts.suspended, 1);
    assert.equal(messages.length, 1);
  });
  await serve(binding, async (api) => {
    await drain(api);
    assert.equal(messages.length, 2);
    assert.equal(messages[0].id, messages[1].id);
    assert.deepEqual(messages[0].bytes, messages[1].bytes);
    const hook = (await api({ op: "webhook_workspace" })).hooks[0].hook;
    const q = {
      op: "preview_hook",
      name: hook.name,
      revision: hook.revision,
      config: hook.config,
      event: "INSERT",
      sample: "sample_for_north_orders",
    };
    await api({ ...q, id: 1 }, "INVALID");
    const preview = await api(q);
    assert.equal(preview.key, 2);
    await api({ ...q, op: "test_hook", preview, confirm: true });
    await drain(api);
    for (const id of [1, 2]) {
      await api({ op: "update", table, id, row: { status: "paid" } });
      await api({ op: "delete", table, id });
    }
    await drain(api);
    assert.deepEqual(
      messages.map((x) => x.payload.operation),
      ["INSERT", "INSERT", "INSERT", "UPDATE", "DELETE"],
    );
    assert.equal(messages[2].payload.test, true);
    assert.deepEqual(messages[4].payload.previous, { id: 2, status: "paid" });
    assert.equal(messages[4].payload.current, null);
    assert.equal((await history(api)).counts.delivered, 4);
    await api({ op: "revoke_service_key", user: binding.principal });
    await api({ ...q, id: 3 }, "DENIED");
    await write(api, 4, "north");
    assert.equal((await history(api)).total, 4);
    assert.equal(
      (await api({ op: "webhook_workspace" })).hooks[0].authorized,
      false,
    );
  });
  if (failure) throw failure;
  console.log(
    "Tenant filter, preview, signed test, ordered insert/update/delete, held retry, reapproval and revocation passed.",
  );
} finally {
  release.resolve();
  receiver.closeAllConnections();
  receiver.close();
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-binding-"))
  )
    rmSync(root, { recursive: true, force: true });
}

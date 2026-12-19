// Kill a disposable server after remote acceptance, before local acknowledgment.
import { serveWebhookStore } from "./webhook-server.mjs";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { execFileSync, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const base = realpathSync(tmpdir()),
  root = mkdtempSync(join(base, "pulse-batch-crash-")),
  dir = join(root, "store");
const pw = randomBytes(32).toString("hex"),
  key = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const config = { exe, dir, env, key, pw, workers: 4, limit: 2 };
let original,
  stage = 0,
  late = 0,
  failure,
  rejectedAt;
const accepted = Promise.withResolvers();
// The receiver survives the server crash. Apply each delivery once even
// when a lost acknowledgment causes an otherwise identical request.
const applied = new Map();
function applyOnce(members) {
  for (const { deliveryId, body } of members) {
    assert.ok(deliveryId);
    if (!applied.has(deliveryId)) applied.set(deliveryId, body.order);
    else assert.equal(applied.get(deliveryId), body.order);
  }
}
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
    const members = JSON.parse(bytes).events;
    if (members.length === 1) {
      assert.equal(stage, 3, "later commit overtook a retry");
      assert.equal(members[0].body.order, 3);
      assert.notEqual(id, original.id);
      applyOnce(members);
      late++;
      res.writeHead(204).end();
      return;
    }
    assert.deepEqual(
      members.map((m) => m.body.order),
      [1, 2],
    );
    assert.equal(h["x-pulsedb-delivery-attempt"], stage === 2 ? "2" : "1");
    if (stage === 0) {
      applyOnce(members);
      original = { bytes, id };
      stage++;
      accepted.resolve();
      return; // Hold the response open until the caller kills this server.
    }
    assert.equal(id, original.id);
    assert.deepEqual(bytes, original.bytes);
    if (stage === 1) {
      rejectedAt = Date.now();
      stage++;
      res.writeHead(503, { "Retry-After": "3" }).end();
      return;
    }
    assert.equal(stage++, 2);
    // The host circuit enforces the full hint even when a persisted retry
    // deadline rounded down to whole Unix seconds would be ready earlier.
    assert.ok(Date.now() - rejectedAt >= 2950);
    applyOnce(members);
    assert.equal(applied.size, 2);
    res.writeHead(204).end();
  } catch (e) {
    failure = e;
    accepted.resolve();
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
  // Loading an invalid worker policy must fail before dispatch or server
  // readiness. Never include a test credential in diagnostic output.
  const profile = {
    url: "https://receiver.example.invalid/events",
    token_url: "https://issuer.example.invalid/token",
    tables: ["d.orders"],
    methods: ["POST"],
    auth: "oauth2",
    secret_ref: "SAMPLE",
  };
  for (const [policy, reason] of [
    [{ PULSE_HOOK_WORKERS: "0" }, "worker limits"],
    [{ PULSE_HOOK_PER_HOST: "17" }, "worker limits"],
    [
      { PULSE_HOOK_ENDPOINTS: JSON.stringify([profile]) },
      "missing endpoint credential",
    ],
    [
      {
        PULSE_HOOK_ENDPOINTS: JSON.stringify([profile]),
        PULSE_HOOK_SECRET_SAMPLE: key,
      },
      "invalid OAuth credential object",
    ],
    [
      {
        PULSE_HOOK_ENDPOINTS: JSON.stringify([
          { ...profile, auth: "mtls", token_url: "" },
        ]),
        PULSE_HOOK_SECRET_SAMPLE: key,
      },
      "invalid mTLS identity",
    ],
  ]) {
    const child = spawnSync(exe, ["serve", dir], {
      env: { ...env, ...policy },
      windowsHide: true,
      encoding: "utf8",
      timeout: 15000,
    });
    assert.ifError(child.error);
    assert.ok(child.status > 0 && child.stderr.includes(reason), reason);
    assert.ok(!child.stdout && !child.stderr.includes(key));
  }
  await serveWebhookStore({ ...config, receiver, crash: true }, async (api) => {
    for (const sql of [
      "create database d",
      "create table d.orders (id int primary key)",
    ])
      await api({ op: "sql", sql });
    await api({
      op: "save_hook",
      name: "orders",
      revision: 0,
      config: {
        table: "d.orders",
        fields: ["id"],
        groups: [],
        events: ["INSERT"],
        template: { order: "{{NEW.id}}" },
        request: {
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
          max_in_flight: 2,
          batch: { max_events: 5, max_bytes: 16384, flush_ms: 300 },
        },
      },
    });
    await api({
      op: "insert_many",
      table: "d.orders",
      rows: [{ id: 1 }, { id: 2 }],
    });
    await Promise.race([accepted.promise, sleep(10000, null, { ref: false })]);
    if (failure) throw failure;
    assert.equal(stage, 1);
    assert.equal((await api({ op: "stats" })).pending, 2);
  });
  await serveWebhookStore(config, async (api) => {
    await api({ op: "insert", table: "d.orders", row: { id: 3 } });
    assert.equal((await api({ op: "stats" })).pending, 3);
  });
  await serveWebhookStore({ ...config, receiver }, async (api) => {
    const start = Date.now();
    while ((await api({ op: "stats" })).pending) {
      if (failure) throw failure;
      assert.ok(Date.now() - start < 20000);
      await sleep(50);
    }
    if (failure) throw failure;
    const history = await api({ op: "delivery_history" });
    assert.equal(history.counts.delivered, 3);
    const recovered = history.records.filter((d) => d.batch.id === original.id);
    assert.equal(recovered.length, 2);
    for (const item of recovered) {
      assert.deepEqual(
        item.history.map((step) => step.code),
        [503, 204],
      );
      assert.equal(item.history[0].retry_after, 3);
    }
    assert.equal(stage, 3);
    assert.equal(late, 1);
    assert.deepEqual([...applied.values()], [1, 2, 3]);
  });
  console.log(
    "Ordered partial batch preserved after lost acknowledgment and 503 retry. Receiver applied each member once.",
  );
} finally {
  receiver.close();
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-batch-crash-"))
  )
    rmSync(root, { recursive: true, force: true });
}

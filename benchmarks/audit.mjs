// Concurrent protected reads through independent HTTP sessions, Node 22.
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const mode = process.argv[3] || "grouped";
assert.ok(["serial", "grouped"].includes(mode));
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomBytes(32).toString("hex");
const base = realpathSync(tmpdir());
const root = mkdtempSync(join(base, "pulse-audit-"));
const table = "shop.items",
  user = "shopper";
const round = (n) => Number(n.toFixed(3));
async function client(http) {
  let bearer;
  async function send(body, expected) {
    const res = await fetch("http://" + http + (bearer ? "/api" : "/login"), {
      method: "POST",
      body: JSON.stringify(body),
      redirect: "error",
      signal: AbortSignal.timeout(30000),
      headers: {
        "Content-Type": "application/json",
        ...(bearer ? { Authorization: "Bearer " + bearer } : {}),
      },
    });
    assert.equal(res.status, 200);
    const v = await res.json();
    if (expected) {
      assert.equal(v.error, expected);
      return;
    }
    assert.ok(!v.error, v.error);
    return bearer ? v.ok : v.token;
  }
  bearer = await send({ user, password: pw });
  assert.ok(bearer);
  return send;
}

async function trial(run) {
  const dir = join(root, String(run)),
    opt = { exe, dir, env, pw, workers: 1, limit: 1 };
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  const metrics = { run, mode, loads: [] };
  const get = { op: "get", table, id: 1, select: ["id", "val"] };
  let expected = 0;
  await serveWebhookStore(opt, async (api, http) => {
    for (const sql of [
      "create database shop",
      "create table shop.items(id int primary key, org text not null, val int)",
    ])
      await api({ op: "sql", sql });
    await api({ op: "user", user, password: pw });
    await api({ op: "protect_table", table, column: "org" });
    await api({ op: "set_tenant", user, tenant: "north" });
    await api({ op: "grant", user, scope: table, level: "r" });
    await api({
      op: "insert_many",
      table,
      rows: [
        { id: 1, org: "north", val: 42 },
        { id: 2, org: "south", val: 7 },
      ],
    });
    const clients = [];
    for (let i = 0; i < 32; i++) clients.push(await client(http));
    assert.equal(await clients[0]({ ...get, id: 2 }), null);
    expected++;
    for (const concurrency of [1, 4, 16, 32]) {
      const readers = clients.slice(0, concurrency);
      const n = 192;
      await Promise.all(
        readers.map(async (send) =>
          assert.deepEqual(await send(get), { id: 1, val: 42 }),
        ),
      );
      expected += concurrency;
      const before = (await api({ op: "write_stats" })).writes;
      assert.equal(before.audit_frames === undefined, mode === "serial");
      const stats = await api({ op: "stats" });
      const times = [];
      const t = performance.now();
      await Promise.all(
        readers.map(async (send) => {
          for (let i = 0; i < n / concurrency; i++) {
            const start = performance.now();
            const value = await send(get);
            times.push(performance.now() - start);
            assert.deepEqual(value, { id: 1, val: 42 });
          }
        }),
      );
      const ms = performance.now() - t;
      const end = await api({ op: "stats" });
      const after = (await api({ op: "write_stats" })).writes;
      assert.equal(end.seq - stats.seq, n);
      assert.equal(times.length, n);
      expected += n;
      times.sort((a, b) => a - b);
      const wal_bytes = end.wal_bytes - stats.wal_bytes;
      const syncs =
        mode === "serial" ? n : after.audit_groups - before.audit_groups;
      if (mode === "grouped") {
        assert.equal(after.audit_frames - before.audit_frames, n);
        assert.equal(after.flushes - before.flushes, syncs);
        assert.equal(after.audit_bytes - before.audit_bytes, wal_bytes);
      }
      metrics.loads.push({
        concurrency,
        requests: n,
        ms: round(ms),
        rps: round((n * 1000) / ms),
        p50_ms: round(times[Math.ceil(n * 0.5) - 1]),
        p95_ms: round(times[Math.ceil(n * 0.95) - 1]),
        wal_bytes,
        syncs,
      });
      if (concurrency === 4) await api({ op: "checkpoint" });
    }
  });
  await serveWebhookStore(opt, async (api) => {
    const ids = new Set();
    let before = Number.MAX_SAFE_INTEGER;
    for (;;) {
      const rows = await api({
        op: "audit",
        user,
        action: "get",
        outcome: "read",
        before,
      });
      if (!rows.length) break;
      for (const row of rows) {
        assert.equal(row.tenant, "north");
        assert.ok(row.seq < before);
        before = row.seq;
        ids.add(row.correlation_id);
      }
    }
    assert.equal(ids.size, expected);
    metrics.recovered = expected;
    if (mode === "grouped") {
      const policy = await api({
        op: "retain_audit",
        revision: 1,
        max_entries: 100,
        max_bytes: 8192,
        accept_expiry: true,
      });
      assert.ok(
        policy.bytes <= 8192 && policy.entries < 100 && policy.evicted > 0,
      );
      await api({ op: "checkpoint" });
      metrics.retained = policy.entries;
      metrics.audit_bytes = policy.bytes;
      metrics.evicted = policy.evicted;
    }
  });
  if (mode === "grouped")
    await serveWebhookStore(opt, async (api) => {
      const saved = (await api({ op: "history_stats" })).audit_storage;
      assert.equal(
        saved.entries + saved.evicted,
        metrics.evicted + metrics.retained + 1,
      );
      assert.ok(saved.bytes <= 8192);
      assert.equal(
        (await api({ op: "audit", action: "retain_audit" })).length,
        1,
      );
    });
  console.log(JSON.stringify(metrics));
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-audit-"))
  )
    rmSync(root, { recursive: true, force: true });
}

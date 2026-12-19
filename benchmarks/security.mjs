// Local release-server comparison. The previous binary supports plain mode.
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const mode = process.argv[3] || "tenant";
assert.ok(["plain", "tenant"].includes(mode));
const active = mode === "tenant";
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomBytes(32).toString("hex");
const base = realpathSync(tmpdir());
const root = mkdtempSync(join(base, "pulse-policy-"));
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
  const metrics = { run, mode };
  const count = {
    op: "sql",
    sql:
      "select count(*) as n from shop.items where tag=0" +
      (active ? "" : " and org='org0'"),
  };
  const get = { op: "get", table, id: 0, select: ["id", "val"] };
  await serveWebhookStore(opt, async (api, http) => {
    for (const sql of [
      "create database shop",
      "create table shop.items(id int primary key, org text not null, tag int, val int, hidden text)",
      "create index by_tag on shop.items(tag)",
    ])
      await api({ op: "sql", sql });
    await api({ op: "user", user, password: pw });
    if (active) {
      await api({ op: "protect_table", table, column: "org" });
      await api({ op: "set_tenant", user, tenant: "org0" });
      await api({
        op: "set_columns",
        user,
        table,
        read: ["id", "tag", "val"],
        write: ["val"],
      });
    }
    await api({ op: "grant", user, scope: table, level: "rw" });
    for (let i = 0; i < 2048; i += 512) {
      await api({
        op: "insert_many",
        table,
        rows: Array.from({ length: 512 }, (_, j) => ({
          id: i + j,
          org: "org" + (j % 4),
          tag: Math.floor(j / 4) % 32,
          val: 0,
          hidden: "synthetic",
        })),
      });
    }
    await api({ op: "checkpoint" });
    const call = await client(http);
    if (active) {
      assert.equal(await call({ ...get, id: 1 }), null);
      await call({ ...get, select: ["hidden"] }, "DENIED");
      await call({ op: "update", table, id: 1, row: { val: -1 } }, "DENIED");
    }
    const before = (await api({ op: "stats" })).wal_bytes;
    for (const kind of ["get", "count", "update"]) {
      const latencies = [];
      for (let i = 1; i <= 56; i++) {
        const q =
          kind === "get"
            ? get
            : kind === "count"
              ? count
              : { op: "update", table, id: 0, row: { val: i } };
        const start = performance.now();
        const value = await call(q);
        const ms = performance.now() - start;
        if (kind === "get") assert.deepEqual(value, { id: 0, val: 0 });
        if (kind === "count") assert.deepEqual(value, [{ n: 16 }]);
        if (kind === "update") assert.equal(value.id, 0);
        if (i > 8) latencies.push(ms);
      }
      const elapsed = latencies.reduce((s, n) => s + n, 0);
      latencies.sort((a, b) => a - b);
      metrics[kind] = {
        requests: 48,
        ms: round(elapsed),
        p50_ms: round(latencies[23]),
        p95_ms: round(latencies[45]),
      };
    }
    metrics.wal_bytes = (await api({ op: "stats" })).wal_bytes - before;
  });
  await serveWebhookStore(opt, async (api, http) => {
    const call = await client(http);
    assert.deepEqual(await call(get), { id: 0, val: 56 });
    assert.deepEqual(await call(count), [{ n: 16 }]);
    assert.equal((await api({ ...get, id: 1 })).val, 0);
    if (active) {
      assert.equal(await call({ ...get, id: 1 }), null);
      assert.equal(
        (
          await api({
            op: "audit",
            user,
            action: "update",
            outcome: "committed",
          })
        ).length,
        56,
      );
      assert.equal(
        (await api({ op: "audit", user, outcome: "denied" })).length,
        2,
      );
      assert.equal(
        (await api({ op: "audit", user, action: "select", outcome: "read" }))
          .length,
        57,
      );
      const events = await call({ op: "changes", table });
      assert.equal(events.length, 568);
      assert.ok(events.every((e) => e.key % 4 === 0));
    }
  });
  console.log(JSON.stringify({ ...metrics, recovered: true }));
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-policy-"))
  )
    rmSync(root, { recursive: true, force: true });
}

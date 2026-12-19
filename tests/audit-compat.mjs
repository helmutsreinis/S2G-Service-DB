// Check a pre-budget reader against both stages of the format upgrade.
import { serveWebhookStore } from "./webhook-server.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";
const old = resolve(process.argv[2]);
const exe = resolve(process.argv[3]);
assert.notEqual(old, exe);
const parent = realpathSync(tmpdir());
const root = mkdtempSync(join(parent, "pulse-audit-upgrade-"));
const dir = join(root, "source"),
  copy = join(root, "backup"),
  restored = join(root, "restored");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomBytes(32).toString("hex");
const options = {
  windowsHide: true,
  env: { ...env, PULSE_PASSWORD: pw },
  encoding: "utf8",
};
const check = (bin, path) =>
  JSON.parse(execFileSync(bin, ["check", path], options));
const reject = (path, reason) => {
  const child = spawnSync(old, ["check", path], options);
  assert.equal(child.status, 1);
  assert.match(child.stderr, reason);
};
const table = "shop.records";

try {
  execFileSync(old, ["init", dir], options);
  const opts = { exe, dir, env, pw, workers: 1, limit: 1 };
  await serveWebhookStore({ ...opts, exe: old }, async (api) => {
    await api({ op: "sql", sql: "create database shop" });
    await api({
      op: "sql",
      sql: "create table shop.records(id int primary key, org text not null)",
    });
    await api({ op: "protect_table", table, column: "org" });
    for (let id = 0; id < 24; id++)
      await api({ op: "insert", table, row: { id, org: "north" } });
    await api({ op: "checkpoint" });
  });
  assert.equal(check(old, dir).rows, 24);
  await serveWebhookStore(opts, async (api) => {
    const report = (await api({ op: "history_stats" })).audit_storage;
    assert.equal(report.limits, null);
    assert.ok(report.entries > 24);
    assert.equal(
      report.bytes,
      Buffer.byteLength(JSON.stringify(await api({ op: "audit" }))),
    );
    await api({ op: "checkpoint" });
  });
  assert.equal(check(old, dir).rows, 24);
  // A separate PC09 copy must upgrade for the tenant route alone, even
  // with no audit budget. No writes or test sends target the reserved URL.
  const scoped = join(root, "scoped");
  execFileSync(exe, ["backup", dir, scoped], options);
  const binding = { principal: "north_export", tenant: "north" };
  const route = {
    url: "https://hooks.example.invalid/north",
    binding,
    auth: "hmac",
    secret_ref: "NORTH",
  };
  const isolated = {
    ...opts,
    dir: scoped,
    env: {
      ...env,
      PULSE_HOOK_SECRET_NORTH: randomBytes(32).toString("hex"),
      PULSE_HOOK_ENDPOINTS: JSON.stringify([
        { ...route, methods: ["POST"], tables: [table] },
      ]),
    },
  };
  await serveWebhookStore(isolated, async (api) => {
    await api({
      op: "issue_service_key",
      table,
      user: binding.principal,
      level: "r",
      tenant: "north",
      expires: Math.floor(Date.now() / 1000) + 3600,
    });
    await api({
      op: "save_hook",
      name: "orders",
      revision: 0,
      config: {
        table,
        fields: ["id"],
        events: ["INSERT"],
        groups: [],
        template: null,
        request: {
          ...route,
          method: "POST",
          headers: {},
          query: {},
          timeout_ms: 5000,
          max_attempts: 1,
          delay_s: 1,
        },
      },
    });
    assert.equal((await api({ op: "stats" })).pending, 0);
  });
  reject(scoped, /unknown variant.*TenantHook/);
  await serveWebhookStore(isolated, async (api) => {
    assert.equal(
      (await api({ op: "history_stats" })).audit_storage.limits,
      null,
    );
    assert.deepEqual(
      (await api({ op: "webhook_workspace" })).hooks[0].hook.config.request
        .binding,
      binding,
    );
    await api({ op: "drop_hook", name: "orders", revision: 1, confirm: true });
    await api({ op: "checkpoint" });
  });
  reject(scoped, /invalid manifest/);
  assert.equal(check(exe, scoped).rows, 24);
  await serveWebhookStore(opts, async (api) => {
    const report = await api({
      op: "retain_audit",
      revision: 0,
      accept_expiry: true,
      max_bytes: 4096,
      max_entries: 6,
    });
    assert.equal(report.entries, 6);
    assert.ok(report.evicted > 18);
  });
  reject(dir, /unknown variant.*AuditLimits/);
  await serveWebhookStore(opts, async (api) => {
    for (let i = 0; i < 4; i++) {
      await api({ op: "get", table, id: i });
      await api({ op: "checkpoint" });
    }
    await api({ op: "reclaim", apply: true, blobs: true });
  });
  execFileSync(exe, ["backup", dir, copy], options);
  execFileSync(exe, ["restore", copy, restored], options);
  for (const path of [dir, copy, restored]) {
    reject(path, /invalid manifest/);
    assert.equal(check(exe, path).rows, 24);
    await serveWebhookStore({ ...opts, dir: path }, async (api) => {
      const report = (await api({ op: "history_stats" })).audit_storage;
      assert.equal(report.entries, 6);
      assert.equal(report.limits.revision, 1);
      assert.equal(
        report.bytes,
        Buffer.byteLength(JSON.stringify(await api({ op: "audit" }))),
      );
    });
  }
  console.log(
    "Prior PC09 reader accepted unchanged stores and refused AuditLimits, TenantHook and PC10. Recovery, reclamation and restore passed.",
  );
} finally {
  if (
    dirname(realpathSync(root)) === parent &&
    root.startsWith(join(parent, "pulse-audit-upgrade-"))
  )
    rmSync(root, { recursive: true, force: true });
}

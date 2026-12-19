// Run an upgrade on an expendable store with a PC11-era binary.
import { serveWebhookStore } from "./webhook-server.mjs";
import { spawnSync, execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join, resolve, dirname } from "node:path";
import { mkdirSync, realpathSync, mkdtempSync, rmSync } from "node:fs";
const old = resolve(process.argv[2]),
  exe = resolve(process.argv[3]);
assert.notEqual(old, exe);
const parent = realpathSync(tmpdir()),
  root = mkdtempSync(join(parent, "pulse-migration-"));
const dir = join(root, "db"),
  sink = join(root, "archive");
const pw = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const opts = {
  windowsHide: true,
  env: { ...env, PULSE_PASSWORD: pw },
  encoding: "utf8",
};
const cfg = {
  dir,
  env: { ...env, PULSE_AUDIT_EXPORT_DIR: sink },
  pw,
  workers: 1,
  limit: 1,
  drain: true,
};
const m = {
  op: "migrate",
  version: 1,
  name: "pickup",
  statements: [
    "alter table shop.t add column pickup int not null default 2",
    "create index ix on shop.t(pickup)",
  ],
};
const reject = (reason) => {
  const result = spawnSync(old, ["check", dir], opts);
  assert.equal(result.status, 1);
  assert.match(result.stderr, reason);
};
try {
  mkdirSync(sink);
  execFileSync(old, ["init", dir], opts);
  await serveWebhookStore({ ...cfg, exe: old }, async (api) => {
    await api({ op: "sql", sql: "create database shop" });
    await api({ op: "sql", sql: "create table shop.t(id int primary key)" });
    await api({ op: "insert", table: "shop.t", row: { id: 1 } });
    await api({ op: "checkpoint" });
  });
  assert.equal(JSON.parse(execFileSync(old, ["check", dir], opts)).rows, 1);
  await serveWebhookStore({ ...cfg, exe }, async (api) =>
    assert.equal((await api(m)).applied, true),
  );
  reject(/unknown variant.*Ddl/);
  await serveWebhookStore({ ...cfg, exe }, async (api) => {
    assert.equal((await api(m)).applied, false);
    assert.deepEqual(await api({ op: "get", table: "shop.t", id: 1 }), {
      id: 1,
      pickup: 2,
    });
    await api({ op: "checkpoint" });
    await api({ op: "reclaim", apply: true, blobs: true });
  });
  reject(/invalid manifest/);
  const copy = join(root, "backup");
  execFileSync(exe, ["backup", dir, copy], opts);
  assert.equal(JSON.parse(execFileSync(exe, ["check", copy], opts)).rows, 1);
  console.log(
    "Verified PC11 upgrade, WAL and PC12 gates, export, reclamation and backup",
  );
} finally {
  if (
    dirname(realpathSync(root)) === parent &&
    root.startsWith(join(parent, "pulse-migration-"))
  )
    rmSync(root, { recursive: true, force: true });
}

// Check a pre-policy reader against both stages of the format upgrade.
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
const root = mkdtempSync(join(parent, "pulse-policy-upgrade-"));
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
      sql: "create table shop.records(id int primary key, org text not null, details text)",
    });
    await api({
      op: "insert",
      table,
      row: { id: 1, org: "north", details: "a".repeat(40000) },
    });
    await api({ op: "checkpoint" });
  });
  assert.equal(check(old, dir).rows, 1);
  await serveWebhookStore(opts, async (api) => {
    await api({ op: "protect_table", table, column: "org" });
  });
  reject(dir, /unknown variant.*Policy/);
  assert.equal(check(exe, dir).rows, 1);
  await serveWebhookStore(opts, async (api) => {
    for (let id = 2; id <= 5; id++) {
      await api({
        op: "insert",
        table,
        row: { id, org: "south", details: "b".repeat(40000) },
      });
      await api({ op: "checkpoint" });
    }
    await api({ op: "reclaim", apply: true, blobs: true });
    assert.equal((await api({ op: "security_policy" })).tables[table], "org");
  });
  execFileSync(exe, ["backup", dir, copy], options);
  execFileSync(exe, ["restore", copy, restored], options);
  for (const path of [dir, copy, restored]) {
    reject(path, /invalid manifest/);
    assert.equal(check(exe, path).rows, 5);
    await serveWebhookStore({ ...opts, dir: path }, async (api) => {
      assert.equal((await api({ op: "security_policy" })).tables[table], "org");
      assert.equal(
        (await api({ op: "get", table, id: 1 })).details,
        "a".repeat(40000),
      );
    });
  }
  console.log(
    "Prior reader rejected policy WAL and PC09. Recovery, reclamation, backup and restore passed.",
  );
} finally {
  if (
    dirname(realpathSync(root)) === parent &&
    root.startsWith(join(parent, "pulse-policy-upgrade-"))
  )
    rmSync(root, { recursive: true, force: true });
}

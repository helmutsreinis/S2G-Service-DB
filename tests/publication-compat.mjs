// Optional upgrade/rollback check for two compatible release servers, Node 22.
import { serveWebhookStore } from "./webhook-server.mjs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";
assert.equal(process.argv.length, 4, "Pass the older and newer server paths");
const [previous, current] = process.argv.slice(2).map((p) => resolve(p));
const pw = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const base = realpathSync(tmpdir()),
  root = mkdtempSync(join(base, "pulse-compat-"));
const dir = join(root, "store ē"),
  backup = join(root, "backup"),
  restore = join(root, "restored");
const run = (exe, ...args) =>
  execFileSync(exe, args, {
    env: { ...env, PULSE_USER: "admin", PULSE_PASSWORD: pw },
    windowsHide: true,
    encoding: "utf8",
  });
const serve = (exe, path, fn) =>
  serveWebhookStore({ exe, dir: path, env, pw, workers: 1, limit: 1 }, fn);
const payload = (id) => ({
  id,
  label: "entry" + id,
  body: "test " + id + " " + "x".repeat(40960),
});
async function check(api, n) {
  assert.equal((await api({ op: "stats" })).rows, n);
  for (let id = 1; id <= n; id++) {
    const found = await api({
      op: "sql",
      sql: "select id,label,body from d.entries where label='entry" + id + "'",
    });
    assert.deepEqual(found, [payload(id)]);
  }
}
async function write(api, id) {
  await api({ op: "insert", table: "d.entries", row: payload(id) });
}
try {
  run(previous, "init", dir);
  await serve(previous, dir, async (api) => {
    for (const sql of [
      "create database d",
      "create table d.entries (id int primary key, label text unique, body text)",
    ])
      await api({ op: "sql", sql });
    await write(api, 1);
    await api({ op: "checkpoint" });
    await write(api, 2);
  });
  await serve(current, dir, async (api) => {
    await check(api, 2);
    await api({ op: "checkpoint" });
    // Cross the seven-generation incremental limit so both retained roots
    // can release their dependencies on the first checkpoint.
    for (let id = 3; id <= 11; id++) {
      await write(api, id);
      await api({ op: "checkpoint" });
    }
    const cleanup = await api({ op: "reclaim", apply: true, blobs: true });
    assert.ok(
      cleanup.retiring > 0 && cleanup.removed_bytes > 0,
      JSON.stringify(cleanup),
    );
    assert.ok(cleanup.io.directory_barriers >= 2);
    await write(api, 12);
  });
  await serve(previous, dir, async (api) => check(api, 12));
  run(current, "backup", dir, backup);
  run(current, "restore", backup, restore);
  for (const path of [dir, backup, restore]) {
    for (const exe of [previous, current])
      assert.equal(JSON.parse(run(exe, "check", path)).rows, 12);
  }
  await serve(current, restore, async (api) => check(api, 12));
  console.log(
    "Both readers verified checkpoint, continuation, external values, backup and restore after retirement.",
  );
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-compat-"))
  )
    rmSync(root, { recursive: true, force: true });
}

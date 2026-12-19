// Check recovery with an unavailable archive, both format gates and restart.
import { serveWebhookStore } from "./webhook-server.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
const old = resolve(process.argv[2]),
  exe = resolve(process.argv[3]);
assert.notEqual(old, exe);
const parent = realpathSync(tmpdir());
const root = mkdtempSync(join(parent, "pulse-rotation-"));
const dir = join(root, "store"),
  archive = join(root, "archive"),
  offline = join(root, "offline");
const pw = randomBytes(32).toString("hex");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const opts = {
  windowsHide: true,
  env: { ...env, PULSE_PASSWORD: pw },
  encoding: "utf8",
  timeout: 20000,
};
const command = (bin, ...args) => execFileSync(bin, args, opts);
const refuse = (bin, args, reason, extra = {}) => {
  const child = spawnSync(bin, args, {
    ...opts,
    env: { ...env, ...extra, PULSE_PASSWORD: pw },
  });
  assert.equal(child.status, 1);
  assert.match(child.stderr, reason);
};
async function waitFor(api, condition) {
  for (let i = 0; i < 200; i++) {
    const report = await api({ op: "write_stats" });
    if (condition(report)) return report;
    await delay(50);
  }
  assert.fail("maintenance timeout");
}
try {
  mkdirSync(archive);
  command(old, "init", dir);
  command(old, "checkpoint", dir);
  const serve = ["serve", dir];
  refuse(exe, serve, /PULSE_AUTO_RECLAIM/, { PULSE_AUTO_RECLAIM: "yes" });
  refuse(exe, serve, /invalid automatic/, {
    PULSE_AUTO_CHECKPOINT_BYTES: "4095",
  });
  refuse(exe, serve, /outside the database/, { PULSE_AUDIT_EXPORT_DIR: dir });
  const base = {
    exe,
    dir,
    env: { ...env, PULSE_AUDIT_EXPORT_DIR: archive },
    pw,
    workers: 1,
    limit: 1,
  };
  const table = "shop.records";
  await serveWebhookStore({ ...base, crash: true }, async (api) => {
    await api({ op: "sql", sql: "create database shop" });
    await api({
      op: "sql",
      sql: "create table shop.records(id int primary key, org text not null, data text)",
    });
    await api({ op: "protect_table", table, column: "org" });
    await waitFor(api, (r) => r.audit_export.pending === 0);
    renameSync(archive, offline);
    for (let id = 0; id < 8; id++)
      await api({
        op: "insert",
        table,
        row: { id, org: "north", data: "redacted payload" },
      });
    const status = await waitFor(
      api,
      (r) => r.audit_export.worker.failures > 0,
    );
    assert.equal(status.audit_export.pending, 8);
    assert.ok(!JSON.stringify(status).includes(offline));
  });
  renameSync(offline, archive);
  refuse(old, ["check", dir], /unknown variant.*EnableExport/);
  refuse(exe, serve, /PULSE_AUDIT_EXPORT_DIR required/);
  refuse(exe, serve, /stored limit/, {
    ...base.env,
    PULSE_AUDIT_EXPORT_BYTES: "8192",
  });
  let through;
  await serveWebhookStore(
    {
      ...base,
      drain: true,
      env: {
        ...base.env,
        PULSE_AUTO_CHECKPOINT_BYTES: "4096",
        PULSE_AUTO_RECLAIM: "blobs",
        PULSE_AUTO_RECLAIM_MIB_PER_SEC: "128",
      },
    },
    async (api) => {
      for (let id = 8; id < 12; id++) {
        const before = (await api({ op: "write_stats" })).automatic.rotations;
        await api({
          op: "insert",
          table,
          row: { id, org: "north", data: "x".repeat(8192) },
        });
        await waitFor(api, (r) => r.automatic.rotations > before);
      }
      const report = await waitFor(
        api,
        (r) =>
          r.audit_export.pending === 0 &&
          r.automatic.retired >= 3 &&
          !r.automatic.cleanup_pending,
      );
      assert.ok(report.automatic.removed_bytes > 0);
      through = report.audit_export.through;
      assert.equal(
        (await api({ op: "get", table, id: 0 })).data,
        "redacted payload",
      );
    },
  );
  refuse(old, ["check", dir], /invalid manifest/);
  assert.equal(JSON.parse(command(exe, "check", dir)).rows, 12);
  assert.equal(readdirSync(dir).filter((f) => f.endsWith(".active")).length, 2);
  const lines = readdirSync(archive)
    .filter((f) => f.endsWith(".jsonl"))
    .sort()
    .flatMap((f) => {
      const text = readFileSync(join(archive, f), "utf8");
      assert.ok(!text.includes(pw) && !text.includes("redacted payload"));
      return text
        .trimEnd()
        .split("\n")
        .map((line) => JSON.parse(line));
    });
  assert.equal(lines.length, through + 1);
  for (const [i, row] of lines.entries()) {
    assert.equal(row.position, i + 1);
    assert.equal(row.stream, lines[0].stream);
  }
  assert.equal(lines.filter((r) => r.record.action === "insert").length, 12);
  assert.equal(lines.at(-1).record.action, "get");
  const report = JSON.parse(command(exe, "export-audit", dir, archive));
  assert.equal(report.records, lines.length);
  assert.ok(report.file.startsWith("snapshot-"));
  const retained = readFileSync(join(archive, report.file), "utf8")
    .trimEnd()
    .split("\n")
    .map((l) => JSON.parse(l).record);
  assert.deepEqual(
    retained,
    lines.map((l) => l.record),
  );
  // A large transaction shares one sequence. Keep every pending event
  // even when the local audit suffix cannot hold one export batch.
  const large = join(root, "large"),
    held = join(root, "held"),
    sink = join(root, "sink");
  mkdirSync(sink);
  command(exe, "init", large);
  await serveWebhookStore(
    {
      ...base,
      dir: large,
      drain: true,
      env: {
        ...env,
        PULSE_AUDIT_EXPORT_DIR: sink,
        PULSE_AUTO_CHECKPOINT_SECS: "1",
      },
    },
    async (api) => {
      await api({ op: "sql", sql: "create database shop" });
      await api({ op: "sql", sql: "create collection shop.records" });
      await api({
        op: "user",
        user: "reader",
        password: randomBytes(32).toString("hex"),
      });
      await api({
        op: "retain_audit",
        revision: 1,
        max_entries: 2,
        max_bytes: 4096,
        accept_expiry: true,
      });
      const initial = await waitFor(api, (r) => r.audit_export.pending === 0);
      renameSync(sink, held);
      await api({ op: "begin" });
      for (let i = 0; i < 513; i++)
        await api({ op: "grant", user: "reader", scope: table, level: "r" });
      const { seq } = await api({ op: "commit" });
      const before = await waitFor(
        api,
        (r) => r.automatic.cut >= seq && r.audit_export.worker.failures > 0,
      );
      assert.equal(before.automatic.wal_bytes, 0);
      assert.equal(before.audit_export.pending, 513);
      assert.equal((await api({ op: "audit" })).length, 2);
      renameSync(held, sink);
      const after = await waitFor(api, (r) => r.audit_export.pending === 0);
      assert.equal(
        after.audit_export.through,
        initial.audit_export.through + 513,
      );
      assert.equal(
        after.audit_export.worker.batches,
        initial.audit_export.worker.batches + 3,
      );
      const batches = readdirSync(sink)
        .sort()
        .slice(-3)
        .map((f) =>
          readFileSync(join(sink, f), "utf8")
            .trimEnd()
            .split("\n")
            .map((line) => JSON.parse(line)),
        );
      assert.deepEqual(
        batches.map((b) => b.length),
        [256, 256, 1],
      );
      batches.flat().forEach((line, i) => {
        assert.equal(line.position, initial.audit_export.through + 1 + i);
        assert.equal(line.record.seq, seq);
      });
    },
  );
  assert.equal(
    JSON.parse(command(exe, "export-audit", large, sink)).records,
    2,
  );
  console.log(
    "PC10 upgrade, archive interruption, PC11, rotation, cleanup, 513-record catch-up and drained export passed",
  );
} finally {
  if (
    dirname(realpathSync(root)) === parent &&
    root.startsWith(join(parent, "pulse-rotation-"))
  )
    rmSync(root, { recursive: true, force: true });
}

// Equal committed work. Measure foreground latency independently of the
// checkpoint boundary between bursts. Use one fresh store per run.
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const mode = process.argv[3] || "archive";
assert.ok(["manual", "rotate", "reclaim", "archive"].includes(mode));
const cleanup = ["reclaim", "archive"].includes(mode);
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomBytes(32).toString("hex");
const options = {
  windowsHide: true,
  env: { ...env, PULSE_PASSWORD: pw },
  encoding: "utf8",
};
const parent = realpathSync(tmpdir());
const root = mkdtempSync(join(parent, "pulse-rotation-load-"));
const table = "shop.items",
  waves = 11,
  batches = 32,
  perBatch = 12;
const round = (n) => Number(n.toFixed(3));
const bytes = (path) =>
  readdirSync(path).reduce(
    (total, f) => total + statSync(join(path, f)).size,
    0,
  );

async function waitFor(api, ready) {
  for (let i = 0; i < 2000; i++) {
    const report = await api({ op: "write_stats" });
    if (ready(report)) return report;
    await delay(10);
  }
  assert.fail("worker did not catch up");
}

async function trial(run) {
  const dir = join(root, "store" + run),
    archive = join(root, "archive" + run);
  mkdirSync(archive);
  execFileSync(exe, ["init", dir], options);
  const vars = { ...env };
  if (mode !== "manual") vars.PULSE_AUTO_CHECKPOINT_BYTES = String(320 * 1024);
  if (cleanup) vars.PULSE_AUTO_RECLAIM = "generations";
  if (mode === "archive") vars.PULSE_AUDIT_EXPORT_DIR = archive;
  const config = { exe, dir, env: vars, pw, workers: 1, limit: 1, drain: true };
  const result = {
    run,
    mode,
    platform: process.platform,
    waves,
    batches,
    perBatch,
  };
  const latencies = [];
  await serveWebhookStore(config, async (api) => {
    await api({ op: "sql", sql: "create database shop" });
    await api({
      op: "sql",
      sql: "create table shop.items(id int primary key, org text not null, data text)",
    });
    await api({ op: "protect_table", table, column: "org" });
    const payload = "x".repeat(1024);
    let id = 0;
    const began = performance.now();
    for (let wave = 1; wave <= waves; wave++) {
      for (let j = 0; j < batches; j++) {
        const rows = Array.from({ length: perBatch }, () => ({
          id: ++id,
          org: "north",
          data: payload,
        }));
        const t = performance.now();
        await api({ op: "insert_many", table, rows });
        latencies.push(performance.now() - t);
      }
      if (mode === "manual") await api({ op: "checkpoint" });
      else await waitFor(api, (r) => r.automatic.rotations >= wave);
    }
    const last = await waitFor(
      api,
      (r) =>
        (!cleanup ||
          (r.automatic.retired >= waves - 2 && !r.automatic.cleanup_pending)) &&
        (!r.audit_export || r.audit_export.pending === 0),
    );
    result.elapsedMs = round(performance.now() - began);
    result.rotations = mode === "manual" ? waves : last.automatic.rotations;
    result.retired = last.automatic?.retired ?? 0;
    result.removedBytes = last.automatic?.removed_bytes ?? 0;
    result.exported = last.audit_export?.through ?? 0;
    assert.equal(result.rotations, waves);
    assert.equal(result.retired, cleanup ? waves - 2 : 0);
    if (cleanup) assert.ok(result.removedBytes > 0);
    assert.equal(last.halted, false);
    assert.equal(last.automatic?.rotation.errors ?? 0, 0);
    assert.equal(last.automatic?.reclamation.errors ?? 0, 0);
    assert.equal(last.audit_export?.worker.failures ?? 0, 0);
    result.foregroundMs = round(latencies.reduce((s, n) => s + n, 0));
    result.rowsPerActiveSecond = Math.round((1000 * id) / result.foregroundMs);
    latencies.sort((a, b) => a - b);
    for (const p of [50, 95, 99])
      result["p" + p + "Ms"] = round(
        latencies[Math.ceil((p * latencies.length) / 100) - 1],
      );
  });
  assert.equal(
    readdirSync(dir).filter((file) => file.endsWith(".active")).length,
    cleanup ? 2 : waves,
  );
  result.storeBytes = bytes(dir);
  result.archiveBytes = bytes(archive);
  result.files = readdirSync(archive).length;
  if (mode === "archive") {
    const rows = readdirSync(archive)
      .sort()
      .flatMap((name) =>
        readFileSync(join(archive, name), "utf8")
          .trimEnd()
          .split("\n")
          .map((line) => JSON.parse(line)),
      );
    assert.equal(rows.length, result.exported);
    assert.equal(
      rows
        .filter((r) => r.record.action === "insert")
        .reduce((n, r) => n + r.record.rows, 0),
      waves * batches * perBatch,
    );
    assert.ok(
      rows.every((r, i) => r.position === i + 1 && r.stream === rows[0].stream),
    );
  }
  const check = performance.now();
  result.recovered = JSON.parse(
    execFileSync(exe, ["check", dir], options),
  ).rows;
  result.checkMs = round(performance.now() - check);
  assert.equal(result.recovered, waves * batches * perBatch);
  console.log(JSON.stringify(result));
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === parent &&
    root.startsWith(join(parent, "pulse-rotation-load-"))
  )
    rmSync(root, { recursive: true, force: true });
}

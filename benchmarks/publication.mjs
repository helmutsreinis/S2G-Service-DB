// Node 22. HTTP round trips to an isolated local release server.
import { serveWebhookStore } from "../tests/webhook-server.mjs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomBytes(32).toString("hex");
const base = realpathSync(tmpdir()),
  root = mkdtempSync(join(base, "pulse-publication-"));
const round = (n) => Number(n.toFixed(3));
function metrics(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  return {
    n: samples.length,
    ms: round(samples.reduce((a, b) => a + b, 0)),
    p50_ms: round(sorted[Math.ceil(sorted.length * 0.5) - 1]),
    p95_ms: round(sorted[Math.ceil(sorted.length * 0.95) - 1]),
  };
}
async function measure(arr, fn) {
  const start = performance.now();
  const result = await fn();
  arr.push(performance.now() - start);
  return result;
}
const row = (id) => ({
  id,
  label: "entry" + id,
  body: String(id).padStart(6, "0") + "a".repeat(40954),
});
async function trial(run) {
  const dir = join(root, String(run)),
    config = { exe, dir, env, pw, workers: 1, limit: 1 };
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  const blobs = [],
    checkpoints = [],
    scans = [],
    indexed = [];
  const count = async (api, n) => {
    const found = await api({
      op: "sql",
      sql: "select count(*) as n from d.items",
    });
    assert.deepEqual(found, [{ n }]);
  };
  let report;
  await serveWebhookStore(config, async (api) => {
    for (const sql of [
      "create database d",
      "create table d.items (id int primary key, label text unique, body text)",
    ])
      await api({ op: "sql", sql });
    const insert = (id) =>
      api({ op: "insert", table: "d.items", row: row(id) });
    for (let id = 1; id <= 4; id++) await insert(id);
    await api({ op: "checkpoint" });
    const before = await api({ op: "write_stats" });
    for (let id = 5; id <= 100; id++) {
      await measure(blobs, () => insert(id));
      if ((id - 4) % 8 === 0)
        await measure(checkpoints, () => api({ op: "checkpoint" }));
    }
    const after = await api({ op: "write_stats" });
    const barriers =
      after.blob_directory.barriers - before.blob_directory.barriers;
    assert.equal(barriers, 96);
    for (let i = 0; i < 32; i++) {
      await measure(scans, () => count(api, 100));
      const id = 1 + ((i * 31) % 100);
      const hit = await measure(indexed, () =>
        api({
          op: "sql",
          sql: "select id from d.items where label='entry" + id + "'",
        }),
      );
      assert.deepEqual(hit, [{ id }]);
    }
    report = {
      run,
      blob: metrics(blobs),
      checkpoint: metrics(checkpoints),
      count: metrics(scans),
      lookup: metrics(indexed),
      barriers,
      barrier_us: after.blob_directory.sync_us - before.blob_directory.sync_us,
    };
  });
  await serveWebhookStore(config, async (api) => {
    await count(api, 100);
    for (let id = 1; id <= 100; id++) {
      const result = await api({
        op: "sql",
        sql: "select id,label,body from d.items where id=" + id,
      });
      assert.deepEqual(result, [row(id)]);
    }
  });
  console.log(JSON.stringify({ ...report, verified: 100 }));
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-publication-"))
  )
    rmSync(root, { recursive: true, force: true });
}

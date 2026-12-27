// node saturation.mjs trial.log [trial.log ...]
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const all = new Map();
for (const file of process.argv.slice(2)) {
  const log = readFileSync(file, "utf8");
  const layout = log.match(/^keys (shared|distinct)\r?$/m)?.[1] ?? "distinct";
  const increment = /^node .* pulse increment\r?$/m.test(log);
  const size = log.match(/^scale (\d+) /m)?.[1];
  assert(size);
  for (const marker of [
    "pinned TLS",
    "TLSv1.3",
    "verified regions 8192",
    "after sessions=",
    "WAL after requested=fsync_writethrough wal_sync_method=fsync_writethrough",
    size === "32768" ? "verified items 32768" : "verified aggregates " + size,
  ])
    assert(log.includes(marker), "Incomplete trial " + file);
  const before = new Map(),
    counters = new Map();
  const seen = new Set();
  for (const line of log.split(/\r?\n/)) {
    if (line.startsWith("counters ")) {
      const [, n, phase, raw] = line.split(" ");
      const values = JSON.parse(raw);
      if (phase === "before") before.set(n, values);
      else {
        assert.equal(phase, "after");
        assert(before.has(n));
        const delta = (k) => values[k] - before.get(n)[k];
        const writes = delta("frames"),
          flushes = delta("flushes");
        assert(flushes > 0 && writes >= flushes);
        counters.set(n, writes);
        console.log(
          "PulseDB",
          n,
          "writers",
          writes,
          "frames",
          flushes,
          "flushes",
          (writes / flushes).toFixed(2),
          "frames/flush",
          (delta("prepare_ns") / writes / 1000).toFixed(2),
          "us prepare/frame",
          (delta("sync_ns") / flushes / 1e6).toFixed(3),
          "ms sync/flush",
        );
      }
    }
    if (!line.startsWith("saturation ")) continue;
    const [, provider, n, us, raw] = line.split(" ");
    assert(
      ["pulse", "pg"].includes(provider) && ["16", "32", "64"].includes(n),
    );
    const method = increment && provider === "pulse" ? "increment" : "sql";
    const key = [layout, method, size, provider, n].join(" ");
    assert(!seen.has(key) && +us >= 30e6);
    seen.add(key);
    const lanes = JSON.parse(raw);
    assert.equal(lanes.length, +n);
    assert(
      lanes.every(
        (a) => a.length && a.every((t) => Number.isFinite(t) && t > 0),
      ),
    );
    if (!all.has(key)) all.set(key, { rates: [], samples: [] });
    const { rates, samples } = all.get(key);
    const count = lanes.reduce((sum, a) => sum + a.length, 0);
    if (provider === "pulse" && counters.has(n))
      assert.equal(counters.get(n), count);
    rates.push((count * 1e6) / us);
    for (const lane of lanes) for (const t of lane) samples.push(t / 1000);
  }
  assert.equal(seen.size, 6);
  if (before.size) assert.equal(counters.size, 3);
}
assert(all.size);
console.log(
  "keys method rows provider writers commits median/s p50_ms p95_ms p99_ms trial_rates",
);
for (const [key, { samples: s, rates: r }] of all) {
  const rates = r.map((v) => v.toFixed(1)).join("/");
  for (const a of [s, r]) a.sort((a, b) => a - b);
  const median = (a) =>
    (
      (a[Math.floor(a.length / 2)] + a[Math.floor((a.length - 1) / 2)]) /
      2
    ).toFixed(2);
  const pct = (p) => s[Math.ceil(s.length * p) - 1].toFixed(2);
  console.log(key, s.length, median(r), median(s), pct(0.95), pct(0.99), rates);
}

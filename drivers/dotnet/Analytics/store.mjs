// node store.mjs <one log per trial> > store.csv
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const seen = new Set();
assert(process.argv.length > 2, "Pass store benchmark logs");
console.log("driver,database,width,seconds,elapsed_ms,orders_per_s,metric,operations,requests,p50_ms,p95_ms,p99_ms,max_ms,start_ms,end_ms,node_workers");
for (const path of process.argv.slice(2)) {
  const log = readFileSync(path, "utf8").replaceAll("\r", "");
  const [, driver, db, width, seconds] = log.match(/^store (net|node) (pulse|pg) width=(1|8) seconds=(\d+)$/m) ?? [];
  assert(driver && log.includes("store verified") && log.includes("pinned TLS"), path);
  const key = [driver, db, width, seconds].join(",");
  const threads = log.match(/^node workers (\d+)$/m);
  assert(!threads || driver === "node");
  const workers = driver === "node" ? Number(threads?.[1] ?? 1) : "";
  if (driver === "node") assert(workers > 0 && (64 / Number(width)) % workers === 0);
  const trial = key + "," + workers;
  assert(!seen.has(trial), "Duplicate trial " + trial);
  seen.add(trial);
  if (db === "pg") {
    assert.match(log, /^WAL after requested=fsync_writethrough wal_sync_method=fsync_writethrough$/m);
    assert.match(log, /^PostgreSQL .* after .*fsync=on synchronous_commit=on full_page_writes=on TLSv1\.3/m);
  }
  const metrics = new Map(), cuts = [];
  let total, elapsed, rate;
  for (const line of log.split("\n")) {
    if (line.startsWith("throughput ")) {
      [total, elapsed, rate] = line.split(" ").slice(1).map(Number);
    } else if (line.startsWith("metric ")) {
      const [, name, ...values] = line.split(" ");
      const data = values.map(Number);
      assert.equal(data.length, 6);
      assert(data.every(Number.isFinite));
      const [n, samples, p50, p95, p99, max] = data;
      assert(n > 0 && p50 <= p95 && p95 <= p99 && p99 <= max);
      assert.equal(n, samples * (name === "lookup" ? 1 : +width));
      metrics.set(name, data);
    } else if (line.startsWith("cut ")) {
      cuts.push(line.split(" ").slice(1).map(Number));
    }
  }
  assert.equal(cuts.length, 3);
  assert(elapsed >= seconds*1000 && Math.abs(1000*total/elapsed-rate)<0.01);
  const count = (name) => metrics.get(name)?.[0] ?? 0;
  assert.equal(total, count("orders"));
  assert.equal(total, count("overlap") + count("other"));
  assert.equal(total, count("q1") + count("q2") + count("q3") + count("q4"));
  assert.equal(total, count("restock") * 16);
  assert.equal(total, count("lookup") * 16);
  for (const [table, n] of Object.entries({inventory:264, sales:total, lines:total*3, payments:total}))
    assert(log.includes("verified " + table + " " + n + "\n"));
  const head = [key, elapsed, rate];
  for (const [name, data] of metrics)
    console.log([...head, name, ...data, "", "", workers].join(","));
  for (const [i, [start, end, completed]] of cuts.entries()) {
    assert(start >= 0 && start < elapsed && end >= start && completed >= 0);
    console.log([...head, "checkpoint"+(i+1), completed, 1, "", "", "", (end-start).toFixed(2), start, end, workers].join(","));
  }
}

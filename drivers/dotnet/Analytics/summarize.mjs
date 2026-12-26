// node summarize.mjs trial1.log trial2.log trial3.log
// Print rates (queries/s), pooled median/p95 and per-query median/p95 (ms).
import {readFileSync} from "node:fs";
import assert from "node:assert/strict";

const files = process.argv.slice(2);
assert(files.length > 0, "Pass one or more complete trial logs");
const results = new Map();
for (const file of files) {
  const log = readFileSync(file, "utf8");
  for (const marker of ["pinned TLS", "verified items 32768", "verified regions 8192", "after sessions="])
    assert(log.includes(marker), "Incomplete trial " + file);
  const seen = new Set();
  for (const line of log.split(/\r?\n/)) {
    if (!/^(first|run) /.test(line)) continue;
    const [kind, provider, a, b, us, raw] = line.split(" ");
    const key = kind === "first" ? [provider,kind,a].join(" ") : [provider,"suite",a,"clients",b].join(" ");
    assert(!seen.has(key), "Duplicate " + key);
    seen.add(key);
    if (!results.has(key)) results.set(key, { rates: [], calls: [], queries: [[],[],[]] });
    const data = results.get(key);
    if (kind === "first") {
      data.calls.push(Number(b)/1000);
      continue;
    }
    const calls = JSON.parse(raw);
    const length = a === "0" ? 150 : 30;
    assert.equal(calls.length, length*Number(b));
    data.rates.push(calls.length*1e6/Number(us));
    calls.forEach(([query,time],i) => {
      const expected = (Math.floor(i/length) + i%length)%3;
      assert.equal(query, Number(a)*3+expected);
      data.calls.push(time/1000);
      data.queries[expected].push(time/1000);
    });
  }
  assert.equal(seen.size,28);
}

function median(samples) {
  samples.sort((x,y)=>x-y);
  return (samples[Math.floor(samples.length/2)]+samples[Math.floor((samples.length-1)/2)])/2;
}
function latency(samples) {
  return median(samples).toFixed(2)+"/"+samples[Math.ceil(samples.length*.95)-1].toFixed(2);
}
for (const [label, {rates,calls,queries}] of results) {
  if (rates.length === 0) console.log(label, median(calls).toFixed(2));
  else console.log(label, Math.round(median(rates)), latency(calls), ...queries.map(latency));
}

// node scale.mjs trial1.log [trial2.log ...]
import {readFileSync} from "node:fs";
import assert from "node:assert/strict";
const stats = new Map();
function add(key, rate, times) {
  if (!stats.has(key)) stats.set(key,{rates:[],samples:[]});
  const data = stats.get(key);
  if (rate != null) data.rates.push(rate);
  data.samples.push(...times.map(t=>t/1000));
}
for(const file of process.argv.slice(2)) {
  const log = readFileSync(file,"utf8");
  const [,size,length] = log.match(/^scale (\d+) (\d+) probe=False/m) ?? [];
  assert(size && length);
  for(const marker of ["pinned TLS", "TLSv1.3", "verified regions 8192", "after sessions=",
    size === "32768" ? "verified items 32768" : "verified aggregates "+size])
    assert(log.includes(marker), "Incomplete trial "+file);
  assert.equal(log.match(/^plan True/gm)?.length,6);
  const node = /^node v/m.test(log);
  if(node) {
    for(const provider of ["pulse","pg"])
      assert(log.includes(" "+provider+" analytics"), "Missing Node driver results");
  }
  const seen = new Set();
  for(const line of log.split(/\r?\n/)){
    const [kind,p,a,b,us,raw]=line.split(" ");
    if(!["first","mixed","run"].includes(kind)) continue;
    assert(["pulse","pg"].includes(p));
    const key=[size,p,kind,...(kind==="first"?[a]:kind==="run"?[a,b]:[])].join(" ");
    assert(!seen.has(key)); seen.add(key);
    // Node trials use the .NET launcher for reference results only.
    if(kind==="first" && !node) add(key,null,[+b]);
    if(kind==="run"){
      const samples=JSON.parse(raw);
      const n=a==="0"?Number(length):30;
      assert.equal(samples.length,n*b);
      samples.forEach(([q,t],i)=>{assert.equal(q,3*a+(Math.floor(i/n)+i%n)%3);assert(t>0)});
      add(key,samples.length*1e6/us,samples.map(v=>v[1]));
    }
    if(kind==="mixed"){
      const lanes=JSON.parse(b);
      assert.equal(lanes.length,16);
      for(const lane of lanes.slice(0,4)) {
        assert.equal(lane.length,200);
        assert(lane.every(([q,t])=>q===3 && t>0));
      }
      const reads=lanes.slice(4).flat();
      assert(reads.length && reads.every(([q,t])=>q<3 && t>0));
      const writes=lanes.slice(0,4).flat();
      // Count only completions in the write interval for rates. Include
      // every read started during it in latency to avoid censoring slow reads.
      add(key+" read",reads.filter(v=>v[2]<=Number(a)).length*1e6/a,reads.map(v=>v[1]));
      add(key+" write",writes.length*1e6/a,writes.map(v=>v[1]));
    }
  }
  assert.equal(seen.size,30);
}
function median(a){
  a.sort((x,y)=>x-y);
  return ((a[Math.floor(a.length/2)]+a[Math.floor((a.length-1)/2)])/2).toFixed(2);
}
console.log("rows provider workload [suite clients] q/s p50_ms p95_ms p99_ms samples");
for(const [key,{samples:s,rates:r}] of stats){
  const pct=p=>s[Math.ceil(s.length*p)-1].toFixed(2);
  console.log(key,r.length?median(r):"-",median(s),pct(.95),pct(.99),s.length);
}

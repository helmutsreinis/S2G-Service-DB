// The Analytics launcher supplies disposable loopback credentials on stdin.
// Keep stdout reserved for timing data returned to the .NET verifier.
import assert from "node:assert/strict";
import { checkServerIdentity } from "node:tls";
import { setTimeout as sleep } from "node:timers/promises";
import pg from "pg";
import { createPool } from "../../drivers/node/index.mjs";

if (process.env.DATABASE_URL !== undefined) throw Error("Run in an isolated shell");
let input = "";
for await (const chunk of process.stdin) input += chunk;
const cfg = JSON.parse(input);
const { width, seconds, step, buyers, cycle, port, password } = cfg;
const ca = Buffer.from(cfg.certificate, "base64");
const host = "127.0.0.1";
const sessions = [];
const lanes = buyers / width;
const pool = cfg.pg ? null : createPool({
  port, password, certificate: ca, user: "admin", size: lanes, timeout: 180000,
});
const observer = cfg.pg ? null : createPool({
  port, password, certificate: ca, user: "admin", size: 1, timeout: 180000,
});

function basket(id) {
  const lane = (id - 1) % buyers, group = Math.floor((id - 1) / buyers / cycle);
  const a = 1 + (lane + group) % 8;
  const b = 9 + (lane * 13 + group) % 128;
  const c = 137 + (lane * 7 + group * 3) % 128;
  return { id, a, b, c, cents: 400 + a + 2 * b + c };
}

function commands({ id, a, b, c, cents }, refill) {
  const adjust = (key, units) => ({
    op: refill ? "increment" : "decrement", table: "shop.inventory",
    id: key, column: "qty", amount: refill ? cycle * units : units,
  });
  const result = [adjust(a, 1), adjust(b, 2), adjust(c, 1)];
  if (refill) return result;
  const line = (offset, sku, qty) => ({
    op: "insert", table: "shop.lines", row: { id: id * 3 - offset, saleid: id, sku, qty },
  });
  return [
    ...result,
    { op: "insert", table: "shop.sales", row: { id, customer: id % 4096, cents } },
    line(2, a, 1), line(1, b, 2), line(0, c, 1),
    { op: "insert", table: "shop.payments", row: { id: id + 100000000, saleid: id, cents } },
  ];
}

const rounds = Array(lanes).fill(0);
let epoch;
const now = () => performance.now() - epoch;
async function lane(i) {
  const samples = [];
  async function write(id, refill) {
    const t = now();
    if (cfg.pg) {
      const { a, b, c, cents } = basket(id);
      if (refill) await sessions[i].query("select shop.refill($1,$2,$3)", [a,b,c]);
      else await sessions[i].query("select shop.checkout($1,$2,$3,$4,$5)", [id,a,b,c,cents]);
    } else if (width === 1) {
      const result = await pool.atomic(commands(basket(id), refill));
      assert.equal(result.applied, refill ? 3 : 8);
    } else {
      const writes = Array.from({ length: width }, (_, k) => ({
        op: "atomic", commands: commands(basket(id + k), refill),
      }));
      for (const result of await pool.writePipeline(writes)) {
        if (result.error) throw Error(result.error);
        assert.equal(result.ok.applied, refill ? 3 : 8);
      }
    }
    samples.push([refill ? 1 : 0, t, now(), width]);
  }
  while (now() < seconds * 1000 || rounds[i] % cycle !== 0) {
    const id = rounds[i] * buyers + i * width + 1;
    await write(id, false);
    if (++rounds[i] % cycle !== 0) continue;
    await write(id, true);
    for (let k = 0; k < width; k++) {
      const t = now();
      const rows = cfg.pg
        ? (await sessions[i].query(cfg.lookup.replace("@id", "$1"), [id+k])).rows
        : await pool.sql(cfg.lookup, { id: id + k });
      assert.equal(rows[0].cents, basket(id+k).cents);
      samples.push([2, t, now(), 1]);
    }
  }
  return samples;
}

async function maintenance() {
  const samples = [];
  for (let i = 1; i <= 3; i++) {
    await sleep(Math.max(0, step * i - now()));
    const t = now();
    if (t >= seconds * 1000) break;
    if (cfg.pg) await sessions[lanes].query("checkpoint");
    else await observer.run({ op: "checkpoint" });
    samples.push([3, t, now(), 1]);
    console.error("checkpoint", t.toFixed(0), now().toFixed(0));
  }
  return samples;
}

try {
  if (pool) {
    await pool.ready();
    await observer.ready();
  } else {
    for (let i = 0; i <= lanes; i++) {
      const client = new pg.Client({
        host, port, password, database: "postgres", user: "fixture",
        ssl: { ca, rejectUnauthorized: true, checkServerIdentity: (_, cert) => checkServerIdentity(host, cert) },
      });
      sessions.push(client);
      await client.connect();
      const { rows } = await client.query("select ssl,version from pg_stat_ssl where pid=pg_backend_pid()");
      assert(rows[0].ssl && rows[0].version.startsWith("TLS"));
    }
  }
  epoch = performance.now();
  const data = await Promise.all([maintenance(), ...rounds.map((_, i) => lane(i))]);
  console.log(JSON.stringify({ samples: data.flat(), rounds }));
} finally {
  pool?.close();
  observer?.close();
  await Promise.all(sessions.map(c => c.end()));
}

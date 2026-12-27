// Synthetic fixture only. The Analytics launcher passes ephemeral credentials via stdin.
import assert from "node:assert/strict";
import { checkServerIdentity } from "node:tls";
import pg from "pg";
import { createPool } from "../../drivers/node/index.mjs";

if (process.env.DATABASE_URL !== undefined) throw Error("Run in an isolated shell");
let input = "";
for await (const chunk of process.stdin) input += chunk;
const { n, mode, prefix, rounds, warm, reserve, insert, order, port, password, certificate } = JSON.parse(input);
const ca = Buffer.from(certificate, "base64");
const host = "127.0.0.1";
const sessions = [];
const pool = mode === "pg" ? null : createPool({
  port, password, certificate: ca, user: "admin", size: n, timeout: 60000,
});
const width = mode === "pipeline" ? 16 : 1;
const sale = (id) => [
  { op: "decrement", table: prefix + "stock", id: 2, column: "qty", amount: 1 },
  { op: "insert", table: prefix + "sales", row: { id, sku: 2 } },
];

try {
  if (pool) await pool.ready();
  else {
    for (let i = 0; i < n; i++) {
      const c = new pg.Client({
        host, port, password, database: "postgres", user: "fixture",
        ssl: { ca, rejectUnauthorized: true, checkServerIdentity: (_, cert) => checkServerIdentity(host, cert) },
      });
      sessions.push(c);
      await c.connect();
      const { rows } = await c.query("select ssl,version from pg_stat_ssl where pid=pg_backend_pid()");
      assert(rows[0].ssl && rows[0].version.startsWith("TLS"));
    }
  }
  for (const kind of ["reserve", "insert", "order"]) {
    const sql = (kind === "reserve" ? reserve : kind === "order" ? order : insert).replace("@id", "$1");
    function check(result, id) {
      if (kind === "reserve") assert.equal(result.affected, 1);
      else if (kind === "insert") assert.equal(result.id, id);
      else assert.equal(result.applied, 2);
    }
    const run = (from, count) => Promise.all(Array.from({ length: n / width }, async (_, lane) => {
      const samples = [];
      for (let r = 0; r < count; r++) {
        const id = (from + r) * n + lane * width + 1;
        const t = performance.now();
        if (!pool) {
          const result = await sessions[lane].query(sql, kind === "reserve" ? [] : [id]);
          assert.equal(result.rowCount, 1);
        } else if (width === 1) {
          const result = kind === "reserve" ? await pool.sql(reserve)
            : kind === "order" ? await pool.atomic(sale(id))
            : await pool.sql(insert, { id });
          check(result, id);
        } else {
          const writes = Array.from({ length: width }, (_, k) => kind === "reserve"
            ? { op: "sql", sql: reserve }
            : kind === "order" ? { op: "atomic", commands: sale(id + k) }
            : { op: "sql", sql: insert, params: { id: id + k } });
          const results = await pool.writePipeline(writes);
          for (const [k, item] of results.entries()) {
            if (item.error) throw Error(item.error);
            check(item.ok, id + k);
          }
        }
        samples.push(performance.now() - t);
      }
      return samples;
    }));
    await run(0, warm);
    const start = performance.now();
    const samples = await run(warm, rounds);
    const rate = (n * rounds * 1000) / (performance.now() - start);
    const sorted = samples.flat().sort((a,b) => a - b);
    const pct = (p) => sorted[Math.ceil(sorted.length * p) - 1].toFixed(3);
    console.log("orders", "node", mode, kind, n, width, n * rounds, rate.toFixed(2), pct(.5), pct(.95), pct(.99));
  }
} finally {
  pool?.close();
  await Promise.all(sessions.map(c => c.end()));
}

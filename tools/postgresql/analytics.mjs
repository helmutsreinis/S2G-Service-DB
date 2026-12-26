// Synthetic analytical comparison on a private Windows PostgreSQL cluster.
// Usage: node tools/postgresql/analytics.mjs <PostgreSQL bin directory>
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";
import pg from "pg";

if (!process.argv[2] || process.platform !== "win32") throw Error("Specify a Windows PostgreSQL bin directory");
if (process.env.DATABASE_URL) throw Error("Unset DATABASE_URL for this isolated benchmark");
for (const k of Object.keys(process.env)) if (k.startsWith("PG")) delete process.env[k];
const bin = resolve(process.argv[2]);
const sql = readFileSync(new URL("../../benchmarks/analytics.sql", import.meta.url), "utf8").trim().split(/\r?\n/);
const password = randomBytes(32).toString("hex");
const config = { host: "127.0.0.1", port: 57384, user: "analytics", password, database: "postgres", ssl: false };
const elapsed = start => Number(process.hrtime.bigint() - start) / 1000;

async function measure(n, expected) {
  const clients = Array.from({ length: n }, () => new pg.Client(config));
  try {
    await Promise.all(clients.map(async client => {
      await client.connect();
      for (const stmt of sql) await client.query(stmt);
    }));
    const start = process.hrtime.bigint();
    const results = await Promise.all(clients.map(async (client, lane) => {
      const samples = [];
      for (let i = 0; i < 150; i++) {
        const k = (lane + i) % sql.length;
        const now = process.hrtime.bigint();
        const { rows } = await client.query(sql[k]);
        samples.push([k, elapsed(now)]);
        if (!isDeepStrictEqual(rows, expected[k])) throw Error("Unstable result");
      }
      return samples;
    }));
    console.log("run", n, elapsed(start), JSON.stringify(results.flat()));
  } finally {
    await Promise.all(clients.map(client => client.end()));
  }
}

async function setup() {
  const db = new pg.Client(config);
  const expected = [];
  try {
    await db.connect();
    const q = async text => (await db.query(text)).rows;
    console.log(await q("show server_version"));
    await q("create schema bench");
    await q("create table bench.items(id int primary key, category int, qty int, price int, active boolean)");
    await q("insert into bench.items select id,id%16,(id/16)%32,100+id%256,id%4<>0 from generate_series(0,32767) id");
    await q("vacuum analyze bench.items");
    const data = await q("select * from bench.items order by id");
    if (data.length !== 32768 || data.some(({id,category,qty,price,active},i) =>
      id !== i || category !== i%16 || qty !== Math.floor(i/16)%32 || price !== 100+i%256 || active !== (i%4!==0)
    )) throw Error("Unexpected data");
    for (const stmt of sql) {
      const now = process.hrtime.bigint();
      const rows = await q(stmt);
      console.log("first", elapsed(now), JSON.stringify(rows));
      expected.push(rows);
    }
  } finally {
    await db.end();
  }
  return expected;
}

const dir = mkdtempSync(join(tmpdir(), "pulsepg-analytics-"));
const command = (name, args) => execFileSync(join(bin, name + ".exe"), ["-D", dir, ...args],
  { windowsHide: true, stdio: name === "pg_ctl" ? "ignore" : "pipe", timeout: 90000 });
try {
  const pw = dir + ".tmp";
  writeFileSync(pw, password + "\n", { flag: "wx", mode: 0o600 });
  try {
    command("initdb", ["-E", "UTF8", "--locale=C", "-U", config.user, "--auth=scram-sha-256", "--pwfile=" + pw]);
  } finally {
    rmSync(pw, { force: true });
  }
  command("pg_ctl", ["-l", join(dir, "startup.log"), "-o", "-h 127.0.0.1 -p " + config.port, "-w", "start"]);
  const expected = await setup();
  for (const n of [1,4,8,16]) await measure(n, expected);
} finally {
  if (existsSync(join(dir,"postmaster.pid"))) command("pg_ctl", ["-m", "fast", "-w", "stop"]);
  rmSync(dir, { recursive: true });
  console.log("private cluster removed");
}

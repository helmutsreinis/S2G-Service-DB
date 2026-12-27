// Started by drivers/dotnet/Analytics. Temporary TLS credentials only via stdin.
import assert from "node:assert/strict";
import { checkServerIdentity } from "node:tls";
import { createRequire } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";
import pg from "pg";
import { createPool } from "../../drivers/node/index.mjs";

if (process.env.DATABASE_URL !== undefined)
  throw Error("Run in an isolated shell");
let input = "";
for await (const chunk of process.stdin) input += chunk;
const {
  provider,
  sql,
  expected,
  calls,
  size,
  saturation,
  shared,
  port,
  password,
  certificate,
} = JSON.parse(input);
const ca = Buffer.from(certificate, "base64");
const host = "127.0.0.1";
const pgVersion = createRequire(import.meta.url)("pg/package.json").version;
console.log(
  "node",
  process.version,
  "pg",
  pgVersion,
  provider,
  saturation
    ? provider === "pulse" && process.env.BENCH_NODE_INCREMENT === "1"
      ? "increment"
      : "writers"
    : "analytics",
);
const clock = () => performance.now() * 1000;
const lanes = (n, fn) =>
  Promise.all(Array.from({ length: n }, (_, i) => fn(i)));
const normalized = (rows) =>
  rows
    .map(
      (row) =>
        Object.keys(row)
          .sort()
          .map((key) => (key === "mean" ? Number(row[key]) : row[key]))
          .join("|") + "|\n",
    )
    .join("");

async function clients(n, run) {
  const pulse =
    provider === "pulse"
      ? createPool({
          port,
          password,
          certificate: ca,
          user: "admin",
          size: n,
          timeout: 60000,
        })
      : null;
  const sessions = [];
  try {
    if (pulse) {
      await pulse.ready();
      assert.equal(pulse.stats().connections, n);
    } else {
      assert.equal(provider, "pg");
      for (let i = 0; i < n; i++) {
        const c = new pg.Client({
          host,
          port,
          password,
          user: "fixture",
          database: "postgres",
          ssl: {
            ca,
            rejectUnauthorized: true,
            checkServerIdentity: (_, cert) => checkServerIdentity(host, cert),
          },
        });
        await c.connect();
        sessions.push(c);
        const { rows } = await c.query(
          "select ssl,version from pg_stat_ssl where pid=pg_backend_pid()",
        );
        assert(rows[0].ssl && rows[0].version.startsWith("TLS"));
      }
    }
    const query = async (i, q) =>
      pulse ? pulse.sql(q) : (await sessions[i].query(q)).rows;
    const update = async (i, q) => {
      if (pulse) {
        const result = await pulse.sql(q);
        assert.equal(result.affected ?? (result.id != null ? 1 : 0), 1);
      } else assert.equal((await sessions[i].query(q)).rowCount, 1);
    };
    await lanes(n, async (i) => query(i, "select id from bench.warmup"));
    const counters = async phase => {
      if (!pulse) return;
      const stats = await pulse.run({ op: "write_stats" });
      console.log("counters", n, phase, JSON.stringify(stats.writes));
    };
    await run(query, update, counters, pulse);
    if (pulse) assert.equal(pulse.stats().connections, n);
  } finally {
    pulse?.close();
    await Promise.all(sessions.map((c) => c.end()));
  }
}

async function counter(query, i, count) {
  assert(count > 0);
  assert.equal(
    normalized(
      await query(i, `select qty from bench.items where id=${i * 512}`),
    ),
    count + "|\n",
  );
}

async function mixed(read, update) {
  let remaining = 4,
    completed;
  const epoch = clock();
  const results = await lanes(16, async (i) => {
    const samples = [];
    if (i < 4) {
      try {
        for (let j = 0; j < 200; j++) {
          const delay = (epoch + j * 40000 - clock()) / 1000;
          if (delay > 0) await sleep(delay);
          const t = clock();
          await update(
            i,
            `update bench.items set qty=qty+1 where id=${i * 512}`,
          );
          const end = clock();
          samples.push([3, end - t, end - epoch]);
        }
      } finally {
        if (--remaining === 0) completed = clock();
      }
    } else {
      let last = 0;
      while (remaining > 0) {
        const k = (i + samples.length) % 3;
        const t = clock();
        const value = normalized(await read(i, sql[k]));
        const end = clock();
        samples.push([k, end - t, end - epoch]);
        if (k === 1) {
          assert.equal(value, expected[k]);
          continue;
        }
        const a = value.split("|"),
          b = expected[k].split("|"),
          j = k === 0 ? 3 : 5;
        const delta = (Number(a[j]) - Number(b[j])) / (k === 0 ? 1 : 100);
        assert(Number.isInteger(delta) && delta >= last && delta <= 800);
        last = delta;
        a[j] = b[j];
        if (k === 2) {
          assert(
            +a[1] >= Math.max(31, Math.ceil(delta / 4)) &&
              +a[1] <= Math.max(31, Math.min(200, delta)),
          );
          a[1] = b[1];
        }
        assert.equal(a.join("|"), expected[k]);
      }
    }
    return samples;
  });
  await lanes(4, (i) => counter(read, i, 200));
  console.log("mixed", provider, completed - epoch, JSON.stringify(results));
}

for (const n of saturation ? [16, 32, 64] : [1, 4, 8, 16]) {
  await clients(n, async (read, update, counters, pulse) => {
    if (saturation) {
      await counters("before");
      const epoch = clock();
      const samples = await lanes(n, async (i) => {
        const times = [];
        const id = shared ? 0 : i * 512;
        const q = `update bench.items set qty=qty+1 where id=${id}`;
        const pipeline = pulse && process.env.BENCH_NODE_INCREMENT === "1";
        while (clock() - epoch < 30e6) {
          const t = clock();
          if (pipeline) {
            const result = await pulse.increment("bench.items", id, "qty");
            assert.equal(result.affected, 1);
          } else await update(i, q);
          times.push(clock() - t);
        }
        return times;
      });
      const elapsed = clock() - epoch;
      await counters("after");
      assert(samples.every((lane) => lane.length > 0), "Starved writer");
      const total = samples.reduce((sum, lane) => sum + lane.length, 0);
      for (let i = 0; i < (shared ? 1 : n); i++) {
        await counter(read, i, shared ? total : samples[i].length);
        await update(i, `update bench.items set qty=0 where id=${i * 512}`);
      }
      console.log("saturation", provider, n, elapsed, JSON.stringify(samples));
      return;
    }
    if (size === 32768)
      await lanes(n, async (i) => {
        for (const q of sql) await read(i, q);
      });
    for (const part of [0, 1]) {
      const epoch = clock();
      const results = await lanes(n, async (i) => {
        const samples = [];
        for (let j = 0; j < (part === 0 ? calls : 30); j++) {
          const k = part * 3 + ((i + j) % 3);
          const t = clock();
          const value = normalized(await read(i, sql[k]));
          samples.push([k, clock() - t]);
          assert.equal(value, expected[k]);
        }
        return samples;
      });
      console.log(
        "run",
        provider,
        part,
        n,
        clock() - epoch,
        JSON.stringify(results.flat()),
      );
    }
    if (n === 16) await mixed(read, update);
  });
}

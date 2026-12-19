// Two authenticated sessions, a reproducible interleaving and real WAL flushes.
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
const base = realpathSync(tmpdir());
const root = mkdtempSync(join(base, "pulse-overlap-"));
const insert = (id) => ({
  op: "insert",
  table: "d.orders",
  row: { id, tag: "order-" + id, customer: 1 },
});
const round = (n) => Number(n.toFixed(3));

async function trial(run) {
  const dir = join(root, String(run));
  const options = { exe, dir, env, pw, workers: 1, limit: 1 };
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  const times = [];
  let retries = 0,
    protectedKeys = 0;
  await serveWebhookStore(options, async (first, http) => {
    async function request(body, token) {
      const r = await fetch("http://" + http + (token ? "/api" : "/login"), {
        method: "POST",
        body: JSON.stringify(body),
        redirect: "error",
        signal: AbortSignal.timeout(30000),
        headers: {
          "Content-Type": "application/json",
          ...(token ? { Authorization: "Bearer " + token } : {}),
        },
      });
      assert.equal(r.status, 200);
      return r.json();
    }
    const { token } = await request({ user: "admin", password: pw });
    assert.ok(token);
    const second = async (body) => {
      const r = await request(body, token);
      assert.ok(!r.error, r.error);
      return r.ok;
    };
    for (const sql of [
      "create database d",
      "create table d.people (id int primary key)",
      "create table d.orders (id int primary key, tag text unique, customer int, foreign key(customer) references d.people(id))",
      "insert into d.people(id) values(1)",
    ])
      await first({ op: "sql", sql });
    const pair = async (i, same) => {
      await second({ op: "begin" });
      await second(insert(i * 2));
      await first(insert(i * 2 + (same ? 0 : 1)));
      return request({ op: "commit" }, token);
    };
    for (let i = 0; i < 4; i++) {
      const r = await pair(i, false);
      if (r.error) {
        assert.equal(r.error, "CONFLICT");
        await second(insert(i * 2));
      }
    }
    for (let i = 4; i < 52; i++) {
      const start = performance.now();
      const r = await pair(i, false);
      if (r.error) {
        assert.equal(r.error, "CONFLICT");
        retries++;
        await second({ op: "begin" });
        await second(insert(i * 2));
        await second({ op: "commit" });
      } else assert.ok(r.ok.seq);
      times.push(performance.now() - start);
    }
    for (let i = 52; i < 60; i++) {
      assert.equal((await pair(i, true)).error, "CONFLICT");
      protectedKeys++;
    }
  });
  const expected = Array.from({ length: 112 }, (_, i) => ({
    id: i < 104 ? i : 104 + 2 * (i - 104),
  }));
  const deadlines = [];
  let fullJoinMs;
  await serveWebhookStore(options, async (api) => {
    assert.deepEqual(
      await api({ op: "sql", sql: "select id from d.orders order by id" }),
      expected,
    );
    assert.equal(
      (await api({ op: "changes", table: "d.orders" })).length,
      expected.length,
    );
    if (process.argv[3] === "--deadlines") {
      await api({
        op: "sql",
        sql: "create table d.work(id int primary key, tag int)",
      });
      await api({
        op: "insert_many",
        table: "d.work",
        rows: Array.from({ length: 990 }, (_, id) => ({ id, tag: 1 })),
      });
      const request = {
        op: "sql",
        sql: "select count(*) as n from d.work a join d.work b on a.tag=b.tag",
      };
      const start = performance.now();
      const rows = await api(request);
      fullJoinMs = round(performance.now() - start);
      assert.deepEqual(rows, [{ n: 980100 }]);
      for (let i = 0; i < 5; i++) {
        const from = performance.now();
        await api({ ...request, statement_timeout_ms: 5 }, "CANCELLED");
        deadlines.push(round(performance.now() - from));
      }
      assert.deepEqual(
        await api({ op: "sql", sql: "select count(*) as n from d.work" }),
        [{ n: 990 }],
      );
    }
  });
  const ms = times.reduce((a, b) => a + b, 0);
  times.sort((a, b) => a - b);
  console.log(
    JSON.stringify({
      run,
      pairs: times.length,
      retries,
      protectedKeys,
      fullJoinMs,
      deadlines,
      verified: expected.length,
      ms: round(ms),
      pairs_s: round((times.length * 1000) / ms),
      p50_ms: round(times[23]),
      p95_ms: round(times[45]),
    }),
  );
}
try {
  for (let run = 1; run <= 3; run++) await trial(run);
} finally {
  if (
    dirname(realpathSync(root)) === base &&
    root.startsWith(join(base, "pulse-overlap-"))
  )
    rmSync(root, { recursive: true, force: true });
}

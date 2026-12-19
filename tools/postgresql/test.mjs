import { PGlite } from "@electric-sql/pglite";
import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { createInterface } from "node:readline";
import { createPool } from "../../drivers/node/index.mjs";
import { snapshot, connectSource } from "./source.mjs";
import { inspect } from "./inspect.mjs";
import { copy } from "./copy.mjs";

const source = new PGlite();
const exe = resolve(process.argv[2] || "../../target/release/pulsedb");
const root = mkdtempSync(join(tmpdir(), "pulse-pg-test-"));
const dir = join(root, "store");
const pw = randomUUID();
const env = { PATH: "", PULSE_SHUTDOWN_STDIN: "1" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
try {
  await assert.rejects(
    connectSource("postgres://u:p@other.invalid/db", "allowed.invalid", "db"),
    /identity/,
  );
  await source.exec(`
    CREATE TABLE readings(id bigint PRIMARY KEY, title text NOT NULL, payload jsonb, raw bytea, exact numeric(38,14), active boolean, tags text[], seen timestamptz);
    INSERT INTO readings SELECT i, 'sensor-'||i, '{"a":1}',decode('00ff','hex'),123456789012345678901.12345678901234,true,ARRAY['x','y'],'2026-03-04 01:02:03.123456+00' FROM generate_series(1,270) i;
    INSERT INTO readings(id,title) VALUES(9007199254740993,repeat('ü',40000));
    CREATE SCHEMA other;
    CREATE TABLE other."Odd ""table" ("Foo" int,"foo" int,"a b" text, primary key("Foo","foo"));
    INSERT INTO other."Odd ""table" VALUES(1,2,'preserved');
    CREATE TABLE empty_table(id uuid primary key);
    CREATE TABLE duplicates(value text);
    INSERT INTO duplicates VALUES('same'),('same');
    CREATE VIEW virtual AS SELECT id FROM readings;
  `);
  await snapshot(source, async () => {
    assert.equal(
      (await source.query("SHOW transaction_read_only")).rows[0]
        .transaction_read_only,
      "on",
    );
  });
  const stats = await inspect(source, true);
  assert.equal(stats.rows, 274);
  assert.equal(stats.empty, 1);
  assert.equal(stats.compositeKeys, 1);
  assert.equal(stats.noPrimaryKey, 1);
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
  });
  const proc = spawn(exe, ["serve", dir], {
    env,
    stdio: ["pipe", "pipe", "inherit"],
    windowsHide: true,
  });
  let pool;
  try {
    const [line] = await once(createInterface({ input: proc.stdout }), "line", {
      signal: AbortSignal.timeout(30000),
    });
    pool = createPool({
      port: Number(JSON.parse(line).native.split(":")[1]),
      certificate: readFileSync(join(dir, "server.der")),
      user: "admin",
      password: pw,
      size: 1,
    });
    const result = await copy(source, pool, "imported");
    assert.equal(result.rows, 274);
    const [first, large] = await pool.getMany("imported.public_readings", [
      1,
      9007199254740993n,
    ]);
    assert.equal(first.exact, "123456789012345678901.12345678901234");
    assert.equal(first.active, true);
    assert.equal(first.raw, "AP8=");
    assert.equal(first.tags, "{x,y}");
    assert.deepEqual(JSON.parse(first.payload), { a: 1 });
    assert.match(first.seen, /123456/);
    assert.equal(large.id, 9007199254740993n);
    assert.equal(large.raw, null);
    assert.equal(large.title.length, 40000);
    const [done] = await pool.getMany("imported.pulse_manifest", ["complete"]);
    assert.deepEqual(JSON.parse(done.metadata), result);
    await assert.rejects(copy(source, pool, "imported"), {
      code: "DATABASE_EXISTS",
    });
    const fault = {
      run: (q) => pool.run(q),
      sql: (q) => pool.sql(q),
      getMany: async () => [],
    };
    await assert.rejects(copy(source, fault, "failed"), /readback/);
    assert.deepEqual(
      await pool.getMany("failed.pulse_manifest", ["complete"]),
      [null],
    );
    console.log("Verified synthetic PostgreSQL snapshot", result);
    if (process.argv.includes("--scale")) {
      await source.exec(
        "CREATE TABLE volume AS SELECT i AS id, repeat(md5(i::text),25) AS body FROM generate_series(1,250000) AS i",
      );
      const start = performance.now();
      const larger = await copy(source, pool, "scale");
      const elapsedMs = Math.round(performance.now() - start);
      assert.equal(larger.rows, 250274);
      console.log(JSON.stringify({ ...larger, elapsedMs }));
    }
  } finally {
    pool?.close();
    if (proc.exitCode === null) {
      const done = once(proc, "exit");
      proc.stdin.end("shutdown\n");
      await done;
    }
  }
} finally {
  await source.close();
  rmSync(root, { recursive: true, force: true, maxRetries: 5 });
}

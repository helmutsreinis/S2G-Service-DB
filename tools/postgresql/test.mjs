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
import { verify } from "./verify.mjs";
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
      losslessNumbers: true,
    });
    await source.exec(`
      CREATE TYPE job_state AS ENUM ('ready','done');
      CREATE TABLE parent(tenant text,code int CHECK(code > 0),slug text CHECK(slug ~ '^[a-z]+$'),state job_state DEFAULT 'ready',created timestamp DEFAULT CURRENT_TIMESTAMP,primary key(code,tenant),unique(tenant,slug));
      CREATE TABLE child(id int primary key,tenant text,slug text,active boolean default true,
      foreign key(tenant,slug) references parent(tenant,slug) on update cascade on delete cascade);
      CREATE UNIQUE INDEX current_item ON child(tenant) WHERE active;
      CREATE INDEX owner ON child(tenant,slug);
      INSERT INTO parent VALUES('a',1,'x');
      INSERT INTO child VALUES(1,'a','x',true),(2,'a','x',false);
      UPDATE readings SET payload='{"n":123456789012345678901234.56789}' WHERE id=2;
      UPDATE readings SET payload='null' WHERE id=3;
    `);
    await pool.sql("create database api");
    await pool.sql("create table api.x(id int primary key,n int check(n>=0))");
    const batch = [
      [1, 2],
      [2, 3],
    ];
    const counts = await pool.bulkInsert("api.x", ["id", "n"], batch);
    assert.equal(counts.inserted, 2);
    await pool.transaction(async (tx) => {
      const result = [];
      for await (const page of tx.pages("select id from api.x", {}, 1)) {
        assert.equal(page.length, 1);
        result.push(page[0].id);
      }
      assert.deepEqual(result, [1, 2]);
    });
    const lookup = "select n from api.x where id=@id";
    assert.deepEqual(await pool.prepared(lookup, { id: 1 }), [{ n: 2 }]);
    assert.deepEqual(await pool.prepared(lookup, { id: 2 }), [{ n: 3 }]);
    const write = "upsert into api.x(id,n) values(@id,@n)";
    assert.equal(
      (await pool.prepared(write, { id: 2, n: 7 })).action,
      "update",
    );
    await assert.rejects(pool.prepared(write, { id: 1, n: -1 }), {
      code: "CHECK_VIOLATION",
    });
    for (let i = 0; i < 17; i++)
      await pool.prepared("select n from api.x where id=" + i);
    assert.deepEqual(await pool.prepared(lookup, { id: 2 }), [{ n: 7 }]);
    await assert.rejects(pool.run({ op: "execute_prepared", name: "stmt_1" }), {
      code: "SESSION_CONTROL",
    });
    const preview = await inspect(source, false, true);
    assert.ok(
      preview.mapping.some((t) => t.target === "public_child" && t.readable),
    );
    await pool.sql("create database populated");
    await pool.sql("create table populated.original(id int primary key)");
    await pool.sql("insert into populated.original(id) values(17)");
    await copy(source, pool, "populated", undefined, true);
    assert.equal((await verify(pool, "populated")).rows, 277);
    await assert.rejects(copy(source, pool, "populated", undefined, true), {
      code: "TABLE_CONFLICT",
    });
    assert.equal(
      (await pool.sql("select id from populated.original"))[0].id,
      17,
    );
    await source.exec("ANALYZE");
    const updates = [];
    const result = await copy(source, pool, "imported", (s) => updates.push(s));
    const checks = updates.filter((s) => s.stage === "readback");
    assert.equal(checks.length, result.batches);
    assert.ok(checks.at(-1).bytes > 0);
    assert.equal(checks.at(-1).scanned, result.rows);
    assert.equal(checks.at(-1).rows, result.rows);
    for (const [i, s] of checks.entries()) {
      assert.ok(s.rows > (checks[i - 1]?.rows ?? 0));
      assert.ok(s.rows <= s.scanned && s.scanned <= result.rows);
      assert.ok(s.table >= 1 && s.table <= result.tables);
    }
    assert.equal(result.rows, 277);
    const tableChecks = updates.filter((s) => s.stage === "count");
    assert.equal(tableChecks.length, result.tables);
    assert.ok(tableChecks.every((s) => s.source && s.target && s.estimate >= 0));
    assert.ok(tableChecks.some((s) => s.estimate > 0));
    assert.equal(tableChecks.at(-1).remaining, 0);
    assert.equal(tableChecks.reduce((sum, s) => sum + s.tableRows, 0), result.rows);
    const verified = [];
    assert.equal((await verify(pool, "imported", (s) => verified.push(s))).rows, result.rows);
    assert.equal(verified.length, result.tables);
    assert.deepEqual(new Set(verified.map((s) => s.target)), new Set(tableChecks.map((s) => s.target)));
    const missingCheck = {
      getMany: pool.getMany.bind(pool),
      sql: pool.sql.bind(pool),
      async run(q) {
        const result = await pool.run(q);
        if (q.op === "describe" && q.table === "imported.public_parent")
          result.rules.checks.pop();
        return result;
      },
    };
    await assert.rejects(verify(missingCheck, "imported"), /mismatch/);
    assert.equal(result.activeChecks, 2);
    await assert.rejects(
      pool.sql(
        "update imported.public_parent set slug='00' where tenant='a' and code=1",
      ),
      { code: "CHECK_VIOLATION" },
    );
    assert.equal(result.enumColumns, 1);
    assert.equal(result.generated, 1);
    assert.equal(result.cascadeUpdates, 1);
    assert.equal(result.foreign, 1);
    assert.equal(result.partial, 1);
    assert.equal(result.unique, 1);
    assert.equal(result.secondary, 1);
    const [parent] = await pool.getMany("imported.public_parent", [[1, "a"]]);
    assert.equal(parent.slug, "x");
    await assert.rejects(
      pool.sql(
        "insert into imported.public_child(id,tenant,slug) values(3,'a','x')",
      ),
      { code: "DUPLICATE_KEY" },
    );
    await assert.rejects(
      pool.sql("update imported.public_child set active=true where id=2"),
      { code: "DUPLICATE_KEY" },
    );
    await assert.rejects(
      pool.sql(
        "insert into imported.public_child(id,tenant,slug) values(3,'b','x')",
      ),
      { code: "FOREIGN_KEY" },
    );
    await assert.rejects(
      pool.sql(
        "insert into imported.public_parent(tenant,code,slug) values('b',-1,'a')",
      ),
      { code: "CHECK_VIOLATION" },
    );
    await assert.rejects(
      pool.sql(
        "update imported.public_parent set state='bad' where tenant='a' and code=1",
      ),
      { code: "CHECK_VIOLATION" },
    );
    await pool.sql(
      "update imported.public_parent set slug='y' where tenant='a' and code=1",
    );
    assert.equal(
      (await pool.getMany("imported.public_child", [1]))[0].slug,
      "y",
    );
    await pool.run({
      op: "delete",
      table: "imported.public_parent",
      id: [1, "a"],
    });
    assert.deepEqual(await pool.getMany("imported.public_child", [1, 2]), [
      null,
      null,
    ]);
    await assert.rejects(verify(pool, "imported"), /mismatch/);
    const [precise, jsonNull] = await pool.getMany(
      "imported.public_readings",
      [2, 3],
    );
    assert.equal(precise.payload.n.rawJSON, "123456789012345678901234.56789");
    assert.equal(jsonNull.pulse_json_null_payload, true);
    const [first, large] = await pool.getMany("imported.public_readings", [
      1,
      9007199254740993n,
    ]);
    assert.equal(first.exact.rawJSON, "123456789012345678901.12345678901234");
    assert.equal(first.active, true);
    assert.equal(first.raw, "AP8=");
    assert.equal(first.tags, "{x,y}");
    assert.deepEqual(first.payload, { a: 1 });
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
      const progress = [];
      const larger = await copy(source, pool, "scale", (s) => {
        if (s.stage === "readback") progress.push(s);
      });
      assert.ok(progress.length > 240);
      for (const [i, s] of progress.entries()) {
        const previous = progress[i - 1]?.rows ?? 0;
        assert.ok(s.rows > previous && s.rows - previous <= 1024);
        assert.equal(s.scanned, s.rows);
      }
      assert.equal(progress.at(-1).rows, larger.rows);
      const elapsedMs = Math.round(performance.now() - start);
      assert.equal(larger.rows, 250277);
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

// Only starts local servers in a new disposable directory. No endpoint or store options.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { serveWebhookStore } from "./webhook-server.mjs";

if (process.argv.length !== 3)
  throw Error("Supply the local pulsedb executable");
const exe = resolve(process.argv[2]);
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const pw = randomUUID(),
  appPassword = randomUUID();
const root = mkdtempSync(join(tmpdir(), "pulse-deployment-"));
const live = join(root, "store"),
  backup = join(root, "baseline"),
  restore = join(root, "restore");
const cli = (...args) =>
  execFileSync(exe, args, {
    env: { ...env, PULSE_PASSWORD: pw },
    windowsHide: true,
    encoding: "utf8",
  });
const serve = (dir, action, crash = false) =>
  serveWebhookStore(
    {
      exe,
      dir,
      env,
      pw,
      workers: 1,
      limit: 1,
      drain: !crash,
      crash,
    },
    action,
  );
const migration = (version, name, ...statements) => ({
  op: "migrate",
  version,
  name,
  statements,
});
const initial = migration(
  1,
  "orders",
  "CREATE DATABASE shop",
  "CREATE TABLE shop.orders(id INT PRIMARY KEY, ref TEXT NOT NULL, legacy_note TEXT)",
);
const expand = migration(
  2,
  "delivery",
  "ALTER TABLE shop.orders ADD COLUMN delivery TEXT NOT NULL DEFAULT 'standard'",
  "CREATE INDEX by_delivery ON shop.orders(delivery)",
);
const unique = "ALTER TABLE shop.orders ADD CONSTRAINT uq_ref UNIQUE (ref)";
const enforce = migration(
  3,
  "unique_references",
  "ALTER TABLE shop.orders ADD COLUMN reviewed INT NOT NULL DEFAULT 0",
  unique,
);
const contract = migration(
  4,
  "retire_note",
  "ALTER TABLE shop.orders DROP COLUMN legacy_note",
);
const table = "shop.orders";
const sql = (api, sql) => api({ op: "sql", sql });
const ledger = async (api, n) => {
  const rows = await sql(api, "SHOW MIGRATIONS");
  const plan = [initial, expand, enforce, contract].slice(0, n);
  assert.deepEqual(
    rows.map((r) => [r.version, r.name]),
    plan.map((m) => [m.version, m.name]),
  );
  return rows;
};
const check = (dir, expected) =>
  assert.equal(JSON.parse(cli("check", dir)).rows, expected);
const get = (api, id) => api({ op: "get", table, id });
async function session(http, user, password) {
  const post = async (path, body, token) => {
    const r = await fetch("http://" + http + path, {
      method: "POST",
      redirect: "error",
      signal: AbortSignal.timeout(15000),
      headers: {
        "Content-Type": "application/json",
        ...(token && { Authorization: "Bearer " + token }),
      },
      body: JSON.stringify(body),
    });
    return r.json();
  };
  const { token } = await post("/login", { user, password });
  assert.ok(token);
  return async (command, expected) => {
    const r = await post("/api", command, token);
    assert.equal(r.error, expected, r.message);
    return r.ok;
  };
}
async function validate(api, state) {
  const { job } = await api({ op: "start_validation", sql: unique });
  for (let i = 0; i < 500; i++) {
    const result = await api({ op: "schema_job", job });
    if (result.state !== "running") {
      assert.equal(result.state, state);
      if (state === "failed") assert.equal(result.error, "DUPLICATE_KEY");
      return;
    }
    await sleep(20);
  }
  throw Error("Validation timed out");
}
const oldRead = "SELECT id, ref, legacy_note FROM shop.orders WHERE id=1";
const newRead = "SELECT id, ref, delivery FROM shop.orders WHERE id=1";
try {
  cli("init", live);
  await serve(live, async (api) => {
    assert.equal((await api(initial)).applied, true);
    await api({ op: "user", user: "checkout", password: appPassword });
    await api({ op: "grant", user: "checkout", scope: table, level: "rw" });
    await sql(
      api,
      "INSERT INTO shop.orders(id,ref,legacy_note) VALUES(1,'A','keep'),(2,'A',NULL)",
    );
    await ledger(api, 1);
    for (const statement of ["SHOW DATABASES", "SHOW TABLES", "DESCRIBE TABLE shop.orders"])
      await sql(api, statement);
    assert.equal((await sql(api, "SELECT COUNT(*) AS n FROM shop.orders"))[0].n, 2);
    const grouped = await sql(api, "SELECT ref, COUNT(*) AS n FROM shop.orders GROUP BY ref");
    assert.deepEqual(grouped, [{ ref: "A", n: 2 }]);
  });
  cli("backup", live, backup);
  check(backup, 2);
  console.log("1  Baseline and offline backup verified");
  await serve(live, async (api, http) => {
    const app = await session(http, "checkout", appPassword);
    const second = await session(http, "admin", pw);
    const before = await sql(app, oldRead);
    await app(expand, "DENIED");
    await api(
      migration(2, "wrong_kind", "UPDATE shop.orders SET ref='Z' WHERE id=2"),
      "INVALID",
    );
    assert.equal((await get(app, 2)).ref, "A");
    await api(enforce, "MIGRATION_MISMATCH");
    const attempts = await Promise.all([api(expand), second(expand)]);
    assert.deepEqual(attempts.map((r) => r.applied).sort(), [false, true]);
    await api(
      { ...expand, statements: expand.statements.map((s) => s + " ") },
      "MIGRATION_MISMATCH",
    );
    assert.deepEqual(await sql(app, oldRead), before);
    assert.equal((await get(app, 1)).delivery, "standard");
    await sql(app, "INSERT INTO shop.orders(id,ref) VALUES(3,'C')");
    assert.equal((await get(app, 3)).delivery, "standard");
    await sql(app, "UPDATE shop.orders SET delivery='express' WHERE id=1");
    await sql(app, "UPDATE shop.orders SET legacy_note='fallback' WHERE id=1");
    assert.equal((await sql(app, newRead))[0].delivery, "express");
    console.log(
      "2  Two deployers, permission and checksum gates, old/new clients and app fallback verified",
    );
    await validate(api, "failed");
    await api(enforce, "DUPLICATE_KEY");
    assert.ok(
      !Object.hasOwn((await api({ op: "describe", table })).fields, "reviewed"),
    );
    await ledger(api, 2);
    console.log(
      "3  Duplicate blocked validation and publication, no partial column or ledger entry",
    );
  });
  await serve(
    live,
    async (api, http) => {
      assert.equal((await api(expand)).applied, false);
      await ledger(api, 2);
      assert.equal((await get(api, 1)).legacy_note, "fallback");
      const app = await session(http, "checkout", appPassword);
      await sql(app, "UPDATE shop.orders SET ref='B' WHERE id=2");
      await validate(api, "completed");
      await ledger(api, 2);
      assert.equal((await api(enforce)).applied, true);
      await app(
        { op: "insert", table, row: { id: 4, ref: "A" } },
        "DUPLICATE_KEY",
      );
      assert.equal((await get(app, 2)).reviewed, 0);
      console.log(
        "4  Restart, identical replay, reference repair and enforced uniqueness verified",
      );
    },
    true,
  ); // Kill only our test child after the acknowledged migration, before checkpoint.
  await serve(live, async (api, http) => {
    await ledger(api, 3);
    const app = await session(http, "checkout", appPassword);
    assert.equal((await api(enforce)).applied, false);
    assert.equal((await get(app, 2)).ref, "B");
    await app(
      { op: "insert", table, row: { id: 4, ref: "A" } },
      "DUPLICATE_KEY",
    );
    console.log(
      "   Process kill after v3 recovered schema, data, enforcement and ledger",
    );
    // This is a separate release gate. Only disposable data is discarded.
    assert.equal((await api(contract)).applied, true);
    assert.ok(
      !Object.hasOwn(
        (await api({ op: "describe", table })).fields,
        "legacy_note",
      ),
    );
    await app({ op: "sql", sql: oldRead }, "INVALID");
    assert.equal((await sql(app, newRead))[0].delivery, "express");
    await api({ op: "checkpoint" });
    await ledger(api, 4);
    console.log(
      "5  Contract broke the retired client as expected, current client passed",
    );
  });
  check(live, 3);
  await serve(live, async (api) => {
    for (const step of [initial, expand, enforce, contract])
      assert.equal((await api(step)).applied, false);
    await ledger(api, 4);
    assert.equal((await get(api, 1)).delivery, "express");
    assert.equal((await get(api, 3)).ref, "C");
  });
  cli("backup", backup, restore);
  check(restore, 2);
  await serve(restore, async (api, http) => {
    const app = await session(http, "checkout", appPassword);
    await ledger(api, 1);
    assert.equal((await sql(app, oldRead))[0].legacy_note, "keep");
    assert.equal(await get(app, 3), null);
    assert.equal((await api(expand)).applied, true);
    assert.equal((await get(app, 1)).delivery, "standard");
  });
  check(backup, 2);
  check(live, 3);
  console.log(
    "6  Reopen and independent restore verified. Restore lacks order 3 and post-backup edits.",
  );
} finally {
  rmSync(root, { recursive: true, force: true, maxRetries: 5 });
}

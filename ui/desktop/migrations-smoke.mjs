// End-to-end worker protocol checks. The store and backups are disposable.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync, existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";

const suite = resolve(process.argv[2]);
const suffix = process.platform === "win32" ? ".exe" : "";
const root = mkdtempSync(join(tmpdir(), "studio-migration-tests-"));
const folder = join(root, "shop"),
  password = randomUUID();
const env = { PATH: "" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
const options = { windowsHide: true, encoding: "utf8", env };
const call = (action, plan, args = {}, expected) => {
  const request = {
    folder,
    password,
    action,
    plan: JSON.stringify(plan),
    approval: "",
    ...args,
  };
  const proc = spawnSync(join(suite, "studio-migrations" + suffix), [], {
    ...options,
    input: JSON.stringify(request),
  });
  const reply = JSON.parse(proc.stdout);
  if (expected) {
    assert.equal(proc.status, 1);
    assert.match(reply.error, expected);
  } else assert.equal(proc.status, 0, reply.error);
  return reply;
};
const create = {
  version: 1,
  name: "schema",
  statements: [
    "CREATE DATABASE shop",
    "CREATE TABLE shop.orders(id INT PRIMARY KEY, label TEXT)",
  ],
};
const add = {
  version: 2,
  name: "delivery",
  statements: [
    "ALTER TABLE shop.orders ADD COLUMN delivery TEXT NOT NULL DEFAULT 'standard'",
    "CREATE INDEX by_delivery ON shop.orders(delivery)",
  ],
};
const plan = [create, add];
const backup = join(root, "backup");
try {
  execFileSync(join(suite, "pulsedb" + suffix), ["init", folder], {
    ...options,
    env: { ...options.env, PULSE_PASSWORD: password },
  });
  call("preview", add, {}, /Expected version 1/);
  call("preview", { ...create, op: "insert" }, {}, /migrate commands/);
  call(
    "simulate",
    [create, { ...add, statements: ["DROP TABLE shop.missing"] }],
    {},
    /v2/,
  );
  const a = call("simulate", plan);
  assert.equal(a.report.length, 2);
  assert.match(a.report[1].changes.join(" "), /delivery/);
  assert.equal(call("history", []).history.length, 0);
  call("apply", plan, { backup }, /Missing approval/);
  call("apply", create, { approval: a.approval, backup }, /changed/);
  call(
    "apply",
    plan,
    { approval: a.approval, backup: join(folder, "nested") },
    /outside/,
  );
  assert.equal(existsSync(backup), false);
  const partial = call("simulate", create);
  const first = call("apply", create, { approval: partial.approval, backup });
  assert.equal(first.history.length, 1);
  assert.equal(call("history", [], { folder: backup }).history.length, 0);
  assert.deepEqual(
    call("preview", plan).pending.map((v) => v.version),
    [2],
  );
  call("preview", { ...create, name: "changed" }, {}, /differs/);
  const backup2 = join(root, "backup2");
  call("apply", plan, { approval: a.approval, backup: backup2 }, /changed/);
  const fresh = call("simulate", plan);
  call("apply", plan, { approval: fresh.approval, backup }, /unused/);
  assert.equal(
    call("apply", plan, { approval: fresh.approval, backup: backup2 }).history
      .length,
    2,
  );
  assert.equal(call("preview", plan).pending.length, 0);
  assert.equal(call("history", [], { folder: backup2 }).history.length, 1);
  // A populated source must survive a constraint failure and get a verified backup.
  const seeded = join(root, "retail");
  for (const command of ["init", "seed"]) {
    execFileSync(join(suite, "pulsedb" + suffix), [command, seeded], {
      ...options,
      env: { ...env, PULSE_PASSWORD: password },
    });
  }
  const store = { folder: seeded };
  const initial = call("history", [], store);
  const version = initial.history.length + 1;
  const delivery = {
    version,
    name: "shipping",
    statements: [
      "ALTER TABLE retail.orders ADD COLUMN shipping TEXT NOT NULL DEFAULT 'standard'",
    ],
  };
  const trial = call("simulate", delivery, store);
  assert.ok(trial.stats.rows > 0);
  assert.equal(trial.report[0].rows, initial.stats.rows);
  const invalid = {
    ...delivery,
    statements: [
      "ALTER TABLE retail.orders ADD CONSTRAINT uq_status UNIQUE (status)",
    ],
  };
  call("simulate", invalid, store, /DUPLICATE_KEY/);
  assert.deepEqual(call("history", [], store), initial);
  const copy = join(root, "original");
  const applied = call("apply", delivery, {
    ...store,
    approval: trial.approval,
    backup: copy,
  });
  assert.equal(applied.stats.rows, initial.stats.rows);
  assert.equal(applied.history.length, version);
  assert.deepEqual(
    call("history", [], { folder: copy }).history,
    initial.history,
  );
  console.log("Migration worker checks passed");
} finally {
  rmSync(root, { recursive: true, force: true, maxRetries: 5 });
}

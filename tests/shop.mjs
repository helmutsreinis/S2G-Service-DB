// Acceptance tests for examples/shop. Every scenario runs on a disposable
// loopback store created by the launcher and deleted afterwards.
//
//   node tests/shop.mjs target/release/pulsedb[.exe]
//
// Optional: SHOP_ONLY=oversell,webhooks,... runs a subset. SHOP_RESULTS=path
// also writes the summary as JSON. SHOP_CHECKOUT=transaction runs the site on
// the original multi-request checkout instead of the atomic batch.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { execFileSync, spawn } from "node:child_process";
import { closeSync, mkdtempSync, openSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { connect, createServer } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { createPool } from "../drivers/node/index.mjs";
import { withShop } from "../examples/shop/launch.mjs";
import { createResilientPool } from "../examples/shop/db.mjs";
import { createCheckout } from "../examples/shop/checkout.mjs";
import { loadCatalogue, startShop } from "../examples/shop/server.mjs";
import { retry, seedRows, stockId } from "../examples/shop/schema.mjs";

const exe = process.argv[2];
const only = process.env.SHOP_ONLY?.split(",");
const wanted = (name) => !only || only.includes(name);
const now = () => performance.now();
const round = (x) => Math.round(x * 10) / 10;
const seedData = seedRows();
const price = (id) =>
  seedData["shop.products"].find((p) => p.id === id).price_cents;
const seededStock = new Map(
  seedData["shop.stock"].map((s) => [s.id, s.available]),
);

const mode = process.env.SHOP_CHECKOUT || "atomic";
const summary = { engine: exe, node: process.version, checkout: mode, tests: {}, latency: [] };
const failures = [];
async function scenario(name, fn) {
  if (!wanted(name)) return;
  const began = now();
  process.stdout.write(`\n== ${name}\n`);
  try {
    const detail = await fn();
    summary.tests[name] = {
      outcome: "pass",
      seconds: round((now() - began) / 1000),
      ...detail,
    };
    console.log(`PASS ${name}`, JSON.stringify(detail ?? {}));
  } catch (error) {
    failures.push(name);
    summary.tests[name] = {
      outcome: "FAIL",
      seconds: round((now() - began) / 1000),
      error: String(error?.message ?? error).slice(0, 600),
    };
    console.log(`FAIL ${name}`, error);
  }
}

function percentiles(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const at = (p) =>
    sorted.length
      ? round(sorted[Math.min(sorted.length, Math.ceil((p / 100) * sorted.length)) - 1])
      : null;
  return { n: sorted.length, p50: at(50), p95: at(95), p99: at(99), max: at(100) };
}
async function post(url, input, origin = url) {
  const start = now();
  const response = await fetch(url + "/api/checkout", {
    method: "POST",
    headers: { origin, "Content-Type": "application/json" },
    body: JSON.stringify(input),
  });
  const text = await response.text();
  return {
    id: input.id,
    status: response.status,
    body: text ? JSON.parse(text) : {},
    ms: now() - start,
  };
}
const order = (location, items) => ({
  id: randomUUID(),
  location,
  items: items.map(([id, qty]) => ({ id, qty, cents: price(id) })),
});
const setStock = (admin, product, location, available) =>
  admin({
    op: "update",
    table: "shop.stock",
    id: stockId(product, location),
    row: { available },
  });
const stockOf = async (admin, product, location) =>
  (await admin({ op: "get", table: "shop.stock", id: stockId(product, location) }))
    .available;
const all = (admin, table) =>
  admin({ op: "sql", sql: `SELECT * FROM shop.${table} LIMIT 10000` });
async function until(check, label, timeoutMs = 30000, stepMs = 50) {
  const start = now();
  for (;;) {
    const value = await check();
    if (value) return value;
    assert.ok(now() - start < timeoutMs, "Timed out waiting for " + label);
    await sleep(stepMs);
  }
}

// Whole-store consistency: every order is complete and stock adds up.
async function verifyStore(admin, { overrides = new Map() } = {}) {
  const [orders, lines, requests, stock] = await Promise.all(
    ["orders", "order_lines", "payment_requests", "stock"].map((t) => all(admin, t)),
  );
  const byOrder = new Map(orders.map((o) => [o.id, { order: o, lines: [] }]));
  for (const line of lines) {
    assert.ok(byOrder.has(line.orderid), "order line without an order");
    byOrder.get(line.orderid).lines.push(line);
  }
  const requested = new Map(requests.map((r) => [r.id, r]));
  const sold = new Map();
  for (const { order: o, lines: own } of byOrder.values()) {
    const cart = JSON.parse(o.cart);
    assert.deepEqual(
      own.map((l) => ({ id: l.productid, qty: l.quantity, cents: l.unit_cents }))
        .sort((a, b) => a.id - b.id),
      cart.lines,
      "order lines differ from the cart of " + o.id,
    );
    const total = own.reduce((n, l) => n + l.quantity * l.unit_cents, 0);
    assert.equal(o.total_cents, total, "order total differs from its lines");
    assert.equal(requested.get(o.id)?.cents, total, "missing payment request");
    for (const l of own) {
      const key = stockId(l.productid, o.locationid);
      sold.set(key, (sold.get(key) ?? 0) + l.quantity);
    }
  }
  assert.equal(requests.length, orders.length, "payment request without order");
  for (const row of stock) {
    assert.ok(row.available >= 0, "negative stock on row " + row.id);
    const start = overrides.get(row.id) ?? seededStock.get(row.id);
    assert.equal(
      start - row.available,
      sold.get(row.id) ?? 0,
      `stock row ${row.id}: decrement does not match order lines`,
    );
  }
  return { orders: orders.length, lines: lines.length, byOrder };
}

// ---------------------------------------------------------------- scenarios

async function permissions(ctx) {
  const denied = (promise) => assert.rejects(promise, { code: "DENIED" });
  const { catalog, checkout, ops } = ctx.dbs;
  const payments = ctx.pool("payments", { size: 1 });
  const row = { id: randomUUID(), locationid: 1, cart: "{}", total_cents: 1, placed: "x", customer: "x" };
  // Catalogue reader: no writes, no hidden columns, no order data.
  await denied(catalog.run({ op: "update", table: "shop.stock", id: 1, row: { available: 999 } }));
  await denied(catalog.run({ op: "insert", table: "shop.orders", row }));
  await denied(catalog.run({ op: "delete", table: "shop.products", id: 1 }));
  await denied(catalog.sql("SELECT cost_cents FROM shop.products LIMIT 1"));
  await denied(catalog.sql("SELECT id FROM shop.products WHERE supplier_note = 'x'"));
  await denied(catalog.sql("SELECT id FROM shop.products ORDER BY cost_cents"));
  await denied(catalog.run({ op: "get", table: "shop.products", id: 1, select: ["cost_cents"] }));
  await denied(catalog.getMany("shop.products", [1], ["id", "supplier_note"]));
  await denied(catalog.sql("SELECT id FROM shop.orders LIMIT 1"));
  await denied(catalog.sql("SELECT reorder_at FROM shop.stock LIMIT 1"));
  const [visible] = await catalog.sql("SELECT * FROM shop.products LIMIT 1");
  assert.deepEqual(Object.keys(visible).sort(), [
    "categoryid", "description", "id", "name", "price_cents", "sku",
  ]);
  // Checkout: no audit, no migrations, no price or reorder edits.
  await denied(checkout.run({ op: "audit" }));
  await denied(checkout.run({ op: "migrate", version: 3, name: "sneaky", statements: ["CREATE TABLE shop.x (id INT PRIMARY KEY)"] }));
  await denied(checkout.sql("CREATE TABLE shop.y (id INT PRIMARY KEY)"));
  await denied(checkout.run({ op: "update", table: "shop.products", id: 1, row: { price_cents: 1 } }));
  await denied(checkout.run({ op: "update", table: "shop.stock", id: 1, row: { reorder_at: 0 } }));
  await denied(checkout.run({ op: "delete", table: "shop.orders", id: row.id }));
  await denied(checkout.sql("SELECT cost_cents FROM shop.products LIMIT 1"));
  await denied(checkout.sql("SELECT id FROM shop.payments LIMIT 1"));
  await denied(checkout.sql("SELECT id FROM shop.order_lines LIMIT 1"));
  await denied(checkout.run({ op: "write_stats" }));
  await denied(checkout.run({ op: "delivery_history" }));
  await denied(checkout.run({ op: "save_hook", name: "evil", revision: 0, config: {} }));
  // Payment callback and ops accounts stay in their lanes too.
  await denied(payments.sql("SELECT id FROM shop.orders LIMIT 1"));
  await denied(payments.run({ op: "update", table: "shop.payments", id: "x", row: { status: "refunded" } }));
  await denied(ops.run({ op: "insert", table: "shop.orders", row }));
  await denied(ops.run({ op: "delivery_history" }));
  await denied(ops.sql("SELECT cost_cents FROM shop.products LIMIT 1"));
  // Monitoring grant: aggregates for ops only, and nothing administrative.
  const monitor = await ops.monitor();
  assert.equal(monitor.halted, false);
  assert.ok("deliveries" in monitor && "audit_export" in monitor && "automatic" in monitor);
  await denied(ops.run({ op: "write_stats" }));
  await denied(ops.run({ op: "audit" }));
  await denied(catalog.run({ op: "monitor" }));
  await denied(checkout.run({ op: "monitor" }));
  // Atomic batches and guarded decrements obey the same grants.
  const step = { op: "insert", table: "shop.orders", row };
  await denied(checkout.atomic([{ op: "guard", table: "shop.products", id: 1, equals: { cost_cents: 1 } }, step]));
  await denied(checkout.atomic([step, { op: "insert", table: "shop.payments", row: { id: row.id, status: "captured", cents: 1, delivery: "d", recorded: "r" } }]));
  await denied(checkout.atomic([step, { op: "update", table: "shop.products", id: 1, row: { price_cents: 1 } }]));
  await denied(checkout.atomic([step, { op: "decrement", table: "shop.stock", id: 1, column: "reorder_at", amount: 1 }]));
  await denied(catalog.run({ op: "decrement", table: "shop.stock", id: 1, column: "available", amount: 1 }));
  await denied(catalog.atomic([{ op: "decrement", table: "shop.stock", by: { productid: 1, locationid: 1 }, column: "available", amount: 1 }]));
  assert.equal(await ctx.admin({ op: "get", table: "shop.orders", id: row.id }), null, "a refused batch left its order behind");
  // The denials are on the audit trail.
  const trail = await ctx.admin({ op: "audit", user: ctx.users.checkout, outcome: "denied" });
  assert.ok(trail.some((e) => e.action === "migrate"));
  assert.equal(await stockOf(ctx.admin, 1, 1), seededStock.get(1));
  return { checks: 40, auditedDenials: trail.length };
}

// Since 4023056 the server replaces server.der by rename at startup. On
// Windows that fails if any process has the file open, and the server exits.
// Uses its own throwaway store.
async function startWhileCertificateIsOpen() {
  const tmp = mkdtempSync(join(tmpdir(), "pulse-shop-der-"));
  const dir = join(tmp, "store");
  const env = { PATH: "", PULSE_PASSWORD: randomUUID(), PULSE_SHUTDOWN_STDIN: "1" };
  if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
  const serve = async () => {
    const child = spawn(exe, ["serve", dir], { env, windowsHide: true, stdio: ["pipe", "pipe", "pipe"] });
    let err = "";
    child.stderr.on("data", (d) => (err += d));
    const started = await Promise.race([
      once(child.stdout, "data").then(() => true),
      once(child, "exit").then(() => false),
    ]);
    if (!started) return "failed (" + err.trim().split("\n")[0] + ")";
    child.stdin.end("shutdown\n");
    await once(child, "exit");
    return "started";
  };
  try {
    execFileSync(exe, ["init", dir], { env, windowsHide: true });
    assert.equal(await serve(), "started");
    const fd = openSync(join(dir, "server.der"), "r");
    let held;
    try {
      held = await serve();
    } finally {
      closeSync(fd);
    }
    assert.equal(await serve(), "started");
    return held === "started"
      ? "RESOLVED (server starts while a client has server.der open)"
      : "confirmed (" + held + ")";
  } finally {
    rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
  }
}

// Engine limits the brief asked to confirm or refute. A probe that starts
// succeeding means a later engine iteration closed the gap.
async function findings(ctx) {
  const { admin } = ctx;
  const status = {};
  const sqlFails = async (name, sql, params = {}) => {
    try {
      await admin({ op: "sql", sql, params });
      status[name] = "RESOLVED (statement now accepted)";
    } catch (error) {
      status[name] = `confirmed (${error.code}: ${error.message})`;
    }
  };
  await sqlFails("conditional update", "UPDATE shop.stock SET available = 1 WHERE id = 1 AND available >= 1");
  await sqlFails("arithmetic update", "UPDATE shop.stock SET available = available - 1 WHERE id = 1");
  await sqlFails("update by non-key predicate", "UPDATE shop.stock SET available = 5 WHERE productid = 1");
  await sqlFails("unguarded increment (restock)", "UPDATE shop.stock SET available = available + 1 WHERE id = 1");
  // New in 4023056: guarded decrement, by primary key and by complete index key.
  const accepts = async (name, sql, params, expected) => {
    try {
      const result = await admin({ op: "sql", sql, params });
      assert.deepEqual(result, expected, name);
      status[name] = "RESOLVED (" + JSON.stringify(result) + ")";
    } catch (error) {
      if (error.code === "ERR_ASSERTION") throw error;
      status[name] = `confirmed (${error.code}: ${error.message})`;
    }
  };
  const GUARDED = "UPDATE shop.stock SET available = available - @q WHERE ";
  await accepts("guarded decrement by primary key", GUARDED + "id = @k AND available >= @q", { q: 1, k: 1 }, { affected: 1 });
  await accepts("guarded decrement by index key", GUARDED + "productid = @p AND locationid = @l AND available >= @q", { q: 1, p: 1, l: 1 }, { affected: 1 });
  await accepts("guarded decrement refuses when short", GUARDED + "id = @k AND available >= @q", { q: 1000000, k: 1 }, { affected: 0 });
  await setStock(admin, 1, 1, seededStock.get(1));
  await sqlFails("scalar subquery", "SELECT id FROM shop.products WHERE id = (SELECT productid FROM shop.stock WHERE id = 1)");
  await sqlFails("LIKE search", "SELECT id FROM shop.products WHERE name LIKE '%oak%'");
  await sqlFails("IN list", "SELECT id FROM shop.products WHERE id IN (1,2)");
  await sqlFails("OR predicate", "SELECT id FROM shop.products WHERE id = 1 OR id = 2");
  await sqlFails("OFFSET paging", "SELECT id FROM shop.products ORDER BY id LIMIT 2 OFFSET 2");
  await sqlFails("ORDER BY unprojected column", "SELECT name FROM shop.products ORDER BY price_cents LIMIT 2");
  await sqlFails("HAVING", "SELECT locationid, COUNT(*) AS n FROM shop.orders GROUP BY locationid HAVING COUNT(*) > 0");
  await sqlFails("second join", "SELECT o.id AS id, p.name AS name FROM shop.orders o JOIN shop.order_lines l ON o.id = l.orderid JOIN shop.products p ON l.productid = p.id");
  assert.equal(await stockOf(admin, 1, 1), seededStock.get(1));

  // Index use for the two lookups the shop depends on.
  const explain = (sql, params) => admin({ op: "sql", sql: "EXPLAIN " + sql, params });
  const stockPlan = await explain("SELECT id, available FROM shop.stock WHERE productid = @p AND locationid = @l", { p: 1, l: 1 });
  assert.equal(stockPlan.access, "productid,locationid");
  const linePlan = await explain("SELECT id, productid, quantity, unit_cents FROM shop.order_lines WHERE orderid = @id", { id: "x" });
  assert.equal(linePlan.access, "orderid");
  // A scan on the unindexed price column cannot diagnose range support.
  const rangePlan = await explain("SELECT id FROM shop.products WHERE id >= 2 AND id < 5");
  status["bounded primary key range"] = rangePlan.method ?? rangePlan.access;
  const listPlan = await explain("SELECT id FROM shop.stock WHERE productid IN (1,2,3) AND locationid = 1");
  status["composite IN plan"] = `access=${listPlan.access}, probes=${listPlan.probes ?? 0}`;

  // Probe whether the driver preserves values above 2^53.
  const big = "9007199254740993";
  await admin({ op: "sql", sql: `INSERT INTO shop.payments (id,status,cents,delivery,recorded) VALUES ('unsafe','probe',${big},'none','never')` });
  const raw = createPool({ ...ctx.endpoint(), user: ctx.users.payments, password: ctx.passwords.payments, size: 1 });
  try {
    const row = await raw.run({ op: "get", table: "shop.payments", id: "unsafe" });
    status["driver detects unsafe integers"] =
      String(row.cents) === big
        ? "RESOLVED (exact value returned)"
        : `confirmed (stored ${big}, driver returned ${row.cents} without an error)`;
  } finally {
    raw.close();
  }
  // Sending an unsafe Number is refused before dispatch. A bigint round-trips.
  const payer = ctx.pool("payments", { size: 1 });
  const probe = { status: "probe", delivery: "none", recorded: "never" };
  await assert.rejects(
    payer.run({ op: "insert", table: "shop.payments", row: { id: "unsafe2", cents: 2 ** 53 + 2, ...probe } }),
    { code: "UNSAFE_INTEGER" },
  );
  await payer.run({ op: "insert", table: "shop.payments", row: { id: "unsafe3", cents: 9223372036854775807n, ...probe } });
  const exact = await payer.run({ op: "get", table: "shop.payments", id: "unsafe3" });
  status["driver round-trips a 64-bit integer as bigint"] =
    exact.cents === 9223372036854775807n ? "RESOLVED" : `confirmed (got ${exact.cents})`;
  const overHttp = await admin({ op: "get", table: "shop.payments", id: "unsafe" });
  status["HTTP /api with plain JSON.parse keeps unsafe integers exact"] =
    String(overHttp.cents) === big ? "RESOLVED" : `confirmed (stored ${big}, JSON.parse gave ${overHttp.cents}; documented, needs a lossless parser)`;
  for (const id of ["unsafe", "unsafe3"]) await admin({ op: "delete", table: "shop.payments", id });

  // Duplicate keys have no dedicated error code.
  await admin({ op: "insert", table: "shop.payments", row: { id: "dup", status: "probe", cents: 1, delivery: "d", recorded: "r" } });
  try {
    await admin({ op: "insert", table: "shop.payments", row: { id: "dup", status: "probe", cents: 1, delivery: "d", recorded: "r" } });
    assert.fail("duplicate key accepted");
  } catch (error) {
    status["duplicate key has its own error code"] =
      error.code === "INVALID" ? `confirmed (generic ${error.code}: ${error.message})` : `RESOLVED (${error.code})`;
  }
  await admin({ op: "delete", table: "shop.payments", id: "dup" });

  // Simultaneous logins: the fifth is refused, not queued.
  const crowd = Array.from({ length: 12 }, () =>
    createPool({ ...ctx.endpoint(), user: ctx.users.catalog, password: ctx.passwords.catalog, size: 1 }),
  );
  const logins = await Promise.allSettled(crowd.map((p) => p.ready()));
  crowd.forEach((p) => p.close());
  const refused = logins.filter((r) => r.status === "rejected").map((r) => r.reason?.code);
  status["concurrent logins are queued"] = refused.length
    ? `confirmed (${refused.length} of 12 simultaneous correct logins refused: ${[...new Set(refused)]})`
    : "RESOLVED (12 simultaneous logins accepted)";
  // A larger storm: 100 single-session pools at once.
  const storm = Array.from({ length: 100 }, () =>
    createPool({ ...ctx.endpoint(), user: ctx.users.catalog, password: ctx.passwords.catalog, size: 1 }),
  );
  const stormStart = now();
  const stormed = await Promise.allSettled(storm.map((p) => p.ready()));
  const stormMs = round(now() - stormStart);
  storm.forEach((p) => p.close());
  const stormTally = {};
  for (const r of stormed) {
    const key = r.status === "fulfilled" ? "ok" : r.reason?.code;
    stormTally[key] = (stormTally[key] ?? 0) + 1;
  }
  assert.equal(stormTally.DENIED ?? 0, 0, "a correct password was DENIED under load");
  status["100 simultaneous logins"] = `${JSON.stringify(stormTally)} in ${stormMs} ms`;
  await assert.rejects(
    createPool({ ...ctx.endpoint(), user: ctx.users.catalog, password: "wrong-" + ctx.passwords.catalog, size: 1 }).ready(),
    { code: "DENIED" },
  );

  // Round trips and latency of one single-item checkout on a warm session.
  await setStock(admin, 24, 3, 500);
  await setStock(admin, 23, 3, 500);
  await setStock(admin, 22, 3, 0);
  const pool = ctx.pool("checkout", { size: 1 });
  await pool.ready();
  const serial = {};
  for (const m of ["transaction", "atomic"]) {
    const single = createCheckout(pool, { mode: m });
    const requests = async (fn) => {
      const before = pool.stats().requests;
      await fn();
      return pool.stats().requests - before;
    };
    const oneItem = await requests(() => single.submit(order(3, [[24, 1]])));
    const times = [];
    for (let i = 0; i < 40; i++) {
      const start = now();
      await single.submit(order(3, [[24, 1]]));
      times.push(now() - start);
    }
    const twoItems = await requests(() => single.submit(order(3, [[23, 1], [24, 1]])));
    // New servers identify the failing step in the batch response.
    const soldOut = await requests(() =>
      assert.rejects(single.submit(order(3, [[22, 1]])), { code: "OUT_OF_STOCK" }),
    );
    if (m === "atomic") assert.equal(soldOut, 1);
    serial[m] = { oneItem, twoItems, soldOut, times: percentiles(times) };
    status[`round trips per checkout (${m})`] =
      `${oneItem} for one item, ${twoItems} for two items, ${soldOut} for a sold-out answer; ` +
      `serial single-item checkout p50 ${serial[m].times.p50} ms, p95 ${serial[m].times.p95} ms`;
  }
  const point = [];
  for (let i = 0; i < 40; i++) {
    const start = now();
    await ctx.dbs.catalog.run({ op: "get", table: "shop.products", id: 1, select: ["id", "name", "price_cents"] });
    point.push(now() - start);
  }
  status["audited point read latency (column-restricted account)"] =
    `p50 ${percentiles(point).p50} ms, p95 ${percentiles(point).p95} ms per single-row get`;
  const adminPoint = [];
  for (let i = 0; i < 40; i++) {
    const start = now();
    await admin({ op: "get", table: "shop.products", id: 1 });
    adminPoint.push(now() - start);
  }
  status["same read as administrator over HTTP"] =
    `p50 ${percentiles(adminPoint).p50} ms, p95 ${percentiles(adminPoint).p95} ms`;
  status["startup survives an open server.der"] = await startWhileCertificateIsOpen();
  for (const [k, v] of Object.entries(status)) console.log(`  - ${k}: ${v}`);
  return { status, serial };
}

// Concurrent catalogue reads while a checkout workload runs.
function readers(ctx) {
  let running = true;
  const db = [], http = [];
  const loops = [
    (async () => {
      while (running) {
        const start = now();
        await loadCatalogue(ctx.dbs.catalog);
        db.push(now() - start);
      }
    })(),
    (async () => {
      while (running) {
        const start = now();
        const response = await fetch(ctx.url + "/api/catalogue");
        await response.arrayBuffer();
        assert.equal(response.status, 200);
        http.push(now() - start);
        await sleep(4);
      }
    })(),
  ];
  return async () => {
    running = false;
    await Promise.all(loops);
    return { db: percentiles(db), http: percentiles(http) };
  };
}
const engineCounters = async (admin) => {
  const stats = await admin({ op: "write_stats" });
  return {
    rotations: stats.automatic?.rotations ?? 0,
    retired: stats.automatic?.retired ?? 0,
    exported: stats.audit_export?.through ?? 0,
    exportFailures: stats.audit_export?.worker.failures ?? 0,
    maintenanceErrors:
      (stats.automatic?.rotation.errors ?? 0) + (stats.automatic?.reclamation.errors ?? 0),
    halted: stats.halted,
  };
};
const delta = (after, before) =>
  Object.fromEntries(
    Object.keys(after).map((k) => [k, typeof after[k] === "number" ? after[k] - before[k] : after[k]]),
  );

// Test 1: 100 buyers, 10 units.
async function oversell(ctx) {
  const product = 2, location = 1, units = 10, buyers = 100;
  await setStock(ctx.admin, product, location, units);
  const inputs = Array.from({ length: buyers }, () => order(location, [[product, 1]]));
  const pool0 = ctx.dbs.checkout.stats(), engine0 = await engineCounters(ctx.admin);
  const stopReaders = readers(ctx);
  const began = now();
  const results = await Promise.all(inputs.map((input) => post(ctx.url, input)));
  const elapsed = now() - began;
  const reads = await stopReaders();
  const pool1 = ctx.dbs.checkout.stats(), engine1 = await engineCounters(ctx.admin);
  const placed = results.filter((r) => r.status === 200);
  const soldOut = results.filter((r) => r.status === 409 && r.body.error === "OUT_OF_STOCK");
  const other = results.filter((r) => !placed.includes(r) && !soldOut.includes(r));
  const measured = {
    burstMs: round(elapsed),
    checkout: percentiles(results.map((r) => r.ms)),
    placedOnly: percentiles(placed.map((r) => r.ms)),
    catalogueDb: reads.db,
    catalogueHttp: reads.http,
    conflicts: pool1.conflicts - pool0.conflicts,
    nativeRequests: pool1.requests - pool0.requests,
    engine: delta(engine1, engine0),
  };
  assert.deepEqual(other.map((r) => [r.status, r.body]), [], "unexpected responses");
  assert.equal(placed.length, units);
  assert.equal(soldOut.length, buyers - units);
  assert.equal(new Set(placed.map((r) => r.id)).size, units);
  assert.equal(await stockOf(ctx.admin, product, location), 0);
  const ids = new Set(inputs.map((i) => i.id));
  const orders = (await all(ctx.admin, "orders")).filter((o) => ids.has(o.id));
  assert.deepEqual(orders.map((o) => o.id).sort(), placed.map((r) => r.id).sort());
  const lines = (await all(ctx.admin, "order_lines")).filter((l) => ids.has(l.orderid));
  assert.equal(lines.length, units);
  assert.ok(lines.every((l) => l.quantity === 1 && l.productid === product));
  // Same UUID again: the original order, not a second one.
  const winner = inputs.find((i) => i.id === placed[0].id);
  const again = await post(ctx.url, winner);
  assert.equal(again.status, 200);
  assert.equal(again.body.replay, true);
  assert.equal((await post(ctx.url, { ...winner, location: 2 })).body.error, "KEY_MISMATCH");
  assert.equal((await post(ctx.url, order(location, [[product, 1]]), "https://example.invalid")).status, 403);
  assert.equal((await post(ctx.url, { ...order(location, [[product, 1]]), extra: 1 })).status, 400);
  assert.equal((await post(ctx.url, { ...order(1, [[3, 1]]), items: [{ id: 3, qty: 1, cents: 1 }] })).body.error, "PRICE_CHANGED");
  assert.equal(engine1.halted, false);
  assert.equal(engine1.exportFailures, 0);
  assert.equal(engine1.maintenanceErrors, 0);
  // The outbox pays each winner exactly once and the change feed sees them.
  await until(async () => {
    const paid = (await all(ctx.admin, "payments")).filter((p) => ids.has(p.id));
    return paid.length === units && paid.every((p) => p.status === "captured");
  }, "payments for the winning orders");
  for (const r of placed) assert.equal(ctx.receiver.seen.filter((e) => e.orderId === r.id && e.mode === "ok").length >= 1, true);
  await until(() => {
    const recent = new Set(ctx.site.feed.list().map((o) => o.id));
    return placed.every((r) => recent.has(r.id));
  }, "recent orders from the change feed");
  const receipt = await (await fetch(ctx.url + "/api/orders/" + placed[0].id)).json();
  assert.equal(receipt.payment.status, "captured");
  assert.equal(receipt.lines.length, 1);
  assert.equal((await fetch(ctx.url + "/api/orders/" + randomUUID())).status, 404);
  return measured;
}

// A steadier workload where every order succeeds.
async function sustained(ctx, { orders = 240, concurrency = 24 } = {}) {
  const location = 3, products = [1, 2, 3, 4, 5, 6, 7, 8];
  const overrides = new Map();
  for (const p of products) {
    await setStock(ctx.admin, p, location, 100000);
    overrides.set(stockId(p, location), 100000);
  }
  const inputs = Array.from({ length: orders }, (_, i) => {
    const a = products[i % 8], b = products[(i * 3 + 1) % 8];
    return order(location, a === b ? [[a, 1]] : [[a, 1], [b, 2]]);
  });
  const queue = inputs.slice();
  const pool0 = ctx.dbs.checkout.stats(), engine0 = await engineCounters(ctx.admin);
  const stopReaders = readers(ctx);
  const began = now();
  const results = [];
  await Promise.all(
    Array.from({ length: concurrency }, async () => {
      for (let input; (input = queue.shift()); ) results.push(await post(ctx.url, input));
    }),
  );
  const elapsed = now() - began;
  const reads = await stopReaders();
  const pool1 = ctx.dbs.checkout.stats(), engine1 = await engineCounters(ctx.admin);
  assert.deepEqual(results.filter((r) => r.status !== 200).map((r) => [r.status, r.body]), []);
  assert.equal(engine1.halted, false);
  assert.equal(engine1.exportFailures, 0);
  assert.equal(engine1.maintenanceErrors, 0);
  return {
    overrides,
    measured: {
      orders,
      concurrency,
      totalMs: round(elapsed),
      ordersPerSecond: round((orders / elapsed) * 1000),
      checkout: percentiles(results.map((r) => r.ms)),
      catalogueDb: reads.db,
      catalogueHttp: reads.http,
      conflicts: pool1.conflicts - pool0.conflicts,
      nativeRequests: pool1.requests - pool0.requests,
      engine: delta(engine1, engine0),
    },
  };
}

// Test 2: overlapping two-item carts.
async function multiItem(ctx, overrides) {
  const location = 2, products = [10, 11, 12], units = 15;
  for (const p of products) {
    await setStock(ctx.admin, p, location, units);
    overrides.set(stockId(p, location), units);
  }
  const pairs = [[10, 11], [11, 12], [10, 12]];
  const inputs = Array.from({ length: 60 }, (_, i) => {
    const [a, b] = pairs[i % 3];
    return order(location, [[a, 1 + (i % 2)], [b, 1 + ((i + 1) % 2)]]);
  });
  const pool0 = ctx.dbs.checkout.stats();
  const results = await Promise.all(inputs.map((input) => post(ctx.url, input)));
  const placed = results.filter((r) => r.status === 200);
  const soldOut = results.filter((r) => r.status === 409 && r.body.error === "OUT_OF_STOCK");
  assert.equal(placed.length + soldOut.length, inputs.length, JSON.stringify(results.filter((r) => ![200, 409].includes(r.status)).map((r) => [r.status, r.body])));
  assert.ok(placed.length > 0 && soldOut.length > 0);
  const store = await verifyStore(ctx.admin, { overrides });
  const left = {};
  for (const input of inputs) {
    const found = store.byOrder.get(input.id);
    const ok = placed.some((r) => r.id === input.id);
    assert.equal(!!found, ok, "response and stored order disagree");
    if (found) assert.equal(found.lines.length, 2);
  }
  for (const p of products) left[p] = await stockOf(ctx.admin, p, location);
  return {
    placed: placed.length,
    soldOut: soldOut.length,
    stockLeft: left,
    conflicts: ctx.dbs.checkout.stats().conflicts - pool0.conflicts,
    checkout: percentiles(results.map((r) => r.ms)),
  };
}

// A byte relay that can swallow one reply or go dark, to lose a COMMIT reply.
async function startRelay(target) {
  let drop = false, thenDark = false, dark = false;
  const server = createServer((client) => {
    if (dark) return client.destroy();
    const upstream = connect(target(), "127.0.0.1");
    const stop = () => {
      client.destroy();
      upstream.destroy();
    };
    for (const socket of [client, upstream]) {
      socket.on("error", stop);
      socket.on("close", stop);
    }
    client.pipe(upstream);
    upstream.on("data", (chunk) => {
      if (drop) {
        drop = false;
        dark = thenDark;
        stop();
      } else client.write(chunk);
    });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return {
    port: server.address().port,
    dropNextReply(goDark = false) {
      drop = true;
      thenDark = goDark;
    },
    revive() {
      dark = false;
    },
    close: () => server.close(),
  };
}

// Test 3: the COMMIT reply never arrives.
async function lostReply(ctx, overrides) {
  const relay = await startRelay(() => ctx.ports().native);
  const viaRelay = createResilientPool({
    endpoint: () => ({ port: relay.port, certificate: ctx.endpoint().certificate }),
    user: ctx.users.checkout,
    password: ctx.passwords.checkout,
    size: 1,
    reconnectMs: 200,
  });
  let arm = null;
  // Drop exactly the reply that decides the order: COMMIT's, or the atomic
  // batch's single reply.
  const lossy = {
    ...viaRelay,
    atomic: (commands, operationId) => {
      if (arm) {
        relay.dropNextReply(arm === "dark");
        arm = null;
      }
      return viaRelay.atomic(commands, operationId);
    },
    transaction: (fn) =>
      viaRelay.transaction(async (tx) => {
        const result = await fn(tx);
        if (arm) {
          relay.dropNextReply(arm === "dark");
          arm = null;
        }
        return result;
      }),
  };
  await setStock(ctx.admin, 20, 1, 50);
  overrides.set(stockId(20, 1), 50);
  const site2 = await startShop({
    catalogDb: ctx.dbs.catalog,
    checkoutDb: lossy,
    opsDb: ctx.dbs.ops,
    checkoutOptions: { mode, unknownAttempts: 2, unknownBackoffMs: 40 },
  });
  try {
    await viaRelay.ready();
    // (a) Reply lost once. The rerun with the same UUID finds the order.
    const first = order(1, [[20, 2]]);
    arm = "once";
    const a = await post(site2.url, first);
    assert.equal(a.status, 200);
    assert.equal(a.body.replay, true, "the rerun must find the committed order");
    assert.equal(site2.checkout.stats().unknown, 1);
    assert.equal(await stockOf(ctx.admin, 20, 1), 48);
    // (b) Reply lost and the database stays unreachable: "being verified".
    const second = order(1, [[20, 3]]);
    arm = "dark";
    const b = await post(site2.url, second);
    assert.equal(b.status, 202, "an unknown outcome must not be reported as failed");
    assert.equal(b.body.status, "VERIFYING");
    // The commit did land. A customer told "failed" would have bought twice.
    assert.equal(await stockOf(ctx.admin, 20, 1), 45);
    relay.revive();
    const c = await post(site2.url, second);
    assert.equal(c.status, 200);
    assert.equal(c.body.replay, true);
    assert.equal(await stockOf(ctx.admin, 20, 1), 45);
    // (c) Nothing reachable and nothing sent: retryable, and not placed.
    const third = order(1, [[20, 1]]);
    relay.dropNextReply(true);
    await viaRelay.sql("SELECT id FROM shop.orders WHERE id = @id", { id: third.id }).catch(() => {});
    const d = await post(site2.url, third);
    assert.equal(d.status, 503);
    assert.equal(d.body.status, "UNAVAILABLE");
    assert.equal(await stockOf(ctx.admin, 20, 1), 45);
    relay.revive();
    for (const [input, lines] of [[first, 1], [second, 1], [third, 0]]) {
      const rows = (await all(ctx.admin, "orders")).filter((o) => o.id === input.id);
      assert.equal(rows.length, lines);
      const requests = (await all(ctx.admin, "payment_requests")).filter((r) => r.id === input.id);
      assert.equal(requests.length, lines);
    }
    await verifyStore(ctx.admin, { overrides });
    return { ...site2.checkout.stats(), driverUnknown: viaRelay.stats().unknown };
  } finally {
    await site2.close();
    viaRelay.close();
    relay.close();
  }
}

// Test 5: failing, slow and forgetful receiver, then dead letters.
async function webhooks(ctx) {
  const { admin, receiver } = ctx;
  // The default breaker opens after 5 failures for 30 s. Keep the test quick.
  const workspace = await admin({ op: "webhook_workspace", workers_only: true });
  await admin({
    op: "set_delivery_policy",
    confirm: true,
    limits: {
      ...workspace.queue.limits,
      hosts: { fixture: { rps: 1000, burst: 100, failures: 100, cooldown_ms: 100 } },
    },
  });
  // Attempt 1 fails, 2 times out, 3 is processed but its answer is lost.
  receiver.setBehaviour(({ attempt }) => ["fail", "timeout", "lost-ack"][attempt - 1]);
  const inputs = Array.from({ length: 6 }, (_, i) => order(1, [[5 + i, 1]]));
  const began = now();
  for (const r of await Promise.all(inputs.map((i) => post(ctx.url, i)))) assert.equal(r.status, 200);
  const receipt = await (await fetch(ctx.url + "/api/orders/" + inputs[0].id)).json();
  assert.equal(receipt.payment.status, "pending");
  const history = () => admin({ op: "delivery_history" });
  await until(async () => (await history()).counts.delivered === 6, "six delivered payment requests", 60000, 200);
  const deliveredMs = now() - began;
  const ids = new Set(inputs.map((i) => i.id));
  for (const id of ids) {
    const seen = receiver.seen.filter((e) => e.orderId === id);
    assert.deepEqual(seen.map((e) => e.mode), ["fail", "timeout", "lost-ack", "ok"]);
    assert.equal(new Set(seen.map((e) => e.delivery)).size, 1, "Idempotency-Key changed between attempts");
    assert.ok(receiver.charges.has(id));
  }
  assert.equal(receiver.stats().charged, 6, "each order must be charged exactly once");
  assert.equal(receiver.stats().duplicates, 6);
  let payments = await all(admin, "payments");
  assert.equal(payments.length, 6);
  assert.ok(payments.every((p) => ids.has(p.id) && p.status === "captured"));

  // Dead letters: a non-retryable answer, then an operator replay.
  receiver.setBehaviour(() => "reject");
  const dead = [order(2, [[1, 1]]), order(2, [[2, 1]])];
  for (const input of dead) assert.equal((await post(ctx.url, input)).status, 200);
  const letters = await until(async () => {
    const h = await admin({ op: "delivery_history", status: "dead_letter" });
    return h.records.length === 2 && h;
  }, "two dead letters");
  assert.ok(letters.records.every((r) => r.code === 422));
  assert.equal((await all(admin, "payments")).length, 6);
  const ops = await (await fetch(ctx.url + "/api/ops")).json();
  assert.equal(ops.webhooks.deadLetters, 2);
  receiver.setBehaviour(null);
  for (const record of letters.records)
    // An administrative write can lose a race with a concurrent commit.
    assert.equal(await retry(() => admin({ op: "replay_hook", delivery: record.id, confirm: true, replays: record.replays ?? 0 })), true);
  await until(async () => (await history()).counts.delivered === 8, "replayed deliveries");
  payments = await all(admin, "payments");
  assert.equal(payments.length, 8);
  assert.equal(receiver.stats().charged, 8);
  assert.equal(receiver.charges.size, 8);
  const final = await history();
  assert.deepEqual(final.counts, { delivered: 8 });

  // Exhausted retries also end as a replayable dead letter.
  const saved = (await admin({ op: "webhook_workspace" })).hooks.find((h) => h.id === "payment_requests").hook;
  await admin({ op: "save_hook", name: "payment_requests", revision: saved.revision, replace: true, config: (await import("../examples/shop/schema.mjs")).hookConfig({ timeout_ms: 400, max_attempts: 2, delay_s: 1 }) });
  receiver.setBehaviour(() => "fail");
  const exhausted = order(3, [[3, 1]]);
  assert.equal((await post(ctx.url, exhausted)).status, 200);
  const spent = await until(async () => {
    const h = await admin({ op: "delivery_history", status: "dead_letter" });
    return h.records.length === 1 && h.records[0];
  }, "dead letter after exhausted attempts");
  assert.equal(spent.attempts, 2);
  receiver.setBehaviour(null);
  await admin({ op: "replay_hook", delivery: spent.id, confirm: true, replays: spent.replays ?? 0 });
  await until(async () => (await history()).counts.delivered === 9, "replay after exhaustion");
  assert.equal(receiver.stats().charged, 9);
  return {
    retryPathSeconds: round(deliveredMs / 1000),
    receiverRequests: receiver.stats().requests,
    charged: receiver.stats().charged,
    duplicatesIgnored: receiver.stats().duplicates,
    deadLettersReplayed: 3,
  };
}

// Test 4: SIGKILL in the middle of a burst.
async function crash(ctx) {
  const inputs = Array.from({ length: 120 }, (_, i) =>
    order(1 + (i % 3), [[1 + (i % 12), 1], [13 + (i % 11), 1 + (i % 2)]]),
  );
  const pendingResults = Promise.all(inputs.map((input) => post(ctx.url, input)));
  await until(() => ctx.site.checkout.stats().placed >= 12, "the burst to get going", 20000, 2);
  const killedAfter = ctx.site.checkout.stats().placed;
  const t0 = now();
  await ctx.restart({ kill: true });
  const restartMs = now() - t0;
  const results = await pendingResults;
  const tally = {};
  for (const r of results) {
    const key = r.status + " " + (r.body.status ?? r.body.error);
    tally[key] = (tally[key] ?? 0) + 1;
  }
  console.log("  responses", tally, "placed before kill", killedAfter);
  // Complete or absent, never partial.
  let store = await verifyStore(ctx.admin);
  const ok = results.filter((r) => r.status === 200);
  for (const r of ok) assert.ok(store.byOrder.has(r.id), "a confirmed order vanished");
  const open = results.filter((r) => r.status !== 200);
  for (const r of open)
    assert.ok([202, 503].includes(r.status), "unexpected answer " + r.status + JSON.stringify(r.body));
  const landedUnconfirmed = open.filter((r) => store.byOrder.has(r.id)).length;
  // The customer retries the same order. No duplicates, every one resolves.
  const retried = await Promise.all(open.map((r) => post(ctx.url, inputs.find((i) => i.id === r.id))));
  assert.deepEqual([...new Set(retried.filter((r) => r.status !== 200).map((r) => r.status + " " + (r.body.reason ?? r.body.error)))], []);
  assert.equal(retried.filter((r) => r.body.replay).length, landedUnconfirmed);
  store = await verifyStore(ctx.admin);
  assert.equal(store.orders, inputs.length);
  assert.equal(store.lines, inputs.length * 2);
  // The outbox survived the crash: every order is paid exactly once.
  await until(async () => (await all(ctx.admin, "payments")).length === inputs.length, "payments after the crash", 60000, 200);
  assert.equal(ctx.receiver.charges.size, inputs.length);
  assert.equal(ctx.receiver.stats().charged, inputs.length);
  const history = await ctx.admin({ op: "delivery_history" });
  assert.deepEqual(history.counts, { delivered: inputs.length });
  return {
    orders: inputs.length,
    committedBeforeKill: killedAfter,
    responses: tally,
    committedButUnconfirmed: landedUnconfirmed,
    restartMs: round(restartMs),
    redeliveredAfterCrash: ctx.receiver.stats().duplicates,
  };
}

// Test 7: what a visitor sees while the database restarts.
async function restartBehaviour(ctx, { kill, downMs }) {
  await setStock(ctx.admin, 24, 3, 50000);
  const known = order(3, [[24, 1]]);
  assert.equal((await post(ctx.url, known)).status, 200);
  const samples = { catalogue: [], checkout: [], receipt: [] };
  const submitted = [];
  let running = true;
  const t0 = now();
  const probe = (name, fn) =>
    (async () => {
      while (running) {
        const start = now();
        let status, note;
        try {
          [status, note] = await fn();
        } catch {
          status = 0;
        }
        samples[name].push({ at: start - t0, ms: now() - start, status, note });
        await sleep(15);
      }
    })();
  const loops = [
    probe("catalogue", async () => {
      const response = await fetch(ctx.url + "/api/catalogue");
      const body = await response.json();
      return [response.status, body.stale ? "stale" : "live"];
    }),
    probe("checkout", async () => {
      const input = order(3, [[24, 1]]);
      const r = await post(ctx.url, input);
      submitted.push({ input, r });
      return [r.status, r.body.status ?? r.body.error];
    }),
    probe("receipt", async () => {
      const response = await fetch(ctx.url + "/api/orders/" + known.id);
      await response.arrayBuffer();
      return [response.status];
    }),
  ];
  await sleep(400);
  const downAt = now() - t0;
  await ctx.restart({ kill, downMs });
  const upAt = now() - t0;
  await sleep(2500);
  running = false;
  await Promise.all(loops);
  const describe = (list) => {
    const during = list.filter((s) => s.at + s.ms >= downAt);
    const degraded = during.filter((s) => s.status !== 200 || s.note === "stale" || s.ms > 250);
    const seen = {};
    for (const s of degraded) {
      const key = s.status + (s.note ? " " + s.note : "") + (s.status === 200 && s.note !== "stale" ? " slow" : "");
      seen[key] = (seen[key] ?? 0) + 1;
    }
    return {
      degradedMs: degraded.length
        ? round(degraded.at(-1).at + degraded.at(-1).ms - Math.max(downAt, degraded[0].at))
        : 0,
      slowestMs: round(Math.max(...during.map((s) => s.ms))),
      degradedResponses: seen,
      recovered: during.at(-1).status === 200 && during.at(-1).note !== "stale",
    };
  };
  const report = {
    mode: kill ? "kill -9" : "graceful shutdown",
    databaseDownMs: round(upAt - downAt),
    catalogue: describe(samples.catalogue),
    checkout: describe(samples.checkout),
    receipt: describe(samples.receipt),
    poolRebuilds: ctx.dbs.checkout.stats().rebuilds,
  };
  for (const part of ["catalogue", "checkout", "receipt"]) assert.ok(report[part].recovered, part + " did not recover");
  // Nothing was double-sold and nothing confirmed was lost.
  for (const { input, r } of submitted) {
    if (r.status === 200) continue;
    assert.ok([202, 503].includes(r.status), "visitor saw " + r.status + " " + JSON.stringify(r.body));
    assert.equal((await post(ctx.url, input)).status, 200);
  }
  const orders = new Set((await all(ctx.admin, "orders")).map((o) => o.id));
  for (const { input } of submitted) assert.ok(orders.has(input.id));
  return report;
}

// The stock driver cannot follow a restart on its own.
async function stockDriverAfterRestart(ctx) {
  const pinned = createPool({ ...ctx.endpoint(), user: ctx.users.catalog, password: ctx.passwords.catalog, size: 1 });
  try {
    await pinned.sql("SELECT id FROM shop.categories LIMIT 1");
    await ctx.restart();
    const codes = [];
    for (let i = 0; i < 3; i++) {
      await pinned.sql("SELECT id FROM shop.categories LIMIT 1").then(
        () => codes.push("ok"),
        (error) => codes.push(error.code),
      );
      await sleep(200);
    }
    return codes.every((c) => c === "CONNECT_FAILED")
      ? "confirmed (a pool created before the restart fails forever with CONNECT_FAILED: " + codes.join(", ") + ")"
      : "RESOLVED (" + codes.join(", ") + ")";
  } finally {
    pinned.close();
  }
}

// With an operator-supplied identity the certificate survives a restart.
function stableIdentity() {
  const dir = mkdtempSync(join(tmpdir(), "pulse-shop-tls-"));
  const at = (name) => join(dir, name);
  try {
    // A private config: some machines point OPENSSL_CONF at a missing file.
    writeFileSync(at("openssl.cnf"), "[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=localhost\n[ext]\nsubjectAltName=DNS:localhost\n");
    const openssl = (...args) =>
      execFileSync("openssl", args, { stdio: "ignore", env: { ...process.env, OPENSSL_CONF: at("openssl.cnf") } });
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
      "-config", at("openssl.cnf"), "-keyout", at("key.pem"), "-out", at("cert.pem"), "-days", "2");
    openssl("x509", "-in", at("cert.pem"), "-outform", "der", "-out", at("cert.der"));
    openssl("pkcs8", "-topk8", "-nocrypt", "-in", at("key.pem"), "-outform", "der", "-out", at("key.der"));
    return { dir, cert: at("cert.der"), key: at("key.der") };
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    return { skipped: "openssl is not available (" + (error.code ?? error.message) + ")" };
  }
}
async function stableIdentityRestart() {
  const identity = stableIdentity();
  if (identity.skipped) return { skipped: identity.skipped };
  try {
    return await withShop(exe, { ...quiet, tlsIdentity: identity }, async (ctx) => {
      const pinned = createPool({ ...ctx.endpoint(), user: ctx.users.catalog, password: ctx.passwords.catalog, size: 2 });
      try {
        await pinned.ready();
        const first = order(1, [[5, 1]]);
        assert.equal((await post(ctx.url, first)).status, 200);
        const codes = { graceful: [], killed: [] };
        for (const [name, kill] of [["graceful", false], ["killed", true]]) {
          await ctx.restart({ kill });
          for (let i = 0; i < 4; i++) {
            await pinned.sql("SELECT id FROM shop.categories LIMIT 1").then(
              () => codes[name].push("ok"),
              (error) => codes[name].push(error.code),
            );
            await sleep(100);
          }
          assert.equal(codes[name].at(-1), "ok", "the stock pool did not recover: " + codes[name]);
          assert.equal((await post(ctx.url, order(1, [[5, 1]]))).status, 200);
        }
        return {
          stockPoolAfterRestart: codes,
          sitePoolRebuilds: ctx.dbs.checkout.stats().rebuilds,
          driverConnects: pinned.stats().connects ?? null,
        };
      } finally {
        pinned.close();
      }
    });
  } finally {
    rmSync(identity.dir, { recursive: true, force: true });
  }
}

// ------------------------------------------------------------------- driver

const quiet = { log: () => {}, site: { checkoutOptions: { mode } } };
const configs = [
  { name: "maintenance off, audit export off", maintenance: false, auditExport: false },
  { name: "maintenance on, audit export off", maintenance: true, auditExport: false },
  { name: "maintenance off, audit export on", maintenance: false, auditExport: true },
  { name: "maintenance on, audit export on", maintenance: true, auditExport: true },
];

if (["permissions", "findings", "oversell", "multi-item", "lost-reply", "latency"].some(wanted))
  await withShop(exe, { ...quiet, ...configs[0] }, async (ctx) => {
    await scenario("permissions", () => permissions(ctx));
    await scenario("findings", () => findings(ctx));
    let overrides = new Map();
    await scenario("oversell", async () => {
      const measured = await oversell(ctx);
      summary.latency.push({ config: configs[0].name, workload: "burst: 100 buyers, 10 units", ...measured });
      return { placed: 10, soldOut: 90, finalStock: 0, conflicts: measured.conflicts };
    });
    if (wanted("latency"))
      await scenario("latency: " + configs[0].name, async () => {
        const run = await sustained(ctx);
        overrides = run.overrides;
        summary.latency.push({ config: configs[0].name, workload: "sustained: 240 orders, 24 at a time", ...run.measured });
        return { ordersPerSecond: run.measured.ordersPerSecond };
      });
    // Stock levels the earlier scenarios set, when they ran.
    if (wanted("oversell")) overrides.set(stockId(2, 1), 10);
    if (wanted("findings"))
      for (const [p, n] of [[24, 500], [23, 500], [22, 0]]) overrides.set(stockId(p, 3), n);
    await scenario("multi-item", () => multiItem(ctx, overrides));
    await scenario("lost-reply", () => lostReply(ctx, overrides));
  });

if (wanted("latency"))
  for (const config of configs.slice(1))
    await scenario("latency: " + config.name, () =>
      withShop(exe, { ...quiet, ...config, checkpointBytes: 16384 }, async (ctx) => {
        const burst = await oversell(ctx);
        summary.latency.push({ config: config.name, workload: "burst: 100 buyers, 10 units", ...burst });
        const run = await sustained(ctx);
        summary.latency.push({ config: config.name, workload: "sustained: 240 orders, 24 at a time", ...run.measured });
        run.overrides.set(stockId(2, 1), 10);
        await verifyStore(ctx.admin, { overrides: run.overrides });
        return { burstP95: burst.checkout.p95, sustainedP95: run.measured.checkout.p95, engine: run.measured.engine };
      }),
    );

await scenario("webhooks", () =>
  withShop(exe, { ...quiet, hook: { timeout_ms: 400, max_attempts: 5, delay_s: 1 } }, webhooks),
);

if (["crash", "restart"].some(wanted))
  await withShop(exe, { ...quiet, maintenance: true, auditExport: true }, async (ctx) => {
    await scenario("crash", () => crash(ctx));
    await scenario("restart", async () => {
      const graceful = await restartBehaviour(ctx, { kill: false, downMs: 0 });
      const slow = await restartBehaviour(ctx, { kill: false, downMs: 1500 });
      const killed = await restartBehaviour(ctx, { kill: true, downMs: 0 });
      const driver = await stockDriverAfterRestart(ctx);
      console.log("  - certificate changes on every restart: " + driver);
      summary.restart = { graceful, slow, killed, stockDriver: driver, engineStartMs: ctx.timings.starts, startRetries: ctx.timings.startRetries ?? 0 };
      return summary.restart;
    });
  });

await scenario("stable-identity", stableIdentityRestart);

// ------------------------------------------------------------------ summary

console.log("\n== summary");
for (const [name, t] of Object.entries(summary.tests))
  console.log(`${t.outcome.padEnd(4)} ${name} (${t.seconds}s)`);
if (summary.latency.length) {
  console.log("\nLatency in ms (p50 / p95 / p99)");
  const cell = (p) => (p?.n ? `${p.p50} / ${p.p95} / ${p.p99}` : "n/a");
  for (const row of summary.latency)
    console.log(
      `- ${row.config} | ${row.workload} | checkout ${cell(row.checkout)} | catalogue DB read ${cell(row.catalogueDb)} | catalogue HTTP ${cell(row.catalogueHttp)} | conflicts ${row.conflicts} | rotations ${row.engine.rotations}, retired ${row.engine.retired}, audit exported ${row.engine.exported}`,
    );
}
if (process.env.SHOP_RESULTS)
  writeFileSync(process.env.SHOP_RESULTS, JSON.stringify(summary, null, 2));
if (failures.length) {
  console.log("\nFAILED: " + failures.join(", "));
  process.exitCode = 1;
} else console.log("\nAll shop acceptance tests passed.");

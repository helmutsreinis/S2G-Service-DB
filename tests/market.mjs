// Run with Node.js 22 and a built PulseDB server. Only a disposable store is used.
import assert from "node:assert/strict";
import {execFileSync, spawn} from "node:child_process";
import {randomBytes} from "node:crypto";
import {once} from "node:events";
import {mkdtempSync, realpathSync, rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {dirname, join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {populate, orderQuery} from "../examples/market.mjs";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const root = realpathSync(tmpdir());
const tmp = mkdtempSync(join(root, "pulsedb-market-"));
const dir = join(tmp, "store");
const admin = randomBytes(24).toString("hex");
const env = {PATH: "", PULSE_PASSWORD: admin};
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
let server;
try {
  execFileSync(exe, ["init", dir], {env, windowsHide:true});
  server = spawn(exe, ["serve", dir], {
    env: {...env, PULSE_PASSWORD: ""}, windowsHide: true,
    stdio: ["ignore", "pipe", "inherit"],
  });
  const reader = createInterface({input: server.stdout});
  const [line] = await once(reader, "line", {signal: AbortSignal.timeout(15000)});
  const {http} = JSON.parse(line);
  assert.match(http, /^127\.0\.0\.1:\d+$/);
  async function post(path, body, token) {
    const headers = {"Content-Type": "application/json"};
    if (token) headers.Authorization = `Bearer ${token}`;
    const r = await fetch("http://" + http + path, {
      method: "POST", headers, body: JSON.stringify(body),
      redirect: "error", signal: AbortSignal.timeout(10000),
    });
    assert.equal(r.status, 200);
    return r.json();
  }
  const port = Number(http.split(":")[1]);
  assert.deepEqual(await populate(port, admin), {rows:6001,tables:13});
  await assert.rejects(populate(port, admin), /Expected a new demo store/);
  const {token} = await post("/login", {user:"admin", password:admin});
  async function query(sql) {
    const reply = await post("/api", {op:"sql", sql}, token);
    assert.ok(Object.hasOwn(reply, "ok"), reply.error);
    return reply.ok;
  }
  const list = await query(orderQuery);
  assert.equal(list.length, 100);
  assert.equal(list[0].order_id, 12480);
  const [receipt] = await query("SELECT content FROM market.receipts WHERE id=12480");
  assert.equal(receipt.content.total, list[0].eur);
  assert.equal(receipt.content.lines.length, 5);
  const [order] = await query("CALL market.find_order(12480)");
  assert.equal(order.customerid, 60);
  const [customer] = await query("CALL market.customer_profile(60)");
  assert.equal(customer.name, list[0].customer);
  assert.equal(customer.profile.address.city, list[0].city);
  const [job] = await query("CALL fulfillment.job_status(480)");
  assert.equal(job.reference, "ORD-12480");
  assert.equal(job.context.order, order.id);
  assert.equal((await query("CALL market.customer_profile(1)"))[0].profile.address.country, "LV");
  const [items] = await query("SELECT SUM(line_total) AS total FROM market.items WHERE orderid=12480");
  assert.equal(items.total, receipt.content.total);
  const [payment] = await query("SELECT amount FROM market.payments WHERE orderid=12480");
  assert.equal(payment.amount, items.total);
  await post("/api", {op:"logout"}, token);
  const exited=once(server,"exit");
  server.kill();
  await exited;
  const report=JSON.parse(execFileSync(exe, ["check",dir],{env,windowsHide:true}).toString());
  assert.equal(report.rows,6001);
  assert.equal(report.tables,13);
  console.log("Market demo verified joins, receipt totals, permissions to seed a fresh store, procedures and 6,001 rows after restart");
} finally {
  if (server?.pid && server.exitCode === null && server.signalCode === null) {
    const exited = once(server, "exit");
    server.kill();
    await exited;
  }
  if (dirname(realpathSync(tmp)) === root && tmp.startsWith(join(root, "pulsedb-market-"))) {
    rmSync(tmp, {recursive: true, force: true});
  }
}

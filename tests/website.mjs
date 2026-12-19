// Run with Node.js 22 and a built PulseDB server. Only a disposable store is used.
import assert from "node:assert/strict";
import {execFileSync, spawn} from "node:child_process";
import {randomBytes} from "node:crypto";
import {once} from "node:events";
import {mkdtempSync, realpathSync, rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {dirname, join, resolve} from "node:path";
import {createInterface} from "node:readline";
import {connectCatalog} from "../examples/website.mjs";

const exe = resolve(process.argv[2] || "target/release/pulsedb");
const root = realpathSync(tmpdir());
const tmp = mkdtempSync(join(root, "pulsedb-web-test-"));
const dir = join(tmp, "store");
const admin = randomBytes(24).toString("hex");
const password = randomBytes(24).toString("hex");
const env = {PATH: "", PULSE_PASSWORD: admin};
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
let server;
try {
  for (const step of ["init", "seed"]) {
    execFileSync(exe, [step, dir], {env, windowsHide: true});
  }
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
  const {token} = await post("/login", {user: "admin", password: admin});
  const setup = async (sql, params = {}) => {
    const r = await post("/api", {op: "sql", sql, params}, token);
    assert.ok(Object.hasOwn(r, "ok"), r.error);
  };
  await setup("CREATE USER catalog_reader IDENTIFIED BY @password", {password});
  const options = {port: Number(http.split(":")[1]), user: "catalog_reader", password};
  const denied = await connectCatalog(options);
  await assert.rejects(denied.product(42), /DENIED/);
  await denied.close();
  await setup("GRANT R ON Retail.Products TO catalog_reader");
  await setup("CREATE PROCEDURE retail.find_product(@key) AS BEGIN SELECT id,name FROM retail.products WHERE id=@key; END");
  const readerLogin = await post("/login", {user: options.user, password});
  for (const sql of [
    "SELECT id FROM retail.customers WHERE id=1",
    "UPDATE retail.products SET name='Changed' WHERE id=42",
  ]) {
    const r = await post("/api", {op: "sql", sql}, readerLogin.token);
    assert.equal(r.error, "DENIED");
  }
  await post("/api", {op: "logout"}, readerLogin.token);
  const catalog = await connectCatalog(options);
  assert.deepEqual(await catalog.product(42), {id: 42, name: "Atlas"});
  assert.equal(await catalog.product(43), null);
  await assert.rejects(catalog.product("not an integer"), TypeError);
  await assert.rejects(catalog.productViaProcedure(42), /DENIED/);
  await setup("GRANT EXECUTE ON PROCEDURE retail.find_product TO catalog_reader");
  assert.deepEqual(await catalog.productViaProcedure(42), {id: 42, name: "Atlas"});
  assert.equal(await catalog.productViaProcedure(43), null);
  await assert.rejects(catalog.productViaProcedure("42"), TypeError);
  await setup("REVOKE EXECUTE ON PROCEDURE retail.find_product FROM catalog_reader");
  await assert.rejects(catalog.productViaProcedure(42), /DENIED/);
  await setup("ALTER USER catalog_reader REVOKE SESSIONS");
  await assert.rejects(catalog.product(42), /DENIED/);
  await post("/api", {op: "logout"}, token);
  await catalog.close();
  await assert.rejects(catalog.product(42), /HTTP 401/);
  console.log("Website example passed scoped reads, procedure grants, input checks, session revocation and sign-out");
} finally {
  if (server?.pid && server.exitCode === null && server.signalCode === null) {
    const exited = once(server, "exit");
    server.kill();
    await exited;
  }
  if (dirname(realpathSync(tmp)) === root && tmp.startsWith(join(root, "pulsedb-web-test-"))) {
    rmSync(tmp, {recursive: true, force: true});
  }
}

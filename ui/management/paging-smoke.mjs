import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";
const exe = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), "pulse-pages-")),
  dir = join(root, "store"),
  password = randomUUID();
const env = { PATH: "", PULSE_SHUTDOWN_STDIN: "1" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
let proc, browser;
try {
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: password },
    windowsHide: true,
  });
  proc = spawn(exe, ["serve", dir], {
    env,
    stdio: ["pipe", "pipe", "inherit"],
    windowsHide: true,
  });
  const [line] = await once(createInterface({ input: proc.stdout }), "line", {
    signal: AbortSignal.timeout(20000),
  });
  const url = "http://" + JSON.parse(line).http;
  const post = (path, q, token) =>
    fetch(url + path, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: "Bearer " + token,
      },
      body: JSON.stringify(q),
    });
  const { token } = await (
    await post("/login", { user: "admin", password })
  ).json();
  const api = async (q) => {
    const r = await (await post("/api", q, token)).json();
    assert.ok(!r.error, r.message);
    return r.ok;
  };
  const table = "bench.items";
  for (const sql of [
    "create database bench",
    "create table bench.items (id int primary key, title text, body text)",
  ])
    await api({ op: "sql", sql });
  const total = 12000;
  for (let i = 0; i < total; i += 120)
    await api({
      op: "insert_many",
      table,
      rows: Array.from({ length: 120 }, (_, j) => ({
        id: i + j,
        title: "Row " + (i + j),
        body: "a".repeat(3000),
      })),
    });
  await api({ op: "checkpoint" });
  const sql = "SELECT * FROM bench.items LIMIT 10000";
  await assert.rejects(api({ op: "sql", sql }), /LIMIT/);
  let cursor,
    peak = 0,
    pages = 0;
  const ids = new Set(),
    start = performance.now();
  let first;
  do {
    const p = await api({
      op: "sql",
      sql,
      page: { size: 250, cursor },
      result_bytes: 1048576,
    });
    first ??= performance.now() - start;
    peak = Math.max(peak, p.bytes);
    p.rows.forEach((r) => ids.add(r.id));
    cursor = p.next;
    pages++;
  } while (cursor);
  assert.equal(ids.size, 10000);
  const elapsed = performance.now() - start;
  const readerPassword = randomUUID();
  await api({ op: "user", user: "limited", password: readerPassword });
  const limited = await (
    await post("/login", { user: "limited", password: readerPassword })
  ).json();
  assert.equal((await post("/export", { table })).status, 401);
  assert.equal((await post("/export", { table }, limited.token)).ok, false);
  const bad = await post("/export", { table, result_bytes: 1024 }, token);
  assert.match((await bad.json()).message, /fewer columns/);
  const t = performance.now();
  const file = await post("/export", { table }, token);
  assert.ok(file.ok);
  await api({ op: "insert", table, row: { id: total, title: "late" } });
  const seen = new Set();
  let bytes = 0;
  for await (const row of createInterface({
    input: (await import("node:stream")).Readable.fromWeb(file.body),
  })) {
    seen.add(JSON.parse(row).id);
    bytes += Buffer.byteLength(row) + 1;
  }
  assert.equal(seen.size, total);
  assert.ok(!seen.has(total));
  console.log(
    JSON.stringify({
      firstMs: first,
      elapsedMs: elapsed,
      pages,
      peak,
      bytes,
      exportMs: performance.now() - t,
    }),
  );
  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || "chrome",
  });
  const page = await browser.newPage({
    viewport: { width: 1340, height: 900 },
  });
  page.setDefaultTimeout(12000);
  await page.goto(url);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: /Sign in/ }).click();
  await page.locator(".tree").getByRole("button", { name: /items/ }).click();
  await page.getByText("Rows 1–250", { exact: true }).waitFor();
  assert.ok((await page.locator(".virtual tbody tr").count()) <= 34);
  await page
    .locator(".virtual")
    .evaluate((el) => (el.scrollTop = el.scrollHeight));
  await page.locator('tr[aria-rowindex="251"]').waitFor();
  await page.getByRole("button", { name: "Next", exact: true }).click();
  await page.getByText("Rows 251–500", { exact: true }).waitFor();
  await page.getByRole("button", { name: "Previous" }).click();
  await page.getByText("Rows 1–250", { exact: true }).waitFor();
  await page.evaluate(
    () =>
      (window.showSaveFilePicker = async () => ({
        createWritable: async () => ({
          write: async () => new Promise((r) => setTimeout(r, 80)),
          close: async () => {},
          abort: async () => {},
        }),
      })),
  );
  await page.getByText(/Export table/).click();
  await page.getByText("Cancel export").click();
  await page.getByText("Export cancelled", { exact: true }).waitFor();
  // Use Chromium's private filesystem to exercise a real file writer
  // without prompting or writing into the user's downloads directory.
  await page.evaluate(() => {
    window.showSaveFilePicker = async () =>
      (await navigator.storage.getDirectory()).getFileHandle("test.ndjson", {
        create: true,
      });
  });
  await page.getByText(/Export table/).click();
  await page.getByText(/Saved .* MiB/).waitFor();
  const saved = await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const handle = await root.getFileHandle("test.ndjson");
    const reader = (await handle.getFile()).stream().getReader();
    let rows = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      for (const byte of value) if (byte === 10) rows++;
    }
    return rows;
  });
  assert.equal(saved, total + 1);
  console.log(
    "Virtual scrolling, navigation, export isolation and cancellation passed",
  );
} finally {
  await browser?.close();
  if (proc && proc.exitCode === null) {
    const done = once(proc, "exit");
    proc.stdin.end("shutdown\n");
    await done;
  }
  rmSync(root, { recursive: true, force: true, maxRetries: 4 });
}

import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";
const exe = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), "pulse-pages-")),
  dir = join(root, "store"),
  password = randomUUID();
const env = { PATH: "", PULSE_SHUTDOWN_STDIN: "parent" };
if (process.platform === "win32") env.SystemRoot = process.env.SystemRoot;
let proc, browser;
try {
  execFileSync(exe, ["init", dir], {
    env: { ...env, PULSE_PASSWORD: password },
    windowsHide: true,
  });
  execFileSync(exe, ["seed", dir], {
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

  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || "chrome",
  });
  const page = await browser.newPage({
    viewport: { width: 1440, height: 925 },
  });
  page.setDefaultTimeout(7500);
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  const shot = async (name) => {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({
        path: join(process.env.STUDIO_SHOTS, name + ".png"),
      });
  };
  const button = (name) => page.getByRole("button", { name, exact: true });
  const sql = (sql) => api({ op: "sql", sql });
  await page.goto(url);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await button("Sign in").click();
  await page.locator('.tree [title="retail.customers"]').click();
  const customer = page
    .locator(".virtual")
    .getByRole("button", { name: "Jānis", exact: true });
  // Force a write between reading the customer and its orders.
  let racing = true,
    rapid = false,
    expire = false;
  const operations = [];
  await page.route("**/api", async (route) => {
    const command = route.request().postDataJSON();
    operations.push(command);
    if (rapid && command.op === "operation_window") {
      rapid = false;
      await sql("UPDATE retail.orders SET status='Intermediate' WHERE id=11");
      await sql("UPDATE retail.orders SET status='Delivered' WHERE id=11");
    }
    if (expire && command.op === "operation_window") {
      expire = false;
      await api({ op: "retain_changes", max_events: 1, expire_slow: true });
      await sql("UPDATE retail.orders SET status='A' WHERE id=11");
      await sql("UPDATE retail.orders SET status='B' WHERE id=11");
    }
    if (
      racing &&
      command.op === "get" &&
      command.table === "retail.customers"
    ) {
      racing = false;
      await sql("UPDATE retail.orders SET status='Packing' WHERE id=11");
    }
    await route.continue();
  });
  await customer.click({ button: "right" });
  await page.getByRole("menuitem", { name: "Trace related changes" }).click();
  const dialog = page.getByRole("dialog", { name: "Trace related changes" });
  await dialog.getByText("Ready", { exact: true }).waitFor();
  await dialog.getByText(/Retried snapshot/).waitFor();
  await button("Baseline").click();
  await dialog.getByText("retail.orders · 2 rows").click();
  await dialog.getByText("retail.orders · 11", { exact: true }).click();
  assert.match(await dialog.innerText(), /Packing/);
  await shot("trace-baseline");
  await button("Timeline").click();
  await button("Minimize trace").click();
  await sql("UPDATE retail.orders SET status='Ignore' WHERE id=13");
  await sql("UPDATE retail.orders SET status='Dispatched' WHERE id=11");
  await sql("BEGIN");
  await sql(
    "INSERT INTO retail.orders(id,customerid,status,total) VALUES(50,1,'New',19.99)",
  );
  await sql(
    "INSERT INTO retail.orderitems(id,orderid,productid) VALUES(801,50,42)",
  );
  await sql("INSERT INTO retail.payments(id,orderid) VALUES(802,50)");
  await sql("COMMIT");
  const open = page.getByTitle("Open related changes");
  await page.getByText("Trace · 4", { exact: true }).waitFor();
  await open.click();
  const changes = dialog.locator(".trace-event");
  assert.equal(await changes.count(), 4);
  await changes.first().locator("summary").click();
  assert.match(await changes.first().innerText(), /Packing.*Dispatched/s);
  assert.doesNotMatch(await dialog.innerText(), /retail.orders · 13/);
  const sequences = await dialog
    .locator(".trace-event summary>span:first-child")
    .allTextContents();
  assert.equal(new Set(sequences.slice(1)).size, 1);
  assert.notEqual(sequences[0], sequences[1]);
  await shot("trace-timeline");
  await sql("DELETE FROM retail.orders WHERE id=50");
  await button("Check now").click();
  await changes.nth(6).waitFor();
  rapid = true;
  await button("Check now").click();
  await changes.nth(8).waitFor();
  assert.equal(
    await dialog.getByText("Incomplete", { exact: true }).count(),
    2,
  );
  assert.doesNotMatch(await dialog.textContent(), /Intermediate/);
  assert.match(await changes.nth(8).textContent(), /Delivered/);
  await button("Stop trace").click();
  await dialog.getByText("Stopped", { exact: true }).waitFor();
  assert.equal(await changes.count(), 9);
  assert.equal(await dialog.locator('[data-op="DELETE"]').count(), 3);
  const download = page.waitForEvent("download");
  await button("Export JSON").click();
  const saved = JSON.parse(readFileSync(await (await download).path(), "utf8"));
  assert.equal(saved.entries.length, 9);
  assert.equal(
    saved.baseline.find((r) => r.table === "retail.orders" && r.key === 11).row
      .status,
    "Packing",
  );
  assert.equal(
    saved.latest.find((r) => r.table === "retail.orders" && r.key === 11).row
      .status,
    "Delivered",
  );
  assert.ok(
    saved.entries.every((e, i) => !i || saved.entries[i - 1].seq <= e.seq),
  );
  assert.ok(!JSON.stringify(saved).includes(token));
  assert.ok(
    operations.every(
      (q) =>
        [
          "stats",
          "operation_window",
          "list",
          "describe",
          "get",
          "changes",
          "sql",
        ].includes(q.op) &&
        !q.consumer &&
        (q.op !== "sql" || q.sql.startsWith("SELECT ")),
    ),
  );
  const traceName = dialog.getByLabel("Trace name");
  await traceName.fill("Checkout workflow");
  await button("Save task").click();
  await dialog.getByText("Task saved locally").waitFor();
  const saveRun = async (name) => {
    await traceName.fill(name);
    page.once("dialog", (d) => d.accept());
    await button("Save execution").click();
    await dialog.getByText("Execution saved locally").waitFor();
  };
  await saveRun("Original checkout");
  await dialog.getByRole("button", { name: /All traces/ }).click();
  await button("Run task").click();
  await dialog.getByText("Ready", { exact: true }).waitFor();
  await button("Return to Studio").click();
  await page
    .locator(".virtual")
    .getByRole("button", { name: "Māra", exact: true })
    .click({ button: "right" });
  await page.getByRole("menuitem", { name: "Trace related changes" }).click();
  await dialog.getByText("Ready", { exact: true }).waitFor();
  await sql("UPDATE retail.orders SET status='Retry' WHERE id=11");
  await sql("UPDATE retail.orders SET status='Packing' WHERE id=13");
  await dialog.getByRole("button", { name: /All traces/ }).click();
  const live = dialog.locator(".trace-item").filter({ hasText: "Ready" });
  await live.filter({ hasText: "1 change" }).nth(1).waitFor();
  await shot("trace-manager");
  await live.filter({ hasText: "customers · 2" }).getByText("Stop").click();
  await dialog
    .locator(".trace-item")
    .filter({ hasText: "customers · 2" })
    .getByText(/Stopped/)
    .waitFor();
  await live.getByText("Open", { exact: true }).click();
  await sql("UPDATE retail.orders SET status='Complete' WHERE id=11");
  await button("Stop trace").click();
  await dialog.getByText("Stopped", { exact: true }).waitFor();
  assert.equal(await changes.count(), 2);
  assert.doesNotMatch(await dialog.textContent(), /retail.orders · 13/);
  await saveRun("Checkout retry");
  await page.reload();
  await page.getByLabel("Password", { exact: true }).fill(password);
  await button("Sign in").click();
  await open.click();
  await button("Compare executions").click();
  await dialog.getByText("Net changes", { exact: true }).click();
  const diff = dialog
    .locator(".trace-comparison details")
    .filter({ hasText: "retail.orders · 11" });
  await diff.locator("summary").click();
  assert.match(await diff.innerText(), /Packing/);
  assert.match(await diff.innerText(), /Complete/);
  await shot("trace-compare");
  await button("Events").click();
  await dialog.getByText("Only B", { exact: true }).first().waitFor();
  await button("Baseline").click();
  await diff.locator("summary").click();
  assert.match(await diff.innerText(), /Packing/);
  assert.match(await diff.innerText(), /Delivered/);
  await button("Final").click();
  await diff.locator("summary").click();
  assert.match(await diff.innerText(), /Complete/);
  assert.match(await diff.innerText(), /Delivered/);
  await dialog.getByLabel("Differences only").uncheck();
  assert.equal(await dialog.locator(".trace-comparison details").count(), 9);
  await dialog.getByLabel("Filter comparison").fill("retail.payments");
  assert.equal(await dialog.locator(".trace-comparison details").count(), 2);
  await button("All traces").click();
  await button("Run task").click();
  await dialog.getByText("Ready", { exact: true }).waitFor();
  await button("Return to Studio").click();
  async function editor(text) {
    const input = page.locator(".cm-content:visible").first();
    await input.press("Control+a");
    await input.evaluate((el, text) => {
      const data = new DataTransfer();
      data.setData("text/plain", text);
      el.dispatchEvent(
        new ClipboardEvent("paste", {
          clipboardData: data,
          bubbles: true,
          cancelable: true,
        }),
      );
    }, text);
    await page.getByRole("button", { name: /Run SQL/ }).click();
    await page.waitForFunction(
      () => !document.querySelector("nav button").disabled,
    );
  }
  await editor("BEGIN");
  await open.click();
  await button("Check now").click();
  await dialog.getByText("Paused", { exact: true }).waitFor();
  await button("Return to Studio").click();
  await editor("ROLLBACK");
  await open.click();
  await dialog.getByText("Ready", { exact: true }).waitFor();
  expire = true;
  await button("Check now").click();
  await dialog.getByText("Interrupted", { exact: true }).waitFor();
  assert.match(await dialog.innerText(), /expired/i);
  await dialog.getByRole("button", { name: /All traces/ }).click();
  for (const name of [
    "Checkout workflow",
    "Original checkout",
    "Checkout retry",
  ]) {
    const savedItem = dialog
      .locator(".trace-item")
      .filter({ hasText: name })
      .filter({ has: button("Delete") });
    page.once("dialog", (d) => d.accept());
    await savedItem.getByText("Delete").click();
    await savedItem.waitFor({ state: "detached" });
  }
  await page.reload();
  await page.getByLabel("Password", { exact: true }).fill(password);
  await button("Sign in").click();
  await open.click();
  await dialog.getByText("Saved tasks · 0").waitFor();
  await dialog.getByText("Saved executions · 0").waitFor();
  assert.deepEqual(errors, []);
  console.log(
    "Trace baseline, cascades, parallel runs, archive, comparison, restart, transaction pause, retention gap and local deletion passed",
  );
} catch (e) {
  const page = browser?.contexts()[0]?.pages()[0];
  console.log(
    (await page?.locator(".trace-dialog").textContent())?.slice(0, 800),
  );
  throw e;
} finally {
  await browser?.close();
  if (proc && proc.exitCode === null) {
    const done = once(proc, "exit");
    // Simulate the desktop parent exiting without sending its shutdown message.
    proc.stdin.end();
    const [exitCode] = await done;
    assert.equal(exitCode, 0);
  }
  rmSync(root, { recursive: true, force: true, maxRetries: 4 });
}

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

  for (let i = 14; i < 27; i++)
    await api({
      op: "sql",
      sql: "INSERT INTO retail.orders (id, customerid, status, total) VALUES (@id, @customer, @status, @total)",
      params: {
        id: i,
        customer: (i % 2) + 1,
        status: ["Completed", "Pending", "Processing"][i % 3],
        total: i * 7 + 0.95,
      },
    });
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
  const response = await page.goto(url);
  assert.match(
    response.headers()["content-security-policy"],
    /style-src 'self' 'nonce-/,
  );
  await page.getByLabel("Password", { exact: true }).waitFor();
  await page.locator(".artwork").waitFor();
  await shot("connect");
  await button("Switch to light mode").click();
  await page.reload();
  await button("Switch to dark mode").click();
  assert.equal(await page.locator("html").getAttribute("data-theme"), "dark");
  await page.getByLabel("Password", { exact: true }).fill(password);
  await button("Sign in").click();
  const orders = page
    .locator(".tree")
    .getByRole("button", { name: "orders", exact: true });
  await orders.waitFor();
  assert.deepEqual(
    await page.locator(".tool-groups button").allTextContents(),
    ["Query", "Data flow", "Access", "Operations"],
  );
  await shot("catalog");
  // Synthetic spikes keep alert timing independent of disk speed and scheduling.
  let probes = 0,
    healthy = false,
    denied = false;
  const alerts = async (route) => {
    const { op } = route.request().postDataJSON();
    if (op === "sessions") {
      if (denied)
        return route.fulfill({ json: { error: "DENIED", message: "Denied" } });
      return route.fulfill({
        json: {
          ok: {
            sessions: healthy
              ? []
              : [
                  {
                    id: 42,
                    requests: [
                      {
                        id: 7,
                        elapsed_ms: 31200,
                        sql: "private text",
                        wait: { ms: 6000, blocker: [23, 8] },
                      },
                    ],
                  },
                  {
                    id: 23,
                    requests: [],
                    transaction_ms: 90000,
                    idle_ms: 64000,
                  },
                ],
          },
        },
      });
    }
    if (op === "monitor") {
      probes++;
      return route.fulfill({
        json: {
          ok: {
            writes: {
              flushes: probes,
              sync_ns: healthy ? probes * 1000000 : probes * 12000000,
            },
            queue_depth: healthy ? 0 : 4,
            automatic: { wal_bytes: healthy ? 0 : 600 * 1048576 },
            deliveries: { pending: healthy ? 0 : 101 },
          },
        },
      });
    }
    return route.continue();
  };
  await page.route("**/api", alerts);
  const center = page.getByRole("dialog", { name: "Alert center" });
  await button("Alert center").click();
  const checks = center.getByRole("checkbox");
  assert.equal(await checks.count(), 7);
  for (const c of await checks.all()) await c.check();
  await center.getByLabel("Writer queue threshold").fill("4");
  await shot("alert-rules");
  await button("Save rules").click();
  await center
    .getByText("Mean sync time", { exact: true })
    .waitFor({ timeout: 12000 });
  assert.equal(await center.locator("article").count(), 7);
  assert.match(await center.innerText(), /#23 blocking #42/);
  assert.doesNotMatch(await center.innerText(), /private text/);
  await button("Acknowledge").first().click();
  await shot("alerts");
  await button("Mute 15 min").click();
  await button("Close alerts").click();
  assert.equal(await page.locator(".alert-toast").count(), 0);
  denied = true;
  await button("Alert center").click();
  await button("Unmute").click();
  await button("Close alerts").click();
  await page.locator(".alert-toast button").first().click();
  await center.getByText(/Access unavailable/).waitFor({ timeout: 12000 });
  assert.equal(await center.locator("article").count(), 7);
  healthy = true;
  denied = false;
  await button("Rules").click();
  assert.equal(
    await center.getByLabel("Writer queue threshold").inputValue(),
    "4",
  );
  await button("Save rules").click();
  await center.getByText(/awaiting a flush/).waitFor();
  await center.getByText("No active incidents").waitFor({ timeout: 12000 });
  await center.getByRole("button", { name: "History" }).click();
  assert.equal(await center.locator("article").count(), 7);
  await button("Rules").click();
  await button("Reset defaults").click();
  await button("Save rules").click();
  await center.getByText("Off", { exact: true }).waitFor();
  await button("Close alerts").click();
  await page.unroute("**/api", alerts);
  await button("Switch to light mode").click();
  assert.equal(await page.locator("html").getAttribute("data-theme"), "light");
  await button("Compare schemas").click();
  const target = page.getByLabel("Table to compare");
  await target.selectOption("retail.customers");
  await button("Save baseline").click();
  await button("Compare now").click();
  await page.getByText("0 differences", { exact: true }).waitFor();
  await page.keyboard.press("Escape");
  await button("Compare schemas").click();
  await target.selectOption("retail.orders");
  await button("Compare now").click();
  await page
    .locator(".finder")
    .getByText("Column · customerid", { exact: true })
    .first()
    .waitFor();
  await page.getByText("varchar(250) NOT NULL", { exact: true }).waitFor();
  await shot("schema-compare");
  await button("Clear baseline").click();
  await button("Close finder").click();
  await page.keyboard.press("Control+k");
  const search = page.getByLabel("Search tables and tools");
  await search.fill("retail orders");
  await button("Pin retail.orders").click();
  await page.keyboard.press("Escape");
  await button("Find tables and tools").click();
  await page.getByText("Pinned", { exact: true }).waitFor();
  await shot("finder");
  await search.press("Enter");
  await page.getByText("Rows 1–16").waitFor();
  await page.getByText("Object Inspector").waitFor();
  await shot("orders-light");
  const editorText = await page
    .locator(".cm-content:visible")
    .first()
    .innerText();
  await button("Switch to dark mode").click();
  assert.equal(
    await page.locator(".cm-content:visible").first().innerText(),
    editorText,
  );
  await shot("orders");
  await page.getByLabel("Filter this page").fill("Completed");
  const keyCell = page.locator(".output:not([hidden]) .fk-value").first();
  await keyCell.click({ button: "right" });
  const follow = page.getByRole("menuitem", {
    name: /Follow foreign key.*retail.customers/i,
  });
  await follow.waitFor();
  await shot("follow");
  await follow.click();
  await page.getByRole("button", { name: "Jānis", exact: true }).waitFor();
  assert.equal(
    await page.getByRole("button", { name: "Māra", exact: true }).count(),
    0,
  );
  assert.equal(
    await page.getByLabel("Parameters", { exact: true }).inputValue(),
    '{"fk0":1}',
  );
  await shot("reference");
  await button("Back to retail.orders").click();
  assert.equal(
    await page.getByLabel("Filter this page").inputValue(),
    "Completed",
  );
  await page.getByLabel("Filter this page").fill("");
  await page.getByTitle("Close retail.customers · reference").click();
  await keyCell.press("Shift+F10");
  await follow.waitFor();
  await page.keyboard.press("Escape");
  await follow.waitFor({ state: "hidden" });
  await api({
    op: "sql",
    sql: "select name from retail.customers where name = 'private literal'",
  });
  await api({ op: "begin" });
  await button("Operations").click();
  await button("Sessions").click();
  const sessions = page.locator(".session-table tbody tr");
  await sessions.nth(1).waitFor();
  assert.equal(await sessions.count(), 2);
  await page
    .locator(".session-table")
    .getByText("Idle in transaction", { exact: true })
    .click();
  await page
    .locator(".session-detail pre")
    .getByText(/retail.customers/)
    .waitFor();
  assert.doesNotMatch(
    await page.locator(".sessions").innerText(),
    /private literal/,
  );
  await page.getByRole("button", { name: "Idle transactions · 1" }).click();
  assert.equal(await sessions.count(), 1);
  await page.getByRole("button", { name: "Capture diagnostics" }).click();
  const data = await page.getByLabel("Session diagnostics").inputValue();
  assert.equal(JSON.parse(data).sessions.length, 1);
  assert.doesNotMatch(data, /private literal|retail.customers/);
  await page.getByRole("button", { name: "Dismiss snapshot" }).click();
  await page.getByLabel("Session state").selectOption("All");
  await shot("sessions");
  await page.getByTitle("Pause sessions").click();
  await page.getByLabel("Session state").selectOption("Transactions");
  assert.equal(await sessions.count(), 1);
  // The alert poll is independent of the paused session inspector.
  await button("Alert center").click();
  await center.getByRole("checkbox", { name: "Idle transaction" }).check();
  await center.getByLabel("Idle transaction threshold").fill("1");
  await button("Save rules").click();
  await center
    .locator("article")
    .getByText("Idle transaction")
    .waitFor({ timeout: 12000 });
  assert.doesNotMatch(
    await center.innerText(),
    /private literal|retail.customers/,
  );
  await api({ op: "rollback" });
  await center.getByText("No active incidents").waitFor({ timeout: 12000 });
  await button("Rules").click();
  await button("Reset defaults").click();
  await button("Save rules").click();
  await center.getByText("Off", { exact: true }).waitFor();
  await button("Close alerts").click();
  await page.getByTitle("Resume sessions").click();
  await page.getByText("No matching sessions").waitFor();
  await button("Query").click();
  await button("Toggle live sessions").click();
  await page.locator(".dock .session-detail").waitFor();
  await shot("session-dock");
  await page.getByTitle("Close live sessions").click();
  const input = page.getByRole("textbox", { name: "SQL", exact: true });
  await input.press("Control+a");
  await input.evaluate((el) => {
    const data = new DataTransfer();
    data.setData(
      "text/plain",
      [
        "SELECT id, customerid, status, total",
        "FROM retail.orders",
        "WHERE total > 25",
        "ORDER BY total DESC",
        "LIMIT 100;",
      ].join("\n"),
    );
    el.dispatchEvent(
      new ClipboardEvent("paste", {
        clipboardData: data,
        bubbles: true,
        cancelable: true,
      }),
    );
  });
  await input.press("Control+Enter");
  await page.getByText(/15 rows ·/).waitFor();
  await shot("studio");
  await page.getByLabel("Filter this page").fill("Pending");
  assert.equal(await page.locator(".virtual tbody tr").count(), 5);
  await button("total").click();
  await button("JSON").click();
  await page.getByText(/"Pending"/).waitFor();
  await button("Grid").click();
  await button("History").click();
  await page.locator(".log button").last().waitFor();
  await page.getByLabel("Filter SQL history").fill("missing_test_marker");
  await page.getByText("No matching statements.").waitFor();
  await page.getByLabel("Filter SQL history").fill("orders");
  await page.getByLabel("History view").selectOption("Slowest first");
  await page.locator(".log code").first().waitFor();
  await button("Results").click();
  await button("UPDATE").click();
  assert.match(await input.innerText(), /WHERE id = @id/);
  await page.getByLabel("Parameters", { exact: true }).waitFor();
  await page.locator(".scripts").getByText("retail.orders").click();
  assert.match(await input.innerText(), /ORDER BY total DESC/);
  await button("Explain").click();
  await button("Raw JSON").click();
  await page.locator(".raw").waitFor();
  await button("Create database or table").click();
  await page.getByLabel("Table name", { exact: true }).fill("stations");
  await page.getByLabel("Column name 2").fill("label");
  await page.getByLabel("Not null 2").check();
  await shot("designer");
  await button("Open in SQL editor").click();
  assert.match(await input.innerText(), /label TEXT NOT NULL/);
  assert.equal(await button("stations").count(), 0);
  await input.press("Control+Enter");
  await button("stations").waitFor();
  const download = page.waitForEvent("download");
  await page.getByTitle("Save SQL file").click();
  assert.match((await download).suggestedFilename(), /\.sql$/);
  page.once("dialog", (dialog) => dialog.accept());
  await page.getByTitle("Close retail.orders").click();
  await orders.click();
  await page.getByText("Rows 1–16").waitFor();
  try {
    // The verifier's bearer is independent of the Studio login.
    const read = (id) => api({ op: "get", table: "retail.orders", id });
    const grid = page.locator(".virtual");
    const editStatus = async (old, value) => {
      await grid
        .getByRole("button", { name: old, exact: true })
        .first()
        .dblclick();
      const field = page.getByLabel("Edit status");
      await field.fill(value);
      await field.press("Enter");
    };
    const commit = async () => {
      await button("Commit").click();
      await button("Commit changes").click();
    };
    await editStatus("Completed", "Provisional");
    await keyCell.click({ button: "right" });
    assert.ok(await follow.isDisabled());
    await page.keyboard.press("Escape");
    assert.equal((await read(11)).status, "Completed");
    await button("Rollback").click();
    assert.equal(await grid.getByText("Provisional").count(), 0);
    assert.equal((await read(11)).status, "Completed");
    await editStatus("Completed", "Dispatched");
    await editStatus("Completed", "Packing");
    await button("Commit").click();
    await shot("changes");
    await button("Commit changes").click();
    await grid.getByText("Dispatched").waitFor();
    await button("Reload table").waitFor();
    await page.waitForFunction(
      () =>
        !document.querySelector('[title="Reload table"]')?.disabled &&
        !!document.querySelector('[title="Reload table"]'),
    );
    assert.equal((await read(11)).status, "Dispatched");
    assert.equal((await read(12)).status, "Packing");
    await editStatus("Dispatched", "Stale");
    await editStatus("Packing", "Should fail");
    await api({
      op: "update",
      table: "retail.orders",
      id: 12,
      row: { status: "Concurrent" },
    });
    await commit();
    await page.getByText(/entire batch was rejected/).waitFor();
    assert.equal((await read(11)).status, "Dispatched");
    assert.equal((await read(12)).status, "Concurrent");
    await button("Rollback").click();
    await page.getByTitle("Reload table").click();
    await grid.getByText("Concurrent").waitFor();
    await button("Add row").click();
    for (const [name, value] of Object.entries({
      id: "87",
      customerid: "1",
      status: "New order",
      total: "23.12",
    }))
      await page.getByLabel("Insert " + name, { exact: true }).fill(value);
    await button("Stage insert").click();
    await commit();
    await grid.getByText("New order").waitFor();
    await page.waitForFunction(
      () =>
        !document.querySelector('[title="Reload table"]')?.disabled &&
        !!document.querySelector('[title="Reload table"]'),
    );
    assert.equal((await read(87)).total, 23.12);
    await grid
      .getByRole("row")
      .filter({ hasText: "New order" })
      .getByTitle("Stage row deletion")
      .click();
    await commit();
    await page.getByText("Rows 1–16").waitFor();
    assert.equal(await read(87), null);
    await button("ER Diagram").click();
    const entity = button("Diagram table retail.orders");
    await entity.waitFor();
    const point = await entity.boundingBox();
    await page.mouse.move(point.x + 40, point.y + 10);
    await page.mouse.down();
    await page.mouse.move(point.x + 68, point.y + 20, { steps: 5 });
    await page.mouse.up();
    assert.ok((await entity.boundingBox()).x > point.x + 20);
    await button("Arrange").click();
    await shot("relationships");
    await button("Related only").click();
    assert.equal(await button("Diagram table retail.tenants").count(), 0);
    await page.locator(".edge-button").first().click();
    await button("Build query").click();
    await page.getByLabel("Add join").selectOption("retail.customers");
    assert.equal(
      await page.getByLabel("Join source 1").inputValue(),
      "t1.customerid",
    );
    assert.equal(await page.getByLabel("Join target 1").inputValue(), "id");
    for (const c of ["t1.id", "t1.status", "t1.total", "t2.name"])
      await page.getByLabel("Select " + c, { exact: true }).check();
    await page.getByLabel("Order t1.total").selectOption("DESC");
    await button("Add filter").click();
    await page.getByLabel("Filter column 1").selectOption("t1.total");
    await page.getByLabel("Operator 1").selectOption(">");
    await page.getByLabel("Filter value 1").fill("25");
    await shot("builder");
    await button("Run query").click();
    await grid.getByText("Jānis", { exact: true }).first().waitFor();
    await button("Explain").click();
    await button("Analyze query").click();
    await page.getByText("Execution time", { exact: true }).waitFor();
    await page.locator(".plan-step button").nth(1).click();
    await button("Maximize results").click();
    await shot("plan");
    assert.equal(await page.locator(".plan-step").count(), 4);
    await button("Restore editor").click();

    // Verify that aliases, grouping and the measured plan use the same parameters.
    await button("Query Builder").click();
    await button("Reset").click();
    await page.getByLabel("Source table").selectOption("retail.orders");
    await page.getByLabel("Select t1.customerid", { exact: true }).check();
    await page.getByLabel("Select t1.total", { exact: true }).check();
    await page.getByLabel("Function t1.total").selectOption("SUM");
    await page.getByLabel("Alias t1.total").fill("revenue");
    await page.getByLabel("Order t1.total").selectOption("DESC");
    await button("Run query").click();
    await page.getByRole("columnheader", { name: "revenue" }).waitFor();
    assert.equal(await grid.locator("tbody tr").count(), 2);
    assert.equal(await button("Commit").count(), 0);

    const statement = async (sql) => {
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
      }, sql);
      await page.getByRole("button", { name: /Run SQL/ }).click();
      await page.waitForFunction(
        () => !document.querySelector("nav button").disabled,
      );
    };
    await statement(
      "CREATE TABLE retail.pairs(site int, code text, n int, v bigint generated always as rowversion, primary key(site,code))",
    );
    await statement(
      "INSERT INTO retail.pairs(site,code,n) VALUES(3,'a',20),(3,'b',10)",
    );
    await statement("SELECT * FROM retail.pairs");
    await grid.getByText("10", { exact: true }).dblclick();
    await page.getByLabel("Edit n").fill("15");
    await page.getByLabel("Edit n").press("Enter");
    const readPair = () =>
      api({ op: "get", table: "retail.pairs", id: [3, "b"] });
    const atomic = [];
    await page.route("**/api", async (route) => {
      const command = route.request().postDataJSON();
      if (command.op !== "atomic") return route.continue();
      atomic.push(command);
      if (atomic.length === 1) {
        // Drop the reply after a successful commit to exercise receipt replay.
        const res = await route.fetch();
        assert.equal((await res.json()).ok.applied, 1);
        return route.fulfill({
          status: 200,
          body: "",
          contentType: "application/json",
        });
      }
      await route.continue();
    });
    await commit();
    await page.getByText(/Commit outcome unknown/).waitFor();
    const after = await readPair();
    assert.equal(after.n, 15);
    await button("Retry commit").click();
    await button("Commit changes").click();
    await grid.getByText("15", { exact: true }).waitFor();
    await page.waitForFunction(
      () => !document.querySelector("nav button").disabled,
    );
    assert.equal(atomic.length, 2);
    assert.deepEqual(atomic[0], atomic[1]);
    assert.deepEqual(await readPair(), after);
    await page.unroute("**/api");

    await statement("BEGIN");
    await statement("UPDATE retail.inventory SET quantity=7 WHERE id=1");
    await statement("SELECT * FROM retail.pairs");
    await grid.getByText("15", { exact: true }).dblclick();
    await page.getByLabel("Edit n").fill("36");
    await page.getByLabel("Edit n").press("Enter");
    await commit();
    await page.getByText(/open transaction/).waitFor();
    assert.deepEqual(await readPair(), after);
    assert.equal(
      (await api({ op: "get", table: "retail.inventory", id: 1 })).quantity,
      1,
    );
    await button("Rollback").click();
    await statement("SELECT quantity FROM retail.inventory WHERE id=1");
    await grid.getByText("7", { exact: true }).waitFor();
    await statement("ROLLBACK");

    await page.setViewportSize({ width: 390, height: 850 });
    await button("ER Diagram").click();
    await page.getByTitle("Zoom in", { exact: true }).click();
    await page.getByTitle("Fit diagram").click();
    assert.deepEqual(
      await page
        .locator(".diagram-tools button")
        .evaluateAll((all) =>
          all
            .filter((b) => b.scrollWidth > b.clientWidth)
            .map((b) => b.textContent),
        ),
      [],
    );
    await shot("small-erd");
    assert.equal(
      await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      ),
      false,
    );
    await button("Query Builder").click();
    await page.getByLabel("Source table").waitFor();
    await shot("small-builder");
    assert.equal(
      await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      ),
      false,
    );

    // Metadata and editing stay within the second account's grants.
    await page.setViewportSize({ width: 1340, height: 850 });
    for (const sql of [
      "create table retail.composite (region int, code int, label text, primary key(region,code))",
      "create table retail.items (id int primary key, area int, product int, foreign key(area,product) references retail.composite(region,code))",
      "insert into retail.composite(region,code,label) values(1,7,'West'),(2,7,'East')",
      "insert into retail.items(id,area,product) values(1,2,7)",
    ])
      await api({ op: "sql", sql });
    await button("Query").click();
    if (!(await page.locator(".tree").isVisible()))
      await page.getByTitle("Toggle database navigator").click();
    await page
      .locator(".tree")
      .getByRole("button", { name: "items", exact: true })
      .click();
    await keyCell.click({ button: "right" });
    await page
      .getByRole("menuitem", { name: /Follow foreign key.*retail.composite/i })
      .click();
    await button("East").waitFor();
    assert.equal(await button("West").count(), 0);
    await button("Back to retail.items").click();
    await page
      .locator(".tree")
      .getByRole("button", { name: "orderitems", exact: true })
      .click();
    await page
      .locator(".output:not([hidden]) .fk-value")
      .filter({ hasText: /^11$/ })
      .first()
      .click({ button: "right" });
    await page
      .getByRole("menuitem", { name: /Follow foreign key.*retail.orders/i })
      .click();
    await button("Back to retail.orderitems").waitFor();
    await keyCell.click({ button: "right" });
    await follow.click();
    await button("Jānis").waitFor();
    await button("Back to retail.orders · reference").click();
    await button("Back to retail.orderitems").click();
    const restricted = randomUUID();
    await api({ op: "user", user: "reader", password: restricted });
    await api({
      op: "grant",
      user: "reader",
      scope: "retail.orders",
      level: "r",
    });
    await api({
      op: "set_columns",
      user: "reader",
      table: "retail.orders",
      read: ["id", "status"],
      write: [],
    });
    page.once("dialog", (dialog) => dialog.dismiss());
    await button("Sign out").click();
    await button("Sign out").waitFor();
    page.once("dialog", (dialog) => dialog.accept());
    await button("Sign out").click();
    await page.getByLabel("Database user").fill("reader");
    await page.getByLabel("Password", { exact: true }).fill(restricted);
    await button("Sign in").click();
    await orders.click();
    await page.getByText("Rows 1–16").waitFor();
    assert.equal(await page.locator(".fk-value").count(), 0);
    await button("Toggle live sessions").click();
    await page
      .locator(".dock")
      .getByText(/requires administrator/)
      .waitFor();
    assert.equal(await sessions.count(), 0);
    await page.getByTitle("Close live sessions").click();
    await editStatus("Dispatched", "Forbidden");
    await commit();
    await page.getByText(/Commit rejected/).waitFor();
    assert.equal((await read(11)).status, "Dispatched");
    await button("Rollback").click();
    await button("ER Diagram").click();
    await button("Diagram table retail.orders").waitFor();
    assert.equal(await page.locator(".entity").count(), 1);
    assert.equal(await page.locator(".entity .attribute").count(), 2);
    assert.equal(await page.locator(".edges .wire").count(), 0);
    await button("Query Builder").click();
    assert.equal(await page.locator(".source-card label").count(), 2);
  } catch (e) {
    await shot("failure");
    console.log(errors, await page.getByRole("alert").allInnerTexts());
    throw e;
  }
  assert.deepEqual(errors, []);
  console.log("Studio browser checks passed");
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

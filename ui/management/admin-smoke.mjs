import assert from "node:assert/strict";
import { request } from "node:http";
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
const env = {
  PULSE_STUDIO_ORIGIN: "https://studio.example.org",
  PATH: "",
  PULSE_SHUTDOWN_STDIN: "parent",
};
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
  const proxy = (host, origin, path = "/health") =>
    new Promise((resolve, reject) => {
      request(url + path, { headers: { host, origin } }, (res) => {
        res.resume();
        resolve(res.statusCode);
      })
        .on("error", reject)
        .end();
    });
  assert.equal(await proxy("studio.example.org", env.PULSE_STUDIO_ORIGIN), 200);
  assert.equal(
    await proxy("studio.example.org", "https://other.example.org"),
    403,
  );
  assert.equal(await proxy("other.example.org", env.PULSE_STUDIO_ORIGIN), 403);
  assert.equal(
    await proxy("studio.example.org", env.PULSE_STUDIO_ORIGIN, "/mcp"),
    403,
  );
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
  const errors = [];
  async function signIn(user, secret) {
    const page = await browser.newPage({
      viewport: { width: 1440, height: 925 },
    });
    page.setDefaultTimeout(7500);
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(url);
    await page.getByLabel("Database user").fill(user);
    await page.getByLabel("Password", { exact: true }).fill(secret);
    await press(page, "Sign in");
    await page.locator(".tree [title='retail.customers']").waitFor();
    return page;
  }
  async function press(page, name) {
    await page.getByRole("button", { name, exact: true }).click();
  }
  async function shot(page, name) {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({
        animations: "disabled",
        path: join(process.env.STUDIO_SHOTS, name + ".png"),
      });
  }
  const opPassword = randomUUID();
  const admin = await signIn("admin", password);
  await press(admin, "Query");
  await admin.locator(".tree [title='retail.products']").click();
  await press(admin, "Compare");
  await admin.getByText("No changes since the baseline").waitFor();
  await api({
    op: "sql",
    sql: "update retail.products set name='Changed name' where id=42",
  });
  await api({
    op: "sql",
    sql: "insert into retail.products(id,name) values (78,'Spare')",
  });
  await press(admin, "Check now");
  await admin
    .locator(".compare")
    .getByText("1 added", { exact: true })
    .waitFor();
  await admin
    .locator(".compare")
    .getByText("1 changed", { exact: true })
    .waitFor();
  await admin
    .locator(".delta")
    .getByText(/Changed name/)
    .waitFor();
  await shot(admin, "compare");
  await press(admin, "Use latest");
  await admin.getByText("No changes since the baseline").waitFor();
  await admin.getByTitle("Remove baseline").click();
  await press(admin, "Access");
  await press(admin, "New operator");
  await admin.getByLabel("Operator name").fill("operator");
  await admin.locator(".accounts input[name=password]").fill(opPassword);
  await admin.locator(".accounts input[name=confirm]").fill(opPassword);
  await press(admin, "Create operator");
  await admin.getByText(/Created operator/).waitFor();
  const grants = admin
    .locator("form.bar")
    .filter({ has: admin.getByPlaceholder("User", { exact: true }) });
  await grants.locator("[name=user]").fill("operator");
  await grants.locator("[name=scope]").fill("retail.*");
  await grants.locator("[name=level]").selectOption("RW");
  await grants.getByRole("button", { name: "Apply", exact: true }).click();
  await admin
    .locator(".access-list tr")
    .filter({ hasText: "retail.customers" })
    .locator('svg[aria-label="Allowed"]')
    .nth(3)
    .waitFor();
  await admin.getByLabel("Compare with").selectOption("admin");
  await admin.getByLabel("Differences only").check();
  await admin.locator(".access-list td.different").first().waitFor();
  await shot(admin, "permissions");

  const operator = await signIn("operator", opPassword);
  const openReview = async () => {
    await operator
      .getByRole("button", { name: "Jānis", exact: true })
      .click({ button: "right" });
    await operator
      .getByRole("menuitem", { name: /Preview cascade delete/ })
      .click();
    await operator.locator(".impact-summary").waitFor();
  };
  await operator.locator(".tree [title='retail.customers']").click();
  await openReview();
  const dialog = operator.getByRole("dialog", {
    name: "Cascade delete preview",
  });
  await dialog.getByText("9 rows", { exact: true }).waitFor();
  await dialog.getByRole("button", { name: /retail.orders/ }).click();
  await dialog
    .getByRole("button", { name: /retail.orders/, pressed: true })
    .waitFor();
  await dialog.getByText("Completed", { exact: true }).first().waitFor();
  assert.equal(
    await dialog.locator(".impact-scroll input,.impact-scroll button").count(),
    0,
  );
  await shot(operator, "cascade");
  await press(operator, "Request approval");
  await dialog.getByText(/Awaiting approval/).waitFor();
  assert.equal(await dialog.getByText("Approve reviewed plan").count(), 0);
  await operator.getByTitle("Close cascade preview").click();
  const customer = () => api({ op: "get", table: "retail.customers", id: 1 });
  assert.equal((await customer()).name, "Jānis");
  await press(admin, "Approvals");
  await press(admin, "Review rows");
  await admin.getByRole("dialog").getByText("Jānis", { exact: true }).waitFor();
  await shot(admin, "approval");
  await press(admin, "Approve reviewed plan");
  await admin.getByText(/Only the requester can execute/).waitFor();
  assert.equal((await customer()).name, "Jānis");
  await openReview();
  await press(operator, "Execute approved plan…");
  const confirm = operator.getByRole("button", {
    name: "Confirm cascade delete",
  });
  assert.ok(await confirm.isDisabled());
  await operator.getByLabel("Type DELETE").fill("DELETE");
  await confirm.click();
  await dialog.getByText(/Committed · 9 deleted/).waitFor();
  await press(operator, "Done");
  await operator.getByText("Rows 1–1", { exact: true }).waitFor();
  assert.equal(await customer(), null);
  assert.equal(
    (await api({ op: "get", table: "retail.customers", id: 2 })).name,
    "Māra",
  );
  await admin.getByTitle("Close cascade preview").click();
  await press(admin,"Operations");
  await press(admin, "Sessions");
  await admin
    .locator(".session-table button")
    .filter({ hasText: "operator" })
    .first()
    .click();
  admin.once("dialog", (d) => d.accept());
  await press(admin, "Disconnect session");
  await admin.getByText("Session disconnected.", { exact: true }).waitFor();
  assert.ok(
    !(await api({ op: "sessions" })).sessions.some(
      (s) => s.user === "operator",
    ),
  );
  assert.deepEqual(errors, []);
  console.log(
    "Compare, effective permissions and two-login cascade review passed",
  );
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

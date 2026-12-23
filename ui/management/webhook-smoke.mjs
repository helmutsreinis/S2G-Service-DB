import { createServer } from "node:http";
import { createHmac, timingSafeEqual } from "node:crypto";
import { chromium } from "playwright-core";
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
const exe = resolve(process.argv[2] || "target/release/pulsedb");
const root = realpathSync(tmpdir());
const tmp = mkdtempSync(join(root, "pulsedb-browser-"));
const dir = join(tmp, "synthetic");
const pw = randomBytes(24).toString("hex");
const opt = {
  env: {
    ...process.env,
    PULSE_PASSWORD: pw,
    PULSE_MAINTENANCE_DIR: tmp,
    PULSE_MAINTENANCE_WAIT_MS: "5000",
    PULSE_MAINTENANCE_TARGET_MS: "5",
  },
  windowsHide: true,
};

const key = randomBytes(32).toString("hex"),
  received = [];
const receiver = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const bytes = Buffer.concat(chunks),
    h = req.headers,
    id = h["idempotency-key"];
  const expected = createHmac("sha256", key)
    .update("v1." + h["x-pulsedb-timestamp"] + "." + id + ".")
    .update(bytes)
    .digest();
  assert.ok(
    timingSafeEqual(expected, Buffer.from(h["x-pulsedb-signature"], "hex")),
  );
  assert.equal(req.method, "PATCH");
  assert.equal(req.url, "/events?region=north+%26+east");
  assert.equal(h["x-team"], "demo");
  assert.equal(h["x-pulsedb-test"], "true");
  assert.deepEqual(JSON.parse(bytes), { item: 42 });
  received.push(id);
  res.writeHead(received.length % 2 === 1 ? 302 : 204, {
    Location: "/must-not-follow",
  });
  res.end();
});
let server, browser;
try {
  receiver.listen(0, "127.0.0.1");
  await once(receiver, "listening");
  Object.assign(opt.env, {
    PULSE_HOOK_KEY: key,
    PULSE_HOOK_SECRET_NORTH: randomBytes(32).toString("hex"),
    PULSE_FIXTURE_ADDR: "127.0.0.1:" + receiver.address().port,
    PULSE_HOOK_ENDPOINTS: JSON.stringify([
      {
        url: "https://hooks.example.invalid/north",
        methods: ["POST"],
        auth: "hmac",
        secret_ref: "NORTH",
        tables: ["retail.scoped"],
        binding: { principal: "north_export", tenant: "north" },
      },
      {
        url: "https://hooks.example.invalid/orders",
        methods: ["PUT"],
        auth: "bearer",
        secret_ref: "WAREHOUSE",
        tables: ["retail.products"],
      },
      {
        url: "https://hooks.example.invalid/orders",
        token_url: "https://issuer.example.invalid/token",
        scope: "orders.write",
        methods: ["POST"],
        auth: "oauth2",
        secret_ref: "ISSUER",
        tables: ["retail.products"],
      },
    ]),
    PULSE_HOOK_SECRET_ISSUER: JSON.stringify({
      client_id: "sample",
      client_secret: randomBytes(32).toString("hex"),
    }),
    PULSE_HOOK_SECRET_WAREHOUSE: randomBytes(32).toString("hex"),
  });
  for (const step of ["init", "seed", "checkpoint"])
    execFileSync(exe, [step, dir], opt);
  server = spawn(exe, ["serve", dir], {
    windowsHide: true,
    env: { ...opt.env, PULSE_PASSWORD: "" },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const rl = createInterface({ input: server.stdout });
  const [line] = await once(rl, "line", { signal: AbortSignal.timeout(10000) });
  const url = "http://" + JSON.parse(line).http;
  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || "chrome",
    headless: true,
  });
  // Configure the protected source once. Only preview this endpoint.
  const table = "retail.scoped";
  const request = await browser.newContext();
  const post = async (q, token) => {
    const reply = await request.request.post(url + (token ? "/api" : "/login"), {
      headers: token ? { Authorization: "Bearer " + token } : {},
      data: q,
    });
    const data = await reply.json();
    assert.ok(!data.error, data.error);
    return data.token;
  };
  const token = await post({user:"admin", password:pw});
  for (const q of [
    {op:"sql",sql:"create table retail.scoped(id int primary key, org text not null, title text)"},
    {op:"protect_table",table,column:"org"},
    {op:"issue_service_key",table,user:"north_export",level:"r",tenant:"north",expires:Math.floor(Date.now()/1000)+3600},
    {op:"set_columns",table,user:"north_export",read:["id","title"],write:[]},
    {op:"insert_many",table,rows:[{id:1,org:"south",title:"Other"},{id:2,org:"north",title:"Own"}]},
    {op:"logout"},
  ]) await post(q,token);
  await request.close();
  for (const width of [1340, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on("pageerror", (err) => errors.push(err.message));
    await page.goto(url);
    await page.getByLabel("Password").fill(pw);
    await page.getByRole("button", { name: /Sign in/ }).click();

    const button = (name) => page.getByRole("button", { name, exact: true });
    const label = (name) =>
      [
        "Source table",
        "Method",
        "Approved URL",
        "Column",
        "Operator",
        "Saved webhook",
      ].includes(name)
        ? page.getByRole("combobox", { name, exact: true })
        : page.getByLabel(name, { exact: true });
    const fits = async () =>
      assert.equal(
        await page.evaluate(
          () =>
            document.documentElement.scrollWidth > innerWidth ||
            [...document.querySelectorAll(".wh-card")].some(
              (el) => el.scrollWidth > el.clientWidth + 1,
            ),
        ),
        false,
      );
    page.on("dialog", (dialog) => dialog.accept());
    try {
      await button("Data flow").click();
      await button("+ New webhook").click();
      await label("Hook name").fill("demo_" + width);
      await label("Source table").selectOption("retail.products");
      await label("Approved URL").selectOption("1");
      assert.equal(
        await label("Credential reference").inputValue(),
        "WAREHOUSE",
      );
      assert.equal(await label("Method").inputValue(), "PUT");
      assert.ok(
        !(await page.locator("body").innerText()).includes(
          opt.env.PULSE_HOOK_SECRET_WAREHOUSE,
        ),
      );
      await label("Approved URL").selectOption("2");
      await page.getByText("OAuth client credentials").waitFor();
      await page.getByText("https://issuer.example.invalid/token").waitFor();
      assert.equal(await label("Credential reference").inputValue(), "ISSUER");
      assert.ok(
        !(await page.locator("body").innerText()).includes(
          JSON.parse(opt.env.PULSE_HOOK_SECRET_ISSUER).client_secret,
        ),
      );
      await fits();
      await label("Approved URL").selectOption("0");
      await label("Method").selectOption("PATCH");
      await button("+ Add header").click();
      await label("header name 1").fill("X-Team");
      await label("header value 1").fill("demo");
      await button("+ Add parameter").click();
      await label("parameter name 1").fill("region");
      await label("parameter value 1").fill("north & east");
      await fits();
      await button("Events & filters").click();
      await label("UPDATE").check();
      await button("+ Add filter").click();
      await label("Column").selectOption("name");
      await label("Operator").selectOption("prefix");
      await label("Value").fill("atl");
      await label("Ignore case").check();
      await fits();
      await button("Payload").click();
      await label("JSON template").fill('{"item":"{{NEW.id}}"}');
      await button("Retries").click();
      await label("Max attempts").fill("3");
      await button("Create webhook").click();
      await page.getByText("Revision 1", { exact: true }).waitFor();
      await label("Row key").fill("42");
      await button("Preview payload").click();
      await page.getByText("Matches filters").waitFor();
      assert.equal(received.length, width === 1340 ? 0 : 2);
      await fits();
      await button("Send test").click();
      await page.getByText(/Test queued/).waitFor();
      await button("View deliveries →").click();
      for (
        let i = 0;
        i < 30 &&
        !(await page
          .locator(".wh-history details summary")
          .filter({ hasText: "HTTP 302" })
          .count());
        i++
      ) {
        await page.waitForTimeout(100);
        await button("Refresh").click();
      }
      const dead = page
        .locator(".wh-history summary")
        .filter({ hasText: "demo_" + width })
        .filter({ hasText: "HTTP 302" });
      await dead.click();
      await button("Replay delivery").click();
      for (let i = 0; i < 40 && received.length % 2; i++)
        await page.waitForTimeout(100);
      assert.equal(received.length, width === 1340 ? 2 : 4);
      assert.equal(received.at(-1), received.at(-2));
      await fits();
      await button("Data flow").click();
      await label("Saved webhook").selectOption("demo_" + width);
      await button("Pause").click();
      await button("Resume").click();
      await button("Pause").waitFor();
      await button("Retries").click();
      await label("Max attempts").fill("4");
      await button("Save changes").click();
      await page.getByText("Revision 2", { exact: true }).waitFor();
      await button("Delivery").click();
      await button("Refresh workers").click();
      await label("Parallel requests").fill("3");
      await page
        .getByRole("combobox", { name: "Delivery order" })
        .selectOption("key");
      await label("Batch events").check();
      await label("Max events").fill("25");
      await label("Max bytes").fill("20480");
      await label("Flush interval (ms)").fill("400");
      await fits();
      await button("Save changes").click();
      await page.getByText("Revision 3", { exact: true }).waitFor();
      await button("Delivery").click();
      assert.equal(await label("Parallel requests").inputValue(), "3");
      assert.equal(
        await page
          .getByRole("combobox", { name: "Delivery order" })
          .inputValue(),
        "key",
      );
      assert.equal(await label("Max events").inputValue(), "25");
      await label("Row key").fill("42");
      await button("Preview payload").click();
      await page.getByText("Matches filters").waitFor();
      const batch = JSON.parse(
        await page.locator(".wh-preview .wh-code").last().innerText(),
      );
      assert.equal(batch.events.length, 1);
      assert.deepEqual(batch.events[0].body, { item: 42 });
      assert.equal(received.length, width === 1340 ? 2 : 4);
      await fits();
      await button("Delivery limits").click();
      const rate = width === 1340 ? "30" : "15";
      await label("Requests per second").fill(rate);
      await label("Burst size").fill("4");
      await label("Failures to open").fill("3");
      await label("Cooldown (ms)").fill("1500");
      await label("Pending events").fill("500");
      await label("Total records").fill("3000");
      await label("Reserved bytes").fill("16777216");
      await button("Save limits").click();
      await page
        .getByRole("status")
        .filter({ hasText: "Delivery limits saved" })
        .waitFor();
      await fits();
      await button("Refresh metrics").click();
      assert.equal(await label("Requests per second").inputValue(), rate);
      assert.equal(await label("Burst size").inputValue(), "4");
      await page
        .getByRole("combobox", { name: "Destination host" })
        .selectOption("issuer.example.invalid");
      await page.getByText("Token issuer circuit").waitFor();
      await fits();
      await button("Webhook editor").click();
      await page.getByText("Matches filters").waitFor();
      await button("+ New webhook").click();
      await label("Hook name").fill("tenant_" + width);
      await label("Source table").selectOption(table);
      await page.getByText(/Choose an approved destination bound to a tenant/).waitFor();
      assert.equal(await button("Create webhook").isDisabled(), true);
      await label("Approved URL").selectOption("1");
      await page.getByText("north_export", {exact:true}).waitFor();
      await fits();
      await button("Payload").click();
      await label("org").uncheck();
      await label("id").check();
      await label("title").check();
      await button("Preview payload").click();
      await page.getByText("Matches filters").waitFor();
      const scoped = JSON.parse(await page.locator(".wh-preview .wh-code").last().innerText());
      assert.equal(scoped.key, 2);
      assert.deepEqual(scoped.current, {id:2,title:"Own"});
      assert.equal(await button("Send test").isDisabled(), true);
      await fits();
      assert.deepEqual(errors, []);
      console.log("Webhook browser passed at " + width + "px");
    } catch (err) {
      console.error(errors, await page.getByRole("alert").allTextContents());
      throw err;
    } finally {
      await page.close();
    }
  }
} finally {
  receiver.close();
  if (browser) await browser.close();
  if (server && server.exitCode === null) {
    const exited = once(server, "exit");
    server.kill();
    await exited;
  }
  if (
    dirname(realpathSync(tmp)) === root &&
    tmp.startsWith(join(root, "pulsedb-browser-"))
  )
    rmSync(tmp, { recursive: true, force: true });
}

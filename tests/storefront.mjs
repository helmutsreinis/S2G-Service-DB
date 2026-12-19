import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { withDemo, pickupMigration } from "../examples/storefront/demo.mjs";
import { connect } from "../examples/storefront/server.mjs";

async function browserTest(url, update) {
  const { chromium } = createRequire(
    new URL("../ui/management/package.json", import.meta.url),
  )("playwright-core");
  const browser = await chromium.launch({
    channel: process.env.CHROME_CHANNEL || "chrome",
    headless: true,
  });
  try {
    const page = await browser.newPage({
      viewport: { width: 1366, height: 920 },
    });
    page.setDefaultTimeout(5000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("response", (response) => {
      if (!response.ok()) errors.push(response.status() + " " + response.url());
    });
    await page.route("**/*", (route) => {
      const req = route.request();
      if (!req.url().startsWith(url + "/") || req.headers().authorization) {
        errors.push("Unexpected browser request");
        return route.abort();
      }
      return route.continue();
    });
    const button = (name) => page.getByRole("button", { name, exact: true });
    const click = (name) => button(name).click();
    const card = (name) => page.locator(".item").filter({ hasText: name });
    const modal = page.locator("dialog");
    async function checkLayout(label) {
      assert.ok(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
      assert.ok(
        await page.evaluate(() =>
          Array.from(document.images).every((i) => i.naturalWidth > 0),
        ),
      );
      if (process.env.STORE_SCREENSHOTS)
        await page.screenshot({
          path: "examples/storefront/.run/" + label + ".png",
        });
    }
    await page.goto(url);
    await card("Riga task chair").waitFor();
    await page.waitForLoadState("networkidle");
    await checkLayout("desktop");
    await page.setViewportSize({ width: 768, height: 960 });
    await checkLayout("tablet");
    await page.setViewportSize({ width: 320, height: 680 });
    await checkLayout("narrow");
    await page.setViewportSize({ width: 390, height: 844 });
    await checkLayout("mobile");
    await click("Next scene");
    await page.locator("#feature").click();
    assert.equal(await modal.locator("h2").innerText(), "Amber glass pendant");
    await modal.getByText(/Ready for pickup in 2 business days/).waitFor();
    await page.keyboard.press("Escape");
    await click("Search");
    await page.fill("#query", "bowl");
    assert.equal(await page.locator("article").count(), 1);
    await click("Save Stoneware bowl");
    await click("Close search");
    await click("Saved pieces");
    assert.equal(await page.locator("article").count(), 1);
    await card("Stoneware bowl").click();
    await modal.locator(".place").filter({ hasText: "Tallinn" }).click();
    await click("Add to pickup list");
    await click("Increase Stoneware bowl");
    assert.match(await modal.innerText(), /€44/);
    await checkLayout("list");
    await click("Close");
    await page.reload();
    await click("Pickup list (2)");
    assert.match(await modal.innerText(), /Pickup in Tallinn/);
    await update();
    await click("Check availability");
    await modal.getByText("Only 1 in Tallinn").waitFor();
    await click("Decrease Stoneware bowl");
    await click("Remove Stoneware bowl");
    await click("Browse all pieces");
    await click("Storage");
    await click("Search");
    await page.fill("#query", "no matches");
    await click("Show all pieces");
    assert.equal(await page.locator("article").count(), 18);
    await click("Close search");
    await click("Lighting");
    assert.equal(await page.locator("article").count(), 4);
    await page.selectOption("#sort", "low");
    assert.match(
      await page.locator(".item").first().innerText(),
      /Nord reading light/,
    );
    await card("Nord reading light").click();
    await click("Add to pickup list");
    // The server received the POST, but the browser never saw the receipt.
    let original;
    await page.route(
      "**/checkout",
      async (route) => {
        original = route.request().postDataJSON();
        const response = await route.fetch();
        assert.equal(response.status(), 200);
        await route.abort();
      },
      { times: 1 },
    );
    await click("Place demo order");
    await button("Retry same order").waitFor();
    await page.reload();
    await click("Pickup list (1)");
    const replay = page.waitForResponse(url + "/checkout");
    await click("Retry same order");
    const receipt = await (await replay).json();
    assert.equal(receipt.id, original.id);
    assert.equal(receipt.replay, true);
    await modal.getByText("Demo order confirmed").waitFor();
    await checkLayout("confirmed");
    await click("Continue browsing");
    await button("Pickup list (0)").waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}
await withDemo(
  process.argv[2],
  async ({ url }, reader, admin) => {
    const query = await connect(reader);
    const control = await connect(admin);
    const catalogue = () => fetch(url + "/catalogue");
    const read = async () => await (await catalogue()).json();
    const data = await read();
    assert.equal(data.products.length, 18);
    assert.ok(data.products.every((p) => p.pickupDays === 2));
    assert.equal((await control(pickupMigration)).applied, false);
    assert.equal((await control({ op: "migrations" })).length, 3);
    await assert.rejects(query(pickupMigration), { code: "DENIED" });
    await assert.rejects(control({ ...pickupMigration, name: "changed" }), {
      code: "MIGRATION_MISMATCH",
    });
    for (const [sql, code] of [
      ["create database market", "DATABASE_EXISTS"],
      ["create table market.products(id int primary key)", "TABLE_EXISTS"],
      [
        "create table missing.products(id int primary key)",
        "DATABASE_NOT_FOUND",
      ],
      [
        "create table if not exists market.products(id int primary key)",
        "SCHEMA_MISMATCH",
      ],
    ])
      await assert.rejects(control({ op: "sql", sql }), { code });
    assert.deepEqual(
      data.hubs.map((h) => h.city),
      ["Rīga", "Tallinn", "Vilnius"],
    );
    assert.deepEqual(data.products.find((p) => p.id === 3).stock, {
      1: 37,
      2: 44,
      3: 51,
    });
    assert.equal(data.products.find((p) => p.id === 2).cents, 7950);
    for (const path of ["/", "/catalogue", "/app.js", "/style.css"]) {
      const res = await fetch(url + path);
      assert.equal(res.status, 200);
      const body = await res.text();
      assert.doesNotMatch(
        body,
        /reorder_at|market\.products|market\.customers|Authorization/i,
      );
      assert.ok(
        !body.includes(reader.password) && !body.includes(admin.password),
      );
    }
    assert.equal((await fetch(url + "/api")).status, 404);
    assert.equal((await fetch(url + "/catalogue?query=test")).status, 404);
    assert.equal(
      (await fetch(url + "/catalogue", { method: "POST" })).status,
      405,
    );
    await assert.rejects(
      query({ op: "sql", sql: "select email from market.customers" }),
      /DENIED/,
    );
    await assert.rejects(
      query({ op: "sql", sql: "select reorder_at from market.stock" }),
      /DENIED/,
    );
    const change = {
      op: "update",
      table: "market.stock",
      id: 41,
      row: { available: 1 },
    };
    await assert.rejects(query(change), /DENIED/);
    const update = () => control(change);
    if (process.argv.includes("--browser")) await browserTest(url, update);
    else await update();
    assert.equal((await read()).products.find((p) => p.id === 14).stock[2], 1);
    await control({ op: "sql", sql: "alter user storefront revoke sessions" });
    const rejected = await catalogue();
    assert.equal(rejected.status, 503);
    assert.deepEqual(await rejected.json(), { error: "Catalogue unavailable" });
    await control({ op: "logout" });
  },
  process.argv
    .find((a) => a.startsWith("--upgrade-from="))
    ?.slice("--upgrade-from=".length),
);
console.log("Storefront checks passed.");

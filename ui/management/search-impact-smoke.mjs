import assert from "node:assert/strict";
import { join } from "node:path";

// A separate workspace on the disposable retail sample. The UI must issue
// only reads, even for malformed selections and a simulated cancellation.
export async function searchImpact(browser, url, password, api) {
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
  });
  page.setDefaultTimeout(15000);
  const errors = [],
    commands = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    if (r.url() === url + "/api") commands.push(r.postDataJSON());
  });
  const button = (name) => page.getByRole("button", { name, exact: true });
  const shot = async (name) => {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({
        path: join(process.env.STUDIO_SHOTS, name + ".png"),
      });
  };
  const editor = page.locator(".cm-content:visible").first();
  const write = async (sql) => {
    await editor.press("Control+a");
    await page.keyboard.insertText(sql);
  };
  try {
    await page.goto(url);
    await page.getByLabel("Password", { exact: true }).fill(password);
    await button("Sign in").click();
    await page.locator(".tree .leaf").first().waitFor();
    await button("Switch to light mode").click();
    await page.keyboard.press("Control+Shift+f");
    const find = page.getByLabel("Search for a value");
    await find.fill("rĪg");
    await button("Search").click();
    await page.getByText("3 matches in 3 tables").waitFor();
    assert.equal(
      await page.locator(".search-hit mark").first().innerText(),
      "Rīg",
    );
    await page.getByText("metadata.tags[0]", { exact: true }).waitFor();
    await shot("search-data");
    await page.getByLabel("Exact value").check();
    await button("Search").click();
    await page.getByText(/No matching values/).waitFor();
    await page.getByLabel("Search database").selectOption("retail");
    await page
      .getByLabel("Search table", { exact: true })
      .selectOption("retail.orders");
    await find.fill("rīga");
    await button("Search").click();
    await page.getByText("1 match in 1 table", { exact: true }).waitFor();
    await page.getByLabel("Match case").check();
    await button("Search").click();
    await page.getByText(/No matching values/).waitFor();
    await find.fill("Rīga");
    await find.press("Enter");
    await button("Open row").click();
    await page
      .getByRole("button", { name: "Completed", exact: true })
      .first()
      .waitFor();
    assert.equal(
      await page.getByLabel("Parameters", { exact: true }).inputValue(),
      '{"key0":11}',
    );
    assert.match(await editor.innerText(), /WHERE id = @key0/);
    const review = page.getByRole("dialog", { name: "SQL impact preview" });
    await write(
      "UPDATE retail.orders SET status = 'Shipped', total = 31.25 WHERE id = @key0;",
    );
    await button("Preview impact").click();
    await review.getByText("1 matched", { exact: true }).waitFor();
    await review.getByText('"Shipped"', { exact: true }).waitFor();
    await review.getByText("29.99", { exact: true }).waitFor();
    await shot("impact-update");
    await button("Recheck").click();
    await review.getByText("1 matched", { exact: true }).waitFor();
    await page.keyboard.press("Escape");
    await review.waitFor({ state: "detached" });
    await write("DELETE FROM retail.orders WHERE id = @key0;");
    await button("Preview impact").click();
    await review.getByText("1 matched", { exact: true }).waitFor();
    assert.equal(await review.locator(".impact-tables button").count(), 3);
    await review
      .locator(".impact-tables button")
      .filter({ hasText: "retail.orderitems" })
      .click();
    assert.equal(await review.locator(".impact-row").count(), 2);
    await shot("impact-delete");
    await review.getByLabel("Filter impact rows").fill("102");
    assert.equal(await review.locator(".impact-row").count(), 1);
    await button("Back to editor").click();
    assert.equal(
      (await api({ op: "get", table: "retail.orders", id: 11 })).status,
      "Completed",
    );
    assert.equal(
      (await api({ op: "get", table: "retail.orderitems", id: 102 })).orderid,
      11,
    );
    await write(
      "UPDATE retail.orders SET status = 'Reviewed' WHERE id = @key0;\nSELECT * FROM retail.orders;",
    );
    await editor.press("Control+Home");
    await editor.press("Shift+End");
    await button("Preview impact").click();
    await review.getByText('"Reviewed"', { exact: true }).waitFor();
    assert.doesNotMatch(await review.locator("pre").innerText(), /SELECT/);
    await button("Back to editor").click();
    await write("SELECT * FROM retail.orders");
    await button("Preview impact").click();
    await review.getByRole("alert").waitFor();
    await button("Back to editor").click();
    await button("Search data").click();
    await button("Clear").click();
    // Hold the first scan so the stop path is deterministic even on tiny stores.
    let resume;
    const gate = new Promise((resolve) => {
      resume = resolve;
    });
    await page.route(url + "/api", async (route) => {
      if (route.request().postDataJSON().op === "search_values") await gate;
      await route.continue();
    });
    await find.fill("LV");
    const started = page.waitForRequest(
      (r) =>
        r.url() === url + "/api" && r.postDataJSON().op === "search_values",
    );
    await button("Search").click();
    const held = await started;
    await button("Stop").click();
    await page.getByText(/Stopped ·/).waitFor();
    const finished = page.waitForResponse((r) => r.request() === held);
    resume();
    await finished;
    await page.unroute(url + "/api");
    await page.getByText(/Stopped ·/).waitFor();
    await page.setViewportSize({ width: 430, height: 800 });
    await button("Switch to dark mode").click();
    await find.fill("Rīga");
    await button("Search").click();
    await page.getByText("3 matches in 3 tables").waitFor();
    await shot("search-narrow");
    assert.ok(
      await page
        .locator(".data-search")
        .evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
    );
    assert.deepEqual(errors, []);
    const issued = commands.filter((q) => q.op === "sql");
    assert.equal(issued.length, 1);
    assert.match(issued[0].sql, /^SELECT /);
    assert.ok(
      commands.some((q) => q.op === "sql_impact" && q.params.key0 === 11),
    );
    assert.ok(commands.some((q) => q.op === "cancel"));
    page.once("dialog", (dialog) => dialog.accept());
    await button("Sign out").click();
    await button("Sign in").waitFor();
    console.log(
      "Search, navigation, cancellation and read-only impact checks passed",
    );
  } catch (e) {
    await shot("search-impact-failure");
    console.log(errors, await page.getByRole("alert").allInnerTexts());
    throw e;
  } finally {
    await page.close();
  }
}

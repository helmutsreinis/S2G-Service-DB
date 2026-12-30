import assert from "node:assert/strict";
import { join } from "node:path";

// studio-smoke supplies a freshly seeded, disposable retail store.
export async function tutorials(browser, url, password) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(7500);
  const errors = [], operations = new Set();
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", r => {
    if (r.url() === url + "/api") operations.add(r.postDataJSON().op);
  });
  const button = name => page.getByRole("button", { name, exact: true });
  const library = page.getByRole("dialog", { name: "Studio tutorials" });
  const card = page.locator(".guide-card");
  const next = () => card.getByRole("button", { name: "Next", exact: true }).click();
  const shot = async name => {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({path: join(process.env.STUDIO_SHOTS, "tutorial-" + name + ".png")});
  };
  const ready = () => page.waitForFunction(() => !document.querySelector("nav button").disabled);
  const start = async name => {
    await button("Tutorials").click();
    await library.getByText(name, { exact: true }).click();
    await page.getByRole("region", { name: name + " tutorial", exact: true }).waitFor();
  };
  try {
    await page.goto(url);
    await page.getByLabel("Password", { exact: true }).fill(password);
    await button("Sign in").click();
    await page.locator(".tree .leaf").first().waitFor();
    const help = button("Start SQL Editor tutorial");
    await help.hover();
    await page.getByRole("tooltip").getByText(/Start tutorial/).waitFor();
    await help.click();
    await card.press("ArrowRight");
    await card.locator("code").waitFor();
    await card.press("ArrowLeft");
    assert.match(await card.innerText(), /1 of 16/);
    await card.getByLabel("Jump to tutorial step").selectOption("6");
    await card.getByRole("heading", { name: "Save the joined SELECT as a view" }).waitFor();
    await card.getByLabel("Jump to tutorial step").selectOption("0");
    await page.getByTitle("Minimize tutorial").click();
    await page.locator(".guide-resume").click();
    await page.keyboard.press("Escape");
    await card.waitFor({state: "detached"});
    await button("Tutorials").click();
    const names = await library.locator("button strong").allTextContents();
    assert.equal(names.length, 14);
    await shot("library");
    await page.keyboard.press("Escape");

    // Every step is reachable with Next alone, including missing targets.
    let total = 0, expanded = 0;
    for (const name of names) {
      await start(name);
      const count = await card.locator(".guide-track i").count();
      assert.ok(count >= 5, name);
      let details = 0;
      for (let i = 0; i < count; ++i) {
        await ready();
        const label = name + " step " + (i + 1);
        assert.ok((await card.innerText()).includes((i + 1) + " of " + count), label);
        if (name === "Users" && i === 1) {
          await card.getByText(/Select Effective access/).waitFor();
          await button("Effective access").click();
        }
        if ((name === "Procedures" && i === 4) || (name === "Approvals" && i === 2)) {
          await card.locator(".guide-missing").waitFor();
        } else {
          await page.locator(".guide-ring:visible").waitFor();
          const box = await card.boundingBox(), ring = await page.locator(".guide-ring").boundingBox();
          assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= 1440 && box.y + box.height <= 900, label);
          assert.ok(box.x >= ring.x + ring.width || box.x + box.width <= ring.x ||
            box.y >= ring.y + ring.height || box.y + box.height <= ring.y, label + " obscures the target");
        }
        if (name === "Query Builder" && i === 1)
          await page.getByLabel("Source table", {exact: true}).selectOption("retail.orders");
        if (name === "SQL Editor" && i === 5) {
          const text = await card.locator("code").innerText();
          await page.getByRole("textbox", { name: "SQL", exact: true }).click();
          await page.keyboard.press("Control+a");
          await page.keyboard.insertText(text);
        }
        if (name === "Query Builder" && i === 2) {
          await shot("builder");
          await page.getByLabel("Add join", {exact: true}).selectOption("retail.customers");
          assert.equal(await page.getByLabel("Join source 1").inputValue(), "t1.customerid");
        }
        if (name === "Query Builder" && i === 4) {
          await button("Add filter").click();
          await page.getByLabel("Filter column 1").selectOption("t1.status");
          await page.getByLabel("Filter value 1").fill("Completed");
          await page.locator(".builder .preview").getByText(/Completed/).waitFor();
        }
        const explanation = card.locator(".guide-detail summary");
        if (await explanation.count()) {
          await explanation.click();
          await card.locator(".guide-detail p").waitFor();
          assert.ok((await card.locator(".guide-detail p").innerText()).length > 70, label);
          if (name === "SQL Editor" && i === 6) await shot("view");
          details++;
        }
        if (i + 1 < count) await next();
      }
      assert.ok(details >= 2, name + " deep dives");
      total += count;
      expanded += details;
      await card.getByRole("button", { name: "Finish" }).click();
      await card.waitFor({state: "detached"});
    }
    const reads = ["list", "stats", "describe", "procedures", "webhook_workspace", "select",
      "delivery_history", "users", "security_policy", "grants", "cascade_plans",
      "monitor", "sessions", "audit", "write_stats"];
    assert.deepEqual([...operations].filter(op => !reads.includes(op)), []);
    console.log("Walked", total, "steps and opened", expanded, "explanations");

    // Follow the cross-tab guide with actual clicks and SQL typed by the learner.
    await button("Switch to light mode").click();
    await start("Procedures");
    await button("SQL Editor").click();
    await card.getByText("2 of 10").waitFor();
    await page.getByTitle("New SQL tab (Alt+N)").click();
    await next();
    await shot("procedure");
    const sql = page.getByRole("textbox", { name: "SQL", exact: true });
    const example = await card.locator("code").textContent();
    await sql.click();
    await page.keyboard.insertText(example);
    await next();
    await page.locator(".toolbar .primary").click();
    await page.getByText("true", {exact: true}).waitFor();
    await next();
    await page.locator('[data-procedure="retail.find_product"]').waitFor();
    await card.locator(".guide-missing").waitFor({state: "detached"});
    await button("Prepare call").click();
    await card.getByText("6 of 10").waitFor();
    assert.equal(await sql.innerText(), "CALL retail.find_product(@item)");
    await page.getByLabel("Parameters", { exact: true }).fill(await card.locator("code").textContent());
    await next();
    await page.locator(".toolbar .primary").click();
    await page.getByRole("cell", { name: "Atlas", exact: true }).waitFor();
    await next();
    await next();
    await ready();
    await page.locator(".procedure ol").waitFor();
    await next();
    await button("Finish").click();
    await button("SQL Editor").click();
    await ready();

    for (const width of [1221, 1080, 941, 800, 741, 590, 390]) {
      await page.setViewportSize({ width, height: 850 });
      assert.deepEqual(await page.locator(".top > button:visible, nav button:visible, .toolbar > button:visible")
        .evaluateAll(buttons => buttons.filter(b => b.scrollWidth > b.clientWidth)
          .map(b => b.title || b.innerText)), [], "Clipped controls at " + width);
      assert.equal(await page.locator(".top").evaluate(bar => bar.scrollWidth <= bar.clientWidth),
        true, "Toolbar overflow at " + width);
    }
    await start("Search data");
    await page.getByLabel("Search for a value").fill("Atlas");
    await next();
    await shot("small");
    await button("Back").click();
    assert.equal(await page.getByLabel("Search for a value").inputValue(), "Atlas");
    await button("ER Diagram").click();
    await card.waitFor({state: "detached"});
    await button("Start ER Diagram tutorial").click();
    await next();
    await page.locator(".guide-ring:visible").waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await ready();
    page.once("dialog", dialog => dialog.accept());
    await button("Sign out").click();
    await page.getByLabel("Password", { exact: true }).waitFor();
    assert.deepEqual(errors, []);
    console.log("Studio tutorial checks passed");
  } catch (e) {
    await shot("failure");
    console.log(await card.allInnerTexts(), errors);
    throw e;
  } finally {
    await page.close();
  }
}

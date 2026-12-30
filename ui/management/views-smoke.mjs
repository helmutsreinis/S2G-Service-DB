import assert from "node:assert/strict";
import { join } from "node:path";

// Only run against studio-smoke's freshly seeded, disposable retail store.
export async function views(browser, url, password) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  const button = name => page.getByRole("button", { name, exact: true });
  const sql = page.getByRole("textbox", { name: "SQL", exact: true });
  const dialog = page.locator("dialog.view-dialog");
  const field = dialog.getByLabel("View name");
  const save = button("Save as View");
  const create = button("Create view");
  const ready = () => page.waitForFunction(() => !document.querySelector("nav button").disabled);
  const shot = async name => {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({path: join(process.env.STUDIO_SHOTS, "view-" + name + ".png")});
  };
  const editor = async text => {
    await sql.click();
    await page.keyboard.press("Control+a");
    await page.keyboard.insertText(text);
  };
  try {
    await page.goto(url);
    await page.getByLabel("Password", { exact: true }).fill(password);
    await button("Sign in").click();
    await page.locator(".tree .leaf").first().waitFor();
    await page.getByTitle("New SQL tab (Alt+N)").click();
    await editor("DELETE FROM retail.orders WHERE id=11");
    await save.click();
    assert.equal(await create.isDisabled(), true);
    await page.keyboard.press("Escape");
    const query = "SELECT o.id AS order_id, c.name AS customer, o.total\nFROM retail.orders o\nJOIN retail.customers c ON o.customerid = c.id";
    await editor("SHOW TABLES;\n" + query);
    await page.keyboard.press("Control+Home");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Control+Shift+End");
    await save.click();
    assert.ok(!(await dialog.locator("pre").innerText()).includes("SHOW TABLES"));
    await field.fill("orders");
    assert.equal(await create.isDisabled(), true);
    await field.fill("bad;name");
    assert.equal(await create.isDisabled(), true);
    await field.fill("customer_orders");
    await shot("editor");
    await create.click();
    await button("Open view").click();
    await ready();
    await page.getByText("Read-only view", {exact:true}).waitFor();
    await page.getByRole("cell", { name: "Jānis", exact: true }).first().waitFor();
    await page.getByTitle("retail.customer_orders",{exact:true}).first().waitFor();
    await shot("results");
    assert.equal(await page.locator(".edit-tools:visible").count(),0);
    await button("Query Builder").click();
    await page.getByLabel("Source table",{exact:true}).selectOption("retail.orders");
    await page.getByLabel("Add join").selectOption("retail.customers");
    for (const col of ["t1.id","t1.total","t2.name"])
      await page.getByLabel("Select " + col, {exact:true}).check();
    await page.getByLabel("Alias t2.name").fill("customer");
    await button("Add filter").click();
    await page.getByLabel("Filter column 1").selectOption("t1.status");
    await page.getByLabel("Filter value 1").fill("Completed");
    await save.click();
    await field.fill("completed_orders");
    assert.match(await dialog.locator("pre").innerText(),/LIMIT 100/);
    await dialog.getByRole("checkbox").uncheck();
    assert.doesNotMatch(await dialog.locator("pre").innerText(), /LIMIT/);
    await shot("builder");
    await create.click();
    await button("Done").click();
    assert.equal(await page.getByLabel("Filter value 1").inputValue(), "Completed");
    await page.getByLabel("Filter tables").fill("completed_orders");
    await page.locator(".tree .view-leaf").click();
    await ready();
    await page.getByRole("cell", { name: "Jānis", exact: true }).first().waitFor();
    assert.match(await sql.innerText(), /retail.completed_orders/);
    await page.getByTitle("New SQL tab (Alt+N)").click();
    await editor("SELECT missing FROM retail.orders");
    await save.click();
    await field.fill("invalid_view");
    await create.click();
    await dialog.getByRole("alert").waitFor();
    await page.setViewportSize({width:390,height:770});
    assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth));
    await button("Cancel").click();
    assert.equal(await sql.innerText(),"SELECT missing FROM retail.orders");
    page.once("dialog", dialog => dialog.accept());
    await button("Sign out").click();
    await page.getByLabel("Password", { exact: true }).waitFor();
    assert.deepEqual(errors, []);
    console.log("Studio native view checks passed");
  } catch (e) {
    await shot("failure");
    console.log(await dialog.allInnerTexts(), errors);
    throw e;
  } finally {
    await page.close();
  }
}

import assert from "node:assert/strict";
import { join } from "node:path";

// Use another login for races and verification. Only the disposable store
// created by studio-smoke receives these changes.
export async function drafts(browser, url, password, api) {
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
  });
  page.setDefaultTimeout(8500);
  const errors = [],
    commits = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    if (r.url() === url + "/api" && r.postDataJSON()?.op === "atomic")
      commits.push(r.postDataJSON());
  });
  const button = (name) => page.getByRole("button", { name, exact: true });
  const shot = async (name) => {
    if (process.env.STUDIO_SHOTS)
      await page.screenshot({
        path: join(process.env.STUDIO_SHOTS, name + ".png"),
      });
  };
  const table = "retail.shipments";
  const update = (id, row) => api({ op: "update", table, id, row });
  const get = (id) => api({ op: "get", table, id });
  const grid = page.locator(".virtual");
  const modal = page.locator(".draft-dialog");
  const edit = async (before, after, field = "status") => {
    await grid
      .getByRole("button", { name: before, exact: true })
      .first()
      .dblclick();
    const cell = page.getByLabel("Edit " + field, { exact: true });
    await cell.fill(after);
    await cell.press("Enter");
  };
  const commit = async () => {
    await button("Commit").click();
    await button("Commit changes").click();
  };
  const ready = async () => {
    await page.waitForFunction(
      () =>
        document.querySelector('[title="Reload table"]')?.disabled === false,
    );
  };
  const reject = async () => {
    await commit();
    await button("Resolve conflicts").click();
    await modal.locator("section").first().waitFor();
  };
  const selectRow = (text) => grid.getByRole("row").filter({ hasText: text });
  try {
    await api({
      op: "sql",
      sql: "create table retail.shipments (id int primary key, customerid bigint not null, code text unique, status text, city text, units int check(units>=1), v bigint generated always as rowversion, foreign key(customerid) references retail.customers(id))",
    });
    await page.goto(url);
    await page.getByLabel("Password", { exact: true }).fill(password);
    await button("Sign in").click();
    await page.locator('.tree [title="retail.shipments"]').click();
    await button("Generate data").click();
    const rows = modal.getByLabel("Rows", { exact: true });
    const seed = modal.getByLabel("Seed", { exact: true });
    await rows.fill("5");
    await seed.fill("42");
    const rule = (k) => modal.getByLabel("Rule for " + k, { exact: true });
    const value = (k) => modal.getByLabel("Value for " + k, { exact: true });
    await rule("code").selectOption("fixed");
    await value("code").fill("duplicate");
    await button("Preview rows").click();
    await modal.getByRole("alert").filter({ hasText: /row 2/i }).waitFor();
    assert.equal(await get(1), null);
    await rule("code").selectOption("pattern");
    await value("code").fill("BOX-{n}");
    await rule("units").selectOption("sequence");
    await value("units").fill("12");
    assert.equal(await modal.getByRole("alert").count(), 0);
    await shot("generator-rules");
    await button("Preview rows").click();
    await button("Stage 5 rows").waitFor();
    assert.equal(await modal.locator("tbody tr").count(), 5);
    assert.equal(await modal.getByText("On insert").count(), 5);
    await shot("generate-data");
    const first = await modal.locator("tbody").innerText();
    await button("Edit rules").click();
    assert.equal(await button("Stage 5 rows").count(), 0);
    await button("Preview rows").click();
    await button("Stage 5 rows").waitFor();
    assert.equal(await modal.locator("tbody").innerText(), first);
    await button("Stage 5 rows").click();
    await grid.getByText("BOX-5", { exact: true }).waitFor();
    assert.equal(await get(1), null);
    assert.equal(commits.length, 0);
    await edit("BOX-1", "Parcel A", "code");
    await commit();
    await ready();
    assert.equal((await get(1)).code, "Parcel A");
    assert.equal((await get(5)).units, 16);
    assert.ok([1, 2].includes((await get(2)).customerid));
    const a = await get(1),
      b = await get(2);
    // Overlap on status, independent edits on city and units.
    await edit(a.status, "Delivered");
    await edit("12", "22", "units");
    await edit("BOX-2", "Parcel B", "code");
    await update(1, { status: "In transit", city: "Tallinn" });
    await update(2, { city: "Paris" });
    await reject();
    assert.equal((await get(1)).units, 12);
    assert.equal((await get(2)).code, "BOX-2");
    assert.ok(await button("Apply to draft").isDisabled());
    await modal.getByText('"In transit"', { exact: true }).waitFor();
    await shot("resolve-conflicts");
    await button("Keep mine").click();
    const refreshed = page.waitForResponse(
      (r) =>
        r.url() === url + "/api" &&
        r.request().postDataJSON().op === "get_many",
    );
    await modal.getByRole("button", { name: "Refresh" }).click();
    await refreshed;
    await modal.locator("section").first().waitFor();
    assert.ok(await button("Apply to draft").isDisabled());
    await button("Keep mine").click();
    await button("Apply to draft").click();
    assert.equal((await get(1)).status, "In transit");
    assert.equal(commits.length, 2);
    await grid.getByText("Tallinn", { exact: true }).waitFor();
    // Race a second time after applying. Latest row version must be checked.
    const version = (await get(1)).v;
    await update(1, { status: "Returned" });
    await reject();
    assert.notEqual(commits.at(-2).operation_id, commits.at(-1).operation_id);
    assert.equal(commits.at(-1).commands[0].equals.v, version);
    await button("Use database").click();
    await button("Apply to draft").click();
    await commit();
    await ready();
    assert.equal((await get(1)).units, 22);
    assert.equal((await get(1)).status, "Returned");
    assert.equal((await get(2)).city, "Paris");
    assert.equal((await get(2)).code, "Parcel B");
    // Discard one missing row, preserve the next update and a new insert.
    await edit("Parcel A", "Unavailable", "code");
    await edit("Parcel B", "Parcel C", "code");
    await button("Add row").click();
    for (const [k, v] of Object.entries({
      id: "7",
      code: "Parcel D",
      customerid: "1",
      units: "18",
    }))
      await page.getByLabel("Insert " + k, { exact: true }).fill(v);
    await button("Stage insert").click();
    await api({ op: "delete", table, id: 1 });
    await reject();
    await button("Discard draft").click();
    await button("Apply to draft").click();
    await commit();
    await ready();
    assert.equal(await get(1), null);
    assert.equal((await get(2)).code, "Parcel C");
    assert.equal((await get(7)).code, "Parcel D");
    await selectRow("Parcel C").getByTitle("Stage row deletion").click();
    await update(2, { status: "Hold" });
    await reject();
    await button("Keep row").click();
    await button("Apply to draft").click();
    await ready();
    assert.equal((await get(2)).status, "Hold");
    await selectRow("Parcel C").getByTitle("Stage row deletion").click();
    await update(2, { status: "Cancelled" });
    await reject();
    await button("Delete latest").click();
    await button("Apply to draft").click();
    assert.equal((await get(2)).status, "Cancelled");
    await commit();
    await ready();
    assert.equal(await get(2), null);
    await button("Generate data").click();
    await button("Cancel").click();
    await ready();
    await button("Switch to light mode").click();
    await button("Generate data").click();
    await rows.fill("2");
    await seed.fill("308");
    await button("Preview rows").click();
    await button("Stage 2 rows").click();
    await api({
      op: "insert",
      table,
      row: { id: 8, code: "External", customerid: 2, units: 9 },
    });
    await reject();
    await modal.getByText(/primary key is already in use/).waitFor();
    await button("Cancel").click();
    await page.getByText("2 staged").waitFor();
    await button("Resolve conflicts").click();
    await button("Discard draft").click();
    await button("Apply to draft").click();
    await page.getByText("1 staged").waitFor();
    assert.equal(await get(9), null);
    await commit();
    await ready();
    assert.equal((await get(8)).code, "External");
    assert.ok(await get(9));
    // Both sides converged. The comparison should drop the redundant write.
    await edit("External", "Converged", "code");
    await update(8, { code: "Converged" });
    await reject();
    await modal.getByText("Already matches").waitFor();
    const sent = commits.length;
    await button("Apply to draft").click();
    await ready();
    assert.equal(commits.length, sent);
    // No rowversion on the composite-key table. Retry uses the latest full-row guard.
    const multi = "retail.parcels";
    await api({
      op: "sql",
      sql: "create table retail.parcels (site int, bin int, status text, city text, primary key(site,bin))",
    });
    await api({
      op: "insert",
      table: multi,
      row: { site: 2, bin: 9, status: "Waiting", city: "Riga" },
    });
    await page.getByTitle("Refresh navigator and metadata").click();
    await page.locator('.tree [title="retail.parcels"]').click();
    await edit("Waiting", "Collected");
    await api({
      op: "update",
      table: multi,
      id: [2, 9],
      row: { city: "Oslo" },
    });
    await reject();
    assert.ok(await button("Apply to draft").isEnabled());
    await button("Apply to draft").click();
    await commit();
    await ready();
    assert.deepEqual(commits.at(-1).commands[0].id, [2, 9]);
    assert.equal(commits.at(-1).commands[0].equals.city, "Oslo");
    assert.equal(
      (await api({ op: "get", table: multi, id: [2, 9] })).status,
      "Collected",
    );
    assert.deepEqual(errors, []);
    console.log("Studio conflict and generator checks passed");
  } catch (e) {
    await shot("draft-failure");
    console.log(errors, await page.getByRole("alert").allInnerTexts());
    throw e;
  } finally {
    await page.close();
  }
}

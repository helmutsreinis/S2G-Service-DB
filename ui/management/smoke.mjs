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
const opt = { env: { ...process.env, PULSE_PASSWORD: pw, PULSE_MAINTENANCE_DIR: tmp,
  PULSE_MAINTENANCE_WAIT_MS: "5000", PULSE_MAINTENANCE_TARGET_MS: "5" }, windowsHide: true };
delete opt.env.PULSE_FIXTURE_ADDR;
let server, browser;
try {
  for (const step of ["init", "seed", "checkpoint"]) execFileSync(exe, [step, dir], opt);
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
  for (const width of [1340, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on("pageerror", (err) => errors.push(err.message));
    await page.goto(url);
    await page.getByLabel("Password").fill(pw);
    await page.getByRole("button", { name: /Sign in/ }).click();
    await page.getByRole("button", { name: /products/ }).click();
    await page.getByText("Atlas", { exact: true }).waitFor();
    await page.getByText(/1 row ·/).waitFor();
    // Buttons could shrink below their text width without overflowing the page.
    const clipped = await page.locator("nav button").evaluateAll((buttons) =>
      buttons.filter((b) => b.scrollWidth > b.clientWidth).map((b) => b.textContent)
    );
    assert.deepEqual(clipped, []);
    await page
      .getByLabel("SQL", { exact: true })
      .fill("select count(*) as total from retail.orders");
    await page.getByRole("button", { name: /Run SQL/ }).click();
    await page.getByRole("cell", { name: "3", exact: true }).waitFor();
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await page
      .getByLabel("SQL", { exact: true })
      .fill(`update retail.inventory set quantity=${width} where id=1`);
    await page.getByRole("button", { name: /Run SQL/ }).click();
    await page.getByRole("columnheader", { name: "id", exact: true }).waitFor();
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await page.getByRole("button", { name: "Writes", exact: true }).click();
    await page.getByRole("meter", { name: "Disk sync" }).waitFor();
    assert.equal(
      await page.locator(".writes dd").first().innerText(),
      width === 1340 ? "1" : "2",
    );
    await page.getByRole("button", { name: "Create checkpoint" }).click();
    await page.getByText(/Last checkpoint published through sequence/).waitFor();
    await page.getByText("Checkpoint pages", {exact: true}).waitFor();
    await page.getByText(/Page cache uses/).waitFor();
    await page.getByText("Index pages", { exact: true }).waitFor();
    await page.getByText("History retention", { exact: true }).waitFor();
    await page.getByText("Index cache", { exact: true }).waitFor();
    await page.getByText("Row misses", { exact: true }).waitFor();
    await page.getByText(/Temporary indexes use/).waitFor();
    await page.getByText("Active sorters").waitFor();
    await page.getByText("Reused on restart").waitFor();
    await page.getByText(/Merges released/).waitFor();
    await page.getByText(/builds waited for a slot/).waitFor();
    await page.getByText(/pages? written,/).waitFor();
    await page.getByText("Storage limits", { exact: true }).waitFor();
    await page.getByText(/Coordination enabled/).waitFor();
    await page.getByText("Peak jobs ahead").waitFor();
    await page.getByText(/Adaptive pacing targets 5 ms/).waitFor();
    await page.getByText(/Blob commits/).waitFor();
    await page.getByText("Pauses limited").waitFor();
    await page.getByLabel("Include unused blobs").check();
    await page.getByLabel(/Adapt blob batches/).check();
    await page.getByLabel(/Pace checks/).check();
    await page.getByRole("button", { name: "Preview reclamation" }).click();
    await page.getByText(/Eligible for cleanup/).waitFor();
    await page.getByText(/Blobs examined/).waitFor();
    await page.getByText(/Batch limit · 8 names/).waitFor();
    await page.getByText(/Blob summaries/).waitFor();
    await page.getByText(/WAL verification/).waitFor();
    await page.getByText(/Directory scans/).waitFor();
    await page.getByText(/Directory sync/).waitFor();
    await page.getByText(/new names? merged/).waitFor();
    await page.getByText(/duplicate segment checks/).waitFor();
    const apply = page.getByRole("button", { name: /Retire old checkpoints/ });
    if (width === 390) {
      await page.getByLabel("Include unused blobs").uncheck();
      assert.equal(await apply.count(), 0);
      await page.getByLabel("Include unused blobs").check();
      await apply.click();
      await page.getByText(/Removed [\d,]+ bytes/).waitFor();
      await page.getByRole("button", { name: "Preview reclamation" }).click();
      await page.getByText(/Eligible for cleanup · 0 bytes/).waitFor();
    }
    assert.equal(await apply.count(), 0);
    await page.getByRole("button", { name: "Inspect memory" }).click();
    await page.getByText(/superseded rows/).waitFor();
    await page.getByText("Change events", { exact: true }).waitFor();
    assert.equal(
      await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      ),
      false,
    );
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await page.getByRole("button", { name: "Users", exact: true }).click();
    await page.getByRole("cell", { name: "admin", exact: true }).waitFor();
    await page.getByRole("button", { name: "Query", exact: true }).click();
    const sql = page.getByLabel("SQL", { exact: true });
    const run = page.getByRole("button", { name: /Run SQL/ });
    if (width === 1340) {
      await sql.fill("CREATE PROCEDURE retail.find(@item) AS BEGIN SELECT id,name FROM retail.products WHERE id=@item; END");
      await run.click();
      await page.getByText("true", {exact:true}).waitFor();
    }
    await page.getByRole("button", { name: "Procedures", exact: true }).click();
    await page.getByText("Execution grants · Admin only").waitFor();
    await page.getByText("id, name WHERE id = @item").waitFor();
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await page.getByRole("button", { name: "Prepare call" }).click();
    assert.equal(await sql.inputValue(), "CALL retail.find(@item)");
    await page.getByLabel("Parameters").fill('{"item":42}');
    await run.click();
    await page.getByRole("cell", {name:"Atlas",exact:true}).waitFor();
    assert.equal(
      await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      ),
      false,
    );
    if (width === 390) {
      await sql.fill("create table retail.canceltest (id int primary key, tag int)");
      await run.click();
      await page.getByText("true", { exact: true }).waitFor();
      await sql.fill("insert into retail.canceltest(id,tag) values " +
        Array.from({length: 990}, (_, i) => "(" + i + ",1)").join(","));
      await run.click();
      await page.getByRole("columnheader", { name: "ids", exact: true }).waitFor();
      await sql.fill("select count(*) as n from retail.canceltest a join retail.canceltest b on a.tag=b.tag");
      await run.click();
      await page.getByRole("button", { name: "Cancel statement" }).click();
      await page.getByRole("alert").filter({hasText: /statement cancelled/}).waitFor();
      await sql.fill("select count(*) as n from retail.canceltest");
      await run.click();
      await page.getByRole("cell", { name: "990", exact: true }).waitFor();
    }
    assert.deepEqual(errors, []);
    await page.getByRole("button", { name: "Sign out" }).click();
    await page.getByLabel("Password").waitFor();
    await page.close();
    console.log("Browser smoke passed at " + width + "px");
  }
} finally {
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

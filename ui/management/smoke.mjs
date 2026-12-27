import { chromium } from "playwright-core";
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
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
  const archive = join(tmp, "archive");
  mkdirSync(archive);
  server = spawn(exe, ["serve", dir], {
    windowsHide: true,
    env: { ...opt.env, PULSE_PASSWORD: "", PULSE_AUDIT_EXPORT_DIR: archive, PULSE_AUTO_CHECKPOINT_SECS: "1800" },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const rl = createInterface({ input: server.stdout });
  const [line] = await once(rl, "line", { signal: AbortSignal.timeout(10000) });
  const url = "http://" + JSON.parse(line).http;
  const post = async (q, token) => {
    const response = await fetch(url + (token ? "/api" : "/login"), {
      method: "POST", redirect: "error", body: JSON.stringify(q),
      headers: { "Content-Type": "application/json", ...(token ? {Authorization:"Bearer "+ token} : {}) },
    });
    const data = await response.json();
    assert.ok(!data.error, data.error);
    return data;
  };
  const {token} = await post({user:"admin", password:pw});
  // An archive acknowledgement can commit while a debug build hashes the
  // next password. Drain setup records before changing the catalog again.
  async function drainSetupAudit() {
    const deadline = Date.now() + 10000;
    while ((await post({op:"write_stats"}, token)).ok.audit_export.pending) {
      assert.ok(Date.now() < deadline, "Setup audit export stalled");
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  }
  const monitorPassword = randomBytes(24).toString("hex");
  await drainSetupAudit();
  await post({op:"user",user:"observer",password:monitorPassword}, token);
  await drainSetupAudit();
  await post({op:"user",user:"audittest",password:randomBytes(24).toString("hex")}, token);
  await drainSetupAudit();
  await post({op:"grant",user:"audittest",scope:"retail.*",level:"rw"}, token);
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
    await page.locator(".tree").getByRole("button", { name: /products/ }).click();
    await page.getByText("Atlas", { exact: true }).waitFor();
    await page.getByText(/1 row ·/).waitFor();
    // Buttons could shrink below their text width without overflowing the page.
    const clipped = await page.locator("nav button").evaluateAll((buttons) =>
      buttons.filter((b) => b.scrollWidth > b.clientWidth).map((b) => b.textContent)
    );
    assert.deepEqual(clipped, []);
    const sql = page.getByRole("textbox", { name: "SQL", exact: true });
    // Paste through CodeMirror's event handler so editor state and the
    // rendered syntax spans are updated together, including long INSERTs.
    async function fillSQL(text) {
      await sql.press("Control+a");
      await sql.evaluate((el, text) => {
        const data = new DataTransfer();
        data.setData("text/plain", text);
        el.dispatchEvent(new ClipboardEvent("paste", {
          clipboardData: data, bubbles: true, cancelable: true,
        }));
      }, text);
    }
    await fillSQL("select count(*) as total from retail.orders");
    await page.getByRole("button", { name: /Run SQL/ }).click();
    await page.getByRole("cell", { name: "3", exact: true }).waitFor();
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await fillSQL(`update retail.inventory set quantity=${width} where id=1`);
    await page.getByRole("button", { name: /Run SQL/ }).click();
    await page.getByRole("columnheader", { name: "id", exact: true }).waitFor();
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await page.getByRole("button",{name:"Operations",exact:true}).click();
    await page.getByRole("button", { name: "Writes", exact: true }).click();
    await page.getByRole("meter", { name: "Disk sync" }).waitFor();
    assert.equal(
      await page.locator(".writes dd").first().innerText(),
      width === 1340 ? "1" : "2",
    );
    await page.getByRole("button", { name: "Create checkpoint" }).click();
    await page.getByText(/Last checkpoint published through sequence/).waitFor();
    await page.getByText("Checkpoint timings", {exact: true}).click();
    for (const stage of ["Page output", "Remaining catalog work", "Final file sync"]) {
      const reading = page.locator(".checkpoint-timings dl div").filter({hasText:stage}).locator("dd");
      assert.match(await reading.innerText(), /\d ms$/);
    }
    await page.getByText("Checkpoint pages", {exact: true}).waitFor();
    await page.getByText(/Page cache uses/).waitFor();
    await page.getByText("Index pages", { exact: true }).waitFor();
    await page.getByText("History retention", { exact: true }).waitFor();
    await page.getByText("Durable auditing", { exact: true }).waitFor();
    await page.getByText("Change audit limits", { exact: true }).click();
    const budget = width === 1340 ? 90000 : 80000;
    await page.getByLabel("Maximum entries", { exact: true }).fill(String(budget));
    page.once("dialog", dialog => dialog.accept());
    await page.getByRole("button", { name: "Review audit limits" }).click();
    await page.getByText(new RegExp("Audit limit · " + (budget/1000) + ".?000")).waitFor();
    await page.getByRole("button", { name: "Refresh", exact: true }).waitFor();
    await page.getByText("Index cache", { exact: true }).waitFor();
    await page.getByText("Row misses", { exact: true }).waitFor();
    await page.getByText(/Temporary indexes use/).waitFor();
    await page.getByText("Active sorters").waitFor();
    await page.getByText("Reused on restart").waitFor();
    await page.getByText(/Merges released/).waitFor();
    await page.getByText(/builds waited for a slot/).waitFor();
    await page.getByText(/pages? written,/).waitFor();
    await page.getByText("Storage limits", { exact: true }).waitFor();
    await page.getByText(/Rotate after/).waitFor();
    await page.getByText(/Archive attached/).waitFor();
    await page.getByText("Pending records", {exact: true}).waitFor();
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
    await page.getByRole("button", { name: "Access", exact: true }).click();
    await page.getByRole("cell", { name: "admin", exact: true }).waitFor();
    const policy = page.locator(".security");
    await policy.getByRole("combobox", {name:"Account",exact:true}).selectOption("audittest");
    await policy.getByRole("combobox", {name:"Table",exact:true}).selectOption("retail.products");
    await policy.getByRole("button", {name:"Review change"}).click();
    await policy.getByText(/Deny Insert, Update, Delete/).waitFor();
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await policy.getByRole("button", {name:"Confirm change"}).click();
    await policy.getByText(/Saved · Set table access/).waitFor();
    if (width === 1340) {
      await policy.getByRole("combobox", {name:"Change",exact:true}).selectOption("set_monitor");
      await policy.getByRole("combobox", {name:"Account",exact:true}).selectOption("observer");
      await policy.locator('select[name="monitor"]').selectOption("yes");
      await policy.getByRole("button",{name:"Review change"}).click();
      await policy.getByText(/Grant store-wide monitoring access/).waitFor();
      await policy.getByRole("button",{name:"Confirm change"}).click();
      await policy.getByText(/Saved · Manage monitoring access/).waitFor();
    }
    await page.getByRole("button",{name:"Operations",exact:true}).click();
    await page.getByRole("button",{name:"Activity",exact:true}).click();
    await page.getByLabel("Audit action").fill("apply_access");
    await page.getByRole("button",{name:"Filter activity"}).click();
    await page.getByRole("cell",{name:"apply_access",exact:true}).first().waitFor();
    await page.getByRole("button", { name: "Query", exact: true }).click();
    const run = page.getByRole("button", { name: /Run SQL/ });
    if (width === 1340) {
      await fillSQL("CREATE PROCEDURE retail.find(@item) AS BEGIN SELECT id,name FROM retail.products WHERE id=@item; END");
      await run.click();
      await page.getByText("true", {exact:true}).waitFor();
    }
    await page.getByRole("button", { name: "Procedures", exact: true }).click();
    await page.getByText("Execution grants · Admin only").waitFor();
    await page.getByText("id, name WHERE id = @item").waitFor();
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await page.getByRole("button", { name: "Prepare call" }).click();
    assert.equal(await sql.innerText(), "CALL retail.find(@item)");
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
      // The audited CALL can still be waiting for its archive acknowledgement.
      // Avoid racing that publication against the next schema operation.
      await drainSetupAudit();
      await fillSQL("create table retail.canceltest (id int primary key, tag int)");
      await run.click();
      await page.getByText("true", { exact: true }).waitFor();
      await fillSQL("insert into retail.canceltest(id,tag) values " +
        Array.from({length: 990}, (_, i) => "(" + i + ",1)").join(","));
      await run.click();
      await page.getByRole("columnheader", { name: "ids", exact: true }).waitFor();
      await fillSQL("select count(*) as n from retail.canceltest a join retail.canceltest b on a.tag=b.tag");
      await run.click();
      await page.getByRole("button", { name: "Cancel statement" }).click();
      await page.getByRole("alert").filter({hasText: /statement cancelled/}).waitFor();
      await fillSQL("select count(*) as n from retail.canceltest");
      await run.click();
      await page.getByRole("cell", { name: "990", exact: true }).waitFor();
    }
    if (width === 390) {
      await page.getByRole("button", {name:"Access",exact:true}).click();
      await policy.getByRole("combobox", {name:"Change",exact:true}).selectOption("set_tenant");
      // The observer has store-wide monitoring rights and cannot be tenant-bound.
      await policy.getByRole("combobox", {name:"Account",exact:true}).selectOption("audittest");
      await policy.getByLabel("Tenant ID").fill("east");
      await drainSetupAudit();
      await policy.getByRole("button",{name:"Review change"}).click();
      await policy.getByText("Unassigned → east").waitFor();
      await policy.getByRole("button",{name:"Confirm change"}).click();
      await policy.getByText(/Saved · Assign a tenant/).waitFor();
    }
    assert.deepEqual(errors, []);
    page.once("dialog", dialog => dialog.accept());
    await page.getByRole("button", { name: "Sign out" }).click();
    await page.getByLabel("Password").waitFor();
    await page.getByLabel("Database user").fill("observer");
    await page.getByLabel("Password").fill(monitorPassword);
    await page.getByRole("button",{name:/Sign in/}).click();
    await page.getByRole("button",{name:"Refresh",exact:true}).waitFor();
    await page.getByRole("button",{name:"Operations",exact:true}).click();
    await page.getByText("Webhook queue",{exact:true}).waitFor();
    await page.getByText("Retained history",{exact:true}).waitFor();
    assert.equal(await page.locator(".trend").count(), 6);
    await page.getByRole("combobox", {name:/Interval/}).selectOption("1");
    await page.waitForFunction(() => document.querySelectorAll(".trend:last-child circle").length >= 3);
    await page.getByRole("button",{name:"Pause",exact:true}).click();
    const timeline = page.getByRole("slider", {name:"Inspect monitor sample"});
    await page.locator(".trend:last-child svg").click({position:{x:1,y:40}});
    assert.equal(await timeline.inputValue(),"0");
    const stamp = await timeline.getAttribute("aria-valuetext");
    assert.deepEqual(await page.locator(".trend > div:first-child span").allTextContents(),Array(6).fill(stamp));
    await timeline.press("ArrowRight");
    assert.equal(await timeline.inputValue(),"1");
    await page.getByRole("button",{name:"Unpin",exact:true}).click();
    assert.equal(await timeline.inputValue(),await timeline.getAttribute("max"));
    const pendingDownload = page.waitForEvent("download");
    await page.getByTitle("Download visible monitor samples").click();
    const file = await pendingDownload;
    const [header,...samples] = readFileSync(await file.path(),"utf8").trim().split("\r\n");
    assert.equal(header,"timestamp_utc,series_start,frames_per_second,flushes_per_second,mean_sync_ms,waiting_writers,active_wal_mib,pending_webhooks,writes_halted");
    assert.equal(samples.length,Number(await timeline.getAttribute("max"))+1);
    assert.match(samples[0],/^\d{4}-.*Z,1,,,,/);
    for (const row of samples) {
      const [utc,...values] = row.split(",");
      assert.equal(new Date(utc).toISOString(),utc);
      assert.equal(values.length,8);
      assert.ok(values.every(value => value === "" || Number.isFinite(Number(value))));
    }
    await timeline.press("Home");
    await page.getByRole("button",{name:"Clear chart history"}).click();
    assert.equal(await page.getByRole("button",{name:"Unpin",exact:true}).count(),0);
    assert.equal(await page.locator(".trend:last-child circle").count(), 1);
    await page.getByRole("button",{name:"Resume",exact:true}).click();
    await page.waitForFunction(() => document.querySelectorAll(".trend:last-child circle").length >= 2);
    assert.equal(await page.getByRole("button",{name:"Checkpoint",exact:true}).count(),0);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth),false);
    assert.deepEqual(errors,[]);
    await page.close();
    console.log("Browser smoke passed at " + width + "px");
  }
  await post({op:"logout"}, token);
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

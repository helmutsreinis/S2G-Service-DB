import assert from "node:assert/strict";
import { join } from "node:path";

// Run with studio-smoke's private retail database. The tool calls below go through
// the real stateless HTTP MCP transport with a different login than Studio.
export async function orbit(browser, url, password) {
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
  });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.setDefaultTimeout(10000);
  const button = (name) => page.getByRole("button", { name, exact: true });
  async function post(path, payload, token = "") {
    const res = await fetch(url + path, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
        Authorization: "Bearer " + token,
      },
      body: JSON.stringify(payload),
    });
    assert.equal(res.status, 200);
    return res.json();
  }
  const login = async () =>
    (await post("/login", { user: "admin", password })).token;
  const first = await login(),
    second = await login();
  let seq = 0,
    child;
  async function call(token, sql) {
    const res = await post(
      "/mcp",
      {
        jsonrpc: "2.0",
        id: ++seq,
        method: "tools/call",
        params: { name: "execute_readonly_sql", arguments: { sql } },
      },
      token,
    );
    assert.ok(res.result?.content?.[0]?.text, JSON.stringify(res.error));
    const result = JSON.parse(res.result.content[0].text);
    assert.ok(result.ok, result.message || result.error);
    return result.ok;
  }
  const shot = async (label) => {
    if (child && !child.isClosed() && process.env.STUDIO_SHOTS)
      await child.screenshot({
        path: join(process.env.STUDIO_SHOTS, "orbit-" + label + ".png"),
      });
  };
  const statement =
    "SELECT COUNT(*) AS n, COUNT(o.id) AS orders, COUNT(c.id) AS buyers, COUNT(p.orderid) AS paid FROM retail.orderitems i JOIN retail.orders o ON i.orderid = o.id JOIN retail.customers c ON c.id = o.customerid LEFT JOIN retail.payments p ON p.orderid = o.id WHERE o.status <> 'masked-example'";
  try {
    await page.goto(url);
    await page.getByLabel("Password", { exact: true }).fill(password);
    await button("Sign in").click();
    await page.locator(".tree .leaf").first().waitFor();
    await button("Data flow").click();
    await button("MCP").click();
    const popup = page.waitForEvent("popup", { timeout: 10000 });
    await button("Open Orbit").click();
    child = await popup;
    child.setDefaultTimeout(10000);
    child.on("pageerror", (e) => errors.push(e.message));
    await child.setViewportSize({ width: 1440, height: 900 });
    const el = (q) => child.locator(q);
    const wait = async (q, t) => el(q).filter({ hasText: t }).first().waitFor();
    await wait(".oc-status", "Listening");
    const res = await call(first, statement);
    assert.equal(res[0].n, 4);
    await wait(".oc-result strong", "4 rows counted");
    assert.equal(await el(".oc-card").count(), 4);
    assert.equal(await el(".oc-edge").count(), 3);
    assert.equal(await el(".oc-edge.oc-left").count(), 1);
    assert.equal(
      await el(".oc-card.oc-left")
        .innerText()
        .then((s) => s.includes("3 matched") && s.includes("1 null")),
      true,
    );
    assert.ok(!(await el("body").innerText()).includes("masked-example"));
    await wait(".oc-detail", "declared link");
    await shot("join");
    const sql = await el(".oc-lines").innerText(),
      total = await el(".oc-result").innerText();
    const frame = () =>
      el(".oc-card:not(.oc-extra)").evaluateAll((ns) =>
        ns.map((n) => [n.style.top, n.style.left]),
      );
    const positions = await frame();
    await el('.oc-card[data-table="retail.customers"] .oc-body').click();
    assert.match(await el(".oc-selected").innerText(), /c.id = o.customerid/);
    const initial = await el(".oc-stage").getAttribute("style");
    await el(".oc-list button").filter({ hasText: "products" }).first().click();
    assert.equal(await el(".oc-stage").getAttribute("style"), initial);
    await child.getByRole("button", { name: "Show connection" }).click();
    await el(".oc-card.oc-extra").first().waitFor();
    await child.getByRole("button", { name: "Center query" }).click();
    await el('.oc-card[data-table="retail.customers"] .oc-body').click();
    await el('.oc-card[data-table="retail.customers"] .before').click();
    assert.equal(await el(".oc-extra.oc-card").count(), 2);
    assert.deepEqual(await frame(), positions);
    assert.equal(await el(".oc-lines").innerText(), sql);
    assert.equal(await el(".oc-result").innerText(), total);
    const box = await el(".oc-canvas").boundingBox(),
      at = await el(".oc-stage").getAttribute("style");
    await child.mouse.move(box.x + 50, box.y + 5);
    await child.mouse.down();
    await child.mouse.move(box.x + 154, box.y + 8, { steps: 5 });
    await child.mouse.up();
    assert.notEqual(await el(".oc-stage").getAttribute("style"), at);
    await child.getByRole("button", { name: "Clear extras" }).click();
    assert.equal(await el(".oc-card").count(), 4);
    await page.getByTitle("Switch to light mode").click();
    await child.waitForFunction(
      () => document.documentElement.dataset.theme === "light",
    );
    await call(first, statement + " AND p.orderid IS NULL");
    await wait(".oc-result strong", "1 row counted");
    await wait(".oc-filter", "IS NULL");
    assert.equal(await el(".oc-card.oc-empty").count(), 1);
    await shot("null");
    await el(".oc-events button").nth(1).click();
    await wait(".oc-result strong", "4 rows counted");
    await call(first, "SELECT COUNT(*) AS n FROM retail.customers");
    await child.waitForFunction(
      () => document.querySelectorAll(".oc-events button").length === 3,
    );
    assert.equal(await el(".oc-card").count(), 4);
    await child.getByRole("button", { name: "Follow live" }).click();
    await wait(".oc-result strong", "2 rows counted");
    assert.equal(await el(".oc-card").count(), 1);
    await call(second, "SELECT COUNT(*) AS n FROM retail.products");
    await child.waitForFunction(
      () => document.querySelectorAll("select option").length === 2,
    );
    assert.match(await el(".oc-result").innerText(), /2 rows counted/);
    await child.getByLabel("MCP session").selectOption({ index: 1 });
    await wait(".oc-result strong", "1 row counted");
    assert.equal(await el(".oc-events button").count(), 1);
    const tree =
      "SELECT COUNT(*) AS n, COUNT(o.id) AS orders, COUNT(c.id) AS buyers, COUNT(p.orderid) AS paid, COUNT(a.customerid) AS addresses, COUNT(r.id) AS product, COUNT(v.productid) AS stock FROM retail.orderitems i JOIN retail.orders o ON i.orderid = o.id JOIN retail.customers c ON c.id = o.customerid LEFT JOIN retail.payments p ON p.orderid = o.id LEFT JOIN retail.customeraddresses a ON a.customerid = c.id LEFT JOIN retail.products r ON i.productid = r.id LEFT JOIN retail.inventory v ON v.productid = r.id WHERE p.orderid IS NULL";
    const [unpaid] = await call(second, tree);
    assert.deepEqual(
      [unpaid.n, unpaid.paid, unpaid.addresses, unpaid.stock],
      [1, 0, 0, 1],
    );
    await wait(".oc-filter", "p.orderid IS NULL");
    assert.equal(await el(".oc-card").count(), 7);
    assert.equal(await el(".oc-edge").count(), 6);
    assert.deepEqual(
      await el(".oc-card.oc-empty").evaluateAll((nodes) =>
        nodes.map((n) => n.dataset.table),
      ),
      ["retail.payments", "retail.customeraddresses"],
    );
    await el(".oc-card[data-table='retail.inventory'] .oc-body").click();
    assert.match(await el(".oc-selected").innerText(), /v.productid = r.id/);
    async function checkFit(expected) {
      await child.waitForFunction((n) => {
        const canvas = document
          .querySelector(".oc-canvas")
          ?.getBoundingClientRect();
        const cards = [...document.querySelectorAll(".oc-card")];
        if (!canvas || cards.length !== n) return false;
        const boxes = cards.map((card) => card.getBoundingClientRect());
        return boxes.every(
          (r, i) =>
            r.width <= 197 &&
            r.height <= 91 &&
            r.left >= canvas.left &&
            r.right <= canvas.right &&
            r.top >= canvas.top &&
            r.bottom <= canvas.bottom &&
            boxes.every(
              (b, j) =>
                i === j ||
                r.right <= b.left ||
                r.left >= b.right ||
                r.bottom <= b.top ||
                r.top >= b.bottom,
            ),
        );
      }, expected);
      assert.equal(
        await el(".oc-body strong")
          .first()
          .evaluate((n) => getComputedStyle(n).fontSize),
        "14px",
      );
      assert.ok(
        await el(".oc-body").evaluateAll((nodes) =>
          nodes.every((n) => n.scrollHeight <= n.clientHeight + 1),
        ),
      );
    }
    await checkFit(7);
    await shot("seven");
    const chain =
      "SELECT COUNT(*) AS n FROM retail.inventory v JOIN retail.products p ON v.productid = p.id JOIN retail.orderitems i ON i.productid = p.id JOIN retail.orders o ON o.id = i.orderid JOIN retail.customers c ON o.customerid = c.id JOIN retail.customeraddresses a ON a.customerid = c.id JOIN retail.customers b ON b.id = a.customerid JOIN retail.orders x ON x.customerid = b.id";
    await call(second, chain);
    await wait(".oc-lines", "x.customerid = b.id");
    await checkFit(8);
    assert.equal(await el(".oc-edge").count(), 7);
    assert.equal(
      await el(".oc-card").evaluateAll(
        (ns) => new Set(ns.map((n) => n.style.top)).size,
      ),
      2,
    );
    await el(".oc-card[data-table='retail.orders'] .oc-body").last().click();
    assert.match(await el(".oc-selected").innerText(), /x.customerid = b.id/);
    await shot("chain");
    await child.setViewportSize({ width: 1280, height: 720 });
    await checkFit(8);
    await child.setViewportSize({ width: 900, height: 655 });
    await checkFit(8);
    assert.equal(await el(".oc-catalog").isVisible(), false);
    await child.getByRole("button", { name: "Tables", exact: true }).click();
    await el(".oc-catalog").waitFor();
    assert.ok((await el(".oc-result").boundingBox()).y < 640);
    await post("/api", { op: "logout" }, second);
    await wait(".oc-wait", "This MCP login has ended");
    assert.equal(await el(".oc-lines").count(), 0);
    await button("Sign out").click();
    await page.getByLabel("Password", { exact: true }).waitFor();
    await page.waitForFunction(() => !!document.querySelector(".signin"));
    assert.equal(child.isClosed(), true);
    assert.deepEqual(errors, []);
    console.log(
      "Orbit monitor passed real MCP, joins, NULLs, pan, theme, history and login isolation.",
    );
  } catch (e) {
    await shot("failure");
    console.log("Orbit page errors", errors);
    throw e;
  } finally {
    await post("/api", { op: "logout" }, first).catch(() => {});
    await child?.close().catch(() => {});
    await page.close();
  }
}

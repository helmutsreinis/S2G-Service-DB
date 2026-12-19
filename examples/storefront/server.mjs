import { createPool } from "../../drivers/node/index.mjs";
import { createCheckout, Declined } from "./checkout.mjs";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { once } from "node:events";
import { pathToFileURL } from "node:url";
import { art } from "./studio.mjs";

export async function connect({ port, user, password }) {
  if (!Number.isInteger(port) || port < 1 || port > 65535 || !user || !password)
    throw Error("Set a local PulseDB HTTP port, user and password.");
  const base = "http://127.0.0.1:" + port;
  let token;
  async function send(command) {
    const headers = { "Content-Type": "application/json" };
    if (token) headers.Authorization = "Bearer " + token;
    const r = await fetch(base + (token ? "/api" : "/login"), {
      headers,
      method: "POST",
      body: JSON.stringify(command),
      redirect: "error",
      signal: AbortSignal.timeout(10000),
    });
    if (!r.ok) throw Error("PulseDB HTTP " + r.status);
    const v = await r.json();
    if (v.error)
      throw Object.assign(Error("PulseDB " + v.error), { code: v.error });
    return token ? v.ok : v.token;
  }
  token = await send({ user, password });
  if (!token) throw Error("Missing session.");
  return send;
}

// Single joined snapshot for the product and quantity seen by customers.
const query = `SELECT p.id AS item, p.sku AS sku, p.name AS product,
  p.price AS price, p.specs AS specs, p.pickup_days AS days, s.warehouseid AS hub, s.available AS units
  FROM market.products p JOIN market.stock s ON p.id = s.productid LIMIT 100`;
async function catalogue(run) {
  const hubs = await run({
    op: "sql",
    sql: "SELECT id,city FROM market.warehouses ORDER BY id LIMIT 10",
  });
  const rows = await run({ op: "sql", sql: query });
  if (
    !hubs.length ||
    hubs.length === 10 ||
    !rows.length ||
    rows.length === 100 ||
    hubs.some((h) => !Number.isSafeInteger(h.id) || typeof h.city !== "string")
  )
    throw Error("Unexpected market data");
  const items = new Map();
  for (const { item, sku, product, price, specs, hub, units, days } of rows) {
    if (
      !Number.isSafeInteger(days) ||
      days < 0 ||
      !Number.isSafeInteger(item) ||
      !Number.isSafeInteger(hub) ||
      !Number.isSafeInteger(units) ||
      units < 0 ||
      !Number.isFinite(price) ||
      price < 0 ||
      typeof product !== "string" ||
      !/^NORD-\d+$/.test(sku) ||
      !Object.hasOwn(art, sku) ||
      typeof specs?.collection !== "string" ||
      !Number.isSafeInteger(specs.care?.warranty_months) ||
      !hubs.some((h) => h.id === hub)
    )
      throw Error("Invalid catalogue");
    if (!items.has(item))
      items.set(item, {
        id: item,
        sku,
        name: product,
        cents: Math.round(price * 100),
        category: specs.collection,
        pickupDays: days,
        warranty: specs.care?.warranty_months,
        stock: {},
      });
    if (Object.hasOwn(items.get(item).stock, hub))
      throw Error("Duplicate market stock");
    items.get(item).stock[hub] = units;
  }
  return { hubs, products: [...items.values()] };
}

export async function startStorefront(options, listenPort = 0, writer) {
  if (!Number.isInteger(listenPort) || listenPort < 0 || listenPort > 65535)
    throw Error("Invalid storefront port");
  const files = new Map();
  for (const [file, type] of [
    ["index.html", "text/html"],
    ["style.css", "text/css"],
    ["app.js", "text/javascript"],
  ]) {
    files.set(file === "index.html" ? "/" : "/" + file, [
      type,
      await readFile(new URL(file, import.meta.url)),
    ]);
  }
  for (const [name, svg] of Object.entries(art))
    files.set("/art/" + name + ".svg", ["image/svg+xml", svg]);
  const pool = writer ? createPool(writer) : null;
  const checkout = pool && createCheckout(pool);
  const run = await connect(options);
  let pending;
  function refresh() {
    // Coalesce overlapping requests only. A later request rechecks access.
    return (pending ??= catalogue(run).finally(() => {
      pending = undefined;
    }));
  }
  const site = createServer(async (req, res) => {
    res.setHeader(
      "Content-Security-Policy",
      "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    );
    res.setHeader("X-Content-Type-Options", "nosniff");
    res.setHeader("Cross-Origin-Resource-Policy", "same-origin");
    res.setHeader("Cache-Control", "no-store");
    if (
      req.headers.host !== "127.0.0.1:" + site.address()?.port ||
      (req.headers["sec-fetch-site"] === "cross-site" &&
        req.headers["sec-fetch-mode"] !== "navigate")
    )
      return res.writeHead(403).end();
    if (req.url === "/checkout" && pool) {
      if (req.method !== "POST")
        return res.writeHead(405, { Allow: "POST" }).end();
      if (req.headers.origin !== "http://" + req.headers.host)
        return res.writeHead(403).end();
      if (req.headers["content-type"]?.split(";")[0] !== "application/json")
        return res.writeHead(415).end();
      res.setHeader("Content-Type", "application/json");
      try {
        const chunks = [];
        let n = 0;
        for await (const chunk of req) {
          if ((n += chunk.length) > 8192) return res.writeHead(413).end();
          chunks.push(chunk);
        }
        let input;
        try {
          input = JSON.parse(Buffer.concat(chunks).toString());
        } catch {
          throw new Declined("INVALID_CART");
        }
        const result = await checkout.submit(input);
        return res.writeHead(200).end(JSON.stringify(result));
      } catch (e) {
        const known = e instanceof Declined;
        return res
          .writeHead(known ? (e.message === "INVALID_CART" ? 400 : 409) : 503)
          .end(
            JSON.stringify({ error: known ? e.message : "RETRY_SAME_ORDER" }),
          );
      }
    }
    if (req.method !== "GET") return res.writeHead(405, { Allow: "GET" }).end();
    if (req.url === "/catalogue") {
      try {
        const data = await refresh();
        return res
          .writeHead(200, { "Content-Type": "application/json" })
          .end(JSON.stringify({ ...data, checkout: !!pool }));
      } catch {
        return res
          .writeHead(503, { "Content-Type": "application/json" })
          .end('{"error":"Catalogue unavailable"}');
      }
    }
    const asset = files.get(req.url);
    if (!asset) return res.writeHead(404).end();
    res
      .writeHead(200, { "Content-Type": asset[0] + "; charset=utf-8" })
      .end(asset[1]);
  });
  async function close() {
    if (site.listening) {
      const ended = once(site, "close");
      site.close();
      await ended;
    }
    pool?.close();
    await run({ op: "logout" }).catch(() => {});
  }
  try {
    await refresh();
    site.listen(listenPort, "127.0.0.1");
    await once(site, "listening");
    return {
      url: "http://127.0.0.1:" + site.address().port,
      stats: () => ({ ...pool?.stats(), ...checkout?.stats() }),
      close,
    };
  } catch (e) {
    await close();
    throw e;
  }
}

export function running(site) {
  console.log("Storefront open at " + site.url);
  console.log("Press Ctrl+C to stop.");
  return new Promise((resolve) => {
    process.once("SIGINT", resolve);
    process.once("SIGTERM", resolve);
    if (process.env.STOREFRONT_STDIN === "1")
      process.stdin.once("data", () => {
        process.stdin.pause();
        resolve();
      });
  });
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const site = await startStorefront({
    port: Number(process.env.PULSE_HTTP_PORT),
    user: process.env.PULSE_STORE_USER,
    password: process.env.PULSE_STORE_PASSWORD,
  });
  try {
    await running(site);
  } finally {
    await site.close();
  }
}

// The shop's own backend. The browser never sends SQL or database commands:
// every route runs a fixed, parameterized query under a least-privilege account.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { once } from "node:events";
import { createCheckout, Declined } from "./checkout.mjs";
import { retryRead } from "./db.mjs";
import { createReceipts, createRecentOrders, createOpsReport } from "./ops.mjs";

const UUID =
  /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const CATALOGUE = `SELECT p.id AS id, p.sku AS sku, p.name AS name, p.categoryid AS categoryid,
  p.price_cents AS price_cents, p.description AS description,
  s.locationid AS locationid, s.available AS available
  FROM shop.products p JOIN shop.stock s ON p.id = s.productid LIMIT 5000`;

/** One joined snapshot of products and stock, shaped for the browser. */
export async function loadCatalogue(db) {
  const categories = await db.sql(
    "SELECT id, name FROM shop.categories ORDER BY id LIMIT 200",
  );
  const locations = await db.sql(
    "SELECT id, name, city FROM shop.locations ORDER BY id LIMIT 200",
  );
  const rows = await db.sql(CATALOGUE);
  const byCategory = new Map(categories.map((c) => [c.id, c.name]));
  const products = new Map();
  for (const row of rows) {
    if (
      !Number.isSafeInteger(row.price_cents) ||
      row.price_cents < 0 ||
      !Number.isSafeInteger(row.available)
    )
      throw Error("Invalid catalogue row");
    let product = products.get(row.id);
    if (!product)
      products.set(
        row.id,
        (product = {
          id: row.id,
          sku: row.sku,
          name: row.name,
          category: byCategory.get(row.categoryid) ?? "Other",
          priceCents: row.price_cents,
          description: row.description ?? "",
          stock: {},
        }),
      );
    product.stock[row.locationid] = Math.max(0, row.available);
  }
  return {
    categories: categories.map((c) => c.name),
    locations,
    products: [...products.values()].sort((a, b) => a.id - b.id),
  };
}

// PulseDB has no LIKE, OR or IN, so search runs here over the cached snapshot.
export function filterCatalogue(data, { q = "", category = "" } = {}) {
  const terms = q.toLowerCase().split(/\s+/).filter(Boolean).slice(0, 8);
  return {
    ...data,
    products: data.products.filter(
      (p) =>
        (!category || p.category === category) &&
        terms.every((t) =>
          (p.name + " " + p.sku + " " + p.description + " " + p.category)
            .toLowerCase()
            .includes(t),
        ),
    ),
  };
}

export async function startShop({
  catalogDb,
  checkoutDb,
  opsDb,
  admin,
  receiver,
  port = 0,
  catalogueTtlMs = 1000,
  checkoutOptions,
  log = () => {},
}) {
  const files = new Map();
  for (const [route, file, type] of [
    ["/", "index.html", "text/html"],
    ["/ops", "ops.html", "text/html"],
    ["/app.js", "app.js", "text/javascript"],
    ["/ops.js", "ops.js", "text/javascript"],
    ["/style.css", "style.css", "text/css"],
  ])
    files.set(route, [
      type,
      await readFile(new URL("public/" + file, import.meta.url)),
    ]);

  const checkout = createCheckout(checkoutDb, checkoutOptions);
  const receipt = createReceipts(opsDb);
  const feed = createRecentOrders(opsDb, { log });
  // `admin` is optional: without it the ops page shows aggregates only.
  const report = createOpsReport({
    db: opsDb,
    admin,
    feed,
    receiver,
    pools: { catalog: catalogDb, checkout: checkoutDb, ops: opsDb },
  });
  const metrics = { catalogueLoads: 0, catalogueStale: 0, catalogueErrors: 0 };

  // Short cache: every column-restricted read is audited with a durable
  // frame, so serving each page view from the database would turn reads into
  // synced writes. Checkout always rechecks price and stock in its transaction.
  let cached, loadedAt = 0, pending;
  function catalogue() {
    if (cached && performance.now() - loadedAt < catalogueTtlMs)
      return Promise.resolve({ data: cached, stale: false });
    pending ??= retryRead(() => loadCatalogue(catalogDb))
      .then((data) => {
        cached = data;
        loadedAt = performance.now();
        metrics.catalogueLoads++;
        return { data, stale: false };
      })
      .catch((error) => {
        metrics.catalogueErrors++;
        if (!cached) throw error;
        // Database unreachable: keep browsing on the last good snapshot.
        metrics.catalogueStale++;
        return { data: cached, stale: true };
      })
      .finally(() => {
        pending = undefined;
      });
    return pending;
  }

  const json = (res, status, body) =>
    res
      .writeHead(status, { "Content-Type": "application/json; charset=utf-8" })
      // The driver returns integers beyond 2^53 as bigint. Send them as text.
      .end(
        JSON.stringify(body, (_, v) =>
          typeof v === "bigint" ? v.toString() : v,
        ),
      );

  const site = createServer(async (req, res) => {
    res.setHeader(
      "Content-Security-Policy",
      "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    );
    res.setHeader("X-Content-Type-Options", "nosniff");
    res.setHeader("Cross-Origin-Resource-Policy", "same-origin");
    res.setHeader("Referrer-Policy", "no-referrer");
    res.setHeader("Cache-Control", "no-store");
    const host = "127.0.0.1:" + site.address()?.port;
    if (
      req.headers.host !== host ||
      (req.headers["sec-fetch-site"] === "cross-site" &&
        req.headers["sec-fetch-mode"] !== "navigate")
    )
      return res.writeHead(403).end();
    let url;
    try {
      url = new URL(req.url, "http://" + host);
    } catch {
      return res.writeHead(400).end();
    }
    try {
      if (url.pathname === "/api/checkout") {
        if (req.method !== "POST")
          return res.writeHead(405, { Allow: "POST" }).end();
        if (req.headers.origin !== "http://" + host)
          return res.writeHead(403).end();
        if (req.headers["content-type"]?.split(";")[0] !== "application/json")
          return res.writeHead(415).end();
        const chunks = [];
        let size = 0;
        for await (const chunk of req) {
          if ((size += chunk.length) > 8192) return res.writeHead(413).end();
          chunks.push(chunk);
        }
        let input;
        try {
          input = JSON.parse(Buffer.concat(chunks).toString());
        } catch {
          return json(res, 400, { error: "INVALID_CART" });
        }
        try {
          const result = await checkout.submit(input);
          // 202: the order may or may not exist yet. Never report failure.
          // 503: nothing was sent. The same UUID can be retried safely.
          const status = { PLACED: 200, VERIFYING: 202, UNAVAILABLE: 503 };
          return json(res, status[result.status], result);
        } catch (error) {
          if (error instanceof Declined)
            return json(res, error.code === "INVALID_CART" ? 400 : 409, {
              error: error.code,
            });
          log("checkout: " + (error.code ?? error.message));
          // An unexpected error with an unknown outcome: do not claim failure.
          return json(res, 202, { status: "VERIFYING", id: input?.id });
        }
      }
      if (req.method !== "GET")
        return res.writeHead(405, { Allow: "GET" }).end();
      if (url.pathname === "/api/catalogue") {
        try {
          const { data, stale } = await catalogue();
          return json(res, 200, {
            ...filterCatalogue(data, {
              q: (url.searchParams.get("q") ?? "").slice(0, 100),
              category: (url.searchParams.get("category") ?? "").slice(0, 60),
            }),
            stale,
          });
        } catch {
          return json(res, 503, { error: "CATALOGUE_UNAVAILABLE" });
        }
      }
      if (url.pathname.startsWith("/api/orders/")) {
        const id = url.pathname.slice("/api/orders/".length);
        if (!UUID.test(id)) return json(res, 400, { error: "INVALID_ORDER_ID" });
        try {
          const found = await receipt(id);
          return found
            ? json(res, 200, found)
            : json(res, 404, { error: "ORDER_NOT_FOUND" });
        } catch {
          return json(res, 503, { error: "LOOKUP_UNAVAILABLE" });
        }
      }
      if (url.pathname === "/api/ops") {
        if (!report) return json(res, 404, { error: "OPS_DISABLED" });
        return json(res, 200, {
          ...(await report()),
          site: { ...metrics, checkout: checkout.stats() },
        });
      }
      const asset = files.get(url.pathname);
      if (!asset) return res.writeHead(404).end();
      res
        .writeHead(200, { "Content-Type": asset[0] + "; charset=utf-8" })
        .end(asset[1]);
    } catch (error) {
      log("site: " + (error.code ?? error.message));
      if (!res.headersSent) json(res, 500, { error: "INTERNAL" });
    }
  });

  site.listen(port, "127.0.0.1");
  await once(site, "listening");
  feed.start();
  return {
    url: "http://127.0.0.1:" + site.address().port,
    feed,
    checkout,
    receipt,
    stats: () => ({ ...metrics, checkout: checkout.stats() }),
    async close() {
      await feed.stop();
      site.closeAllConnections();
      const ended = once(site, "close");
      site.close();
      await ended;
    },
  };
}

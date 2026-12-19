// Same two-item orders and TLS pool in both modes. Keep independent buyers
// separate to isolate the single-command path from identical-cart grouping.
import { randomUUID } from "node:crypto";
import assert from "node:assert/strict";
import { createPool } from "../drivers/node/index.mjs";
import { createCheckout } from "../examples/storefront/checkout.mjs";
import { withDemo } from "../examples/storefront/demo.mjs";
import { connect } from "../examples/storefront/server.mjs";

const round = (n) => Math.round(n * 10) / 10;
await withDemo(process.argv[2], async (site, reader, admin, w) => {
  const api = await connect(admin);
  const pool = createPool(w);
  const { products } = await (await fetch(site.url + "/catalogue")).json();
  const line = (id) => ({
    id,
    qty: 1,
    cents: products.find((p) => p.id === id).cents,
  });
  const stockIds = Array.from({ length: 8 }, (_, i) => 1 + 3 * i);
  const pair = (i) =>
    [1 + (i % 8), 1 + (((i % 8) + 1 + (Math.floor(i / 8) % 7)) % 8)].map(line);
  const read = async (table, ids) => {
    const rows = [];
    for (let i = 0; i < ids.length; i += 100)
      rows.push(
        ...(await api({
          op: "get_many",
          table: "market." + table,
          ids: ids.slice(i, i + 100),
        })),
      );
    return rows;
  };
  const previous = { transaction: pool.transaction, run: pool.run };
  const submit = (atomic, input) =>
    createCheckout(atomic ? pool : previous).submit(input);
  async function burst(atomic, n) {
    const input = Array.from({ length: n }, (_, i) => ({
      id: randomUUID(),
      hub: 1,
      items: pair(i),
    }));
    await api({
      op: "atomic",
      commands: stockIds.map((id) => ({
        op: "update",
        table: "market.stock",
        id,
        row: { available: 1000 },
      })),
    });
    const before = pool.stats();
    const lat = [];
    const began = performance.now();
    for (let i = 0; i < n; i += 24) {
      await Promise.all(
        input.slice(i, i + 24).map(async (cart) => {
          const start = performance.now();
          const result = await submit(atomic, cart);
          lat.push(performance.now() - start);
          assert.equal(result.id, cart.id);
          assert.equal(result.replay, false);
          assert.equal(
            result.cents,
            cart.items.reduce((a, l) => a + l.cents, 0),
          );
        }),
      );
    }
    const elapsedMs = performance.now() - began,
      after = pool.stats();
    const stocks = await read("stock", stockIds);
    const ids = input.map((c) => c.id);
    const headers = await read("pickups", ids);
    const charges = await read("demo_charges", ids);
    const lines = await read(
      "pickup_lines",
      input.flatMap((c) => c.items.map((l) => c.id + ":" + l.id)),
    );
    input.forEach((c, i) => {
      assert.equal(headers[i].id, c.id);
      assert.equal(charges[i].id, c.id);
      assert.equal(charges[i].cents, c.items[0].cents + c.items[1].cents);
      assert.equal(headers[i].cents, charges[i].cents);
      c.items.forEach((l, j) => {
        const row = lines[2 * i + j];
        assert.equal(row.orderid, c.id);
        assert.equal(row.quantity, 1);
        assert.equal(row.productid, l.id);
        assert.equal(row.unit_cents, l.cents);
      });
    });
    stocks.forEach((s, i) =>
      assert.equal(
        s.available,
        1000 - input.filter((c) => c.items.some((l) => l.id === i + 1)).length,
      ),
    );
    lat.sort((a, b) => a - b);
    const p = (q) => round(lat[Math.ceil(n * q) - 1]);
    assert.equal(after.unknown, before.unknown);
    if (atomic) assert.equal(after.requests - before.requests, n);
    if (n === 240)
      console.log(
        JSON.stringify({
          atomic,
          orders: n,
          concurrency: 24,
          elapsedMs: round(elapsedMs),
          ordersPerSecond: round((n * 1000) / elapsedMs),
          p50: p(0.5),
          p95: p(0.95),
          p99: p(0.99),
          requests: after.requests - before.requests,
          conflicts: after.conflicts - before.conflicts,
        }),
      );
  }
  try {
    await pool.ready();
    for (const mode of [false, true]) await burst(mode, 24);
    for (const mode of [false, true, true, false, false, true])
      await burst(mode, 240);
  } finally {
    pool.close();
    await api({ op: "logout" });
  }
});

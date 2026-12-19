import { setTimeout as delay } from "node:timers/promises";

export const checkoutMigration = {
  op: "migrate",
  version: 2,
  name: "forma_checkout",
  statements: [
    "CREATE TABLE market.pickups (id text primary key, cart text not null, hub int not null, cents bigint not null)",
    "CREATE TABLE market.pickup_lines (id text primary key, orderid text not null, productid int not null, quantity int not null, unit_cents bigint not null, foreign key(orderid) references pickups(id))",
    "CREATE TABLE market.demo_charges (id text primary key, cents bigint not null, foreign key(id) references pickups(id))",
  ],
};
export async function provision(run, { user, password }) {
  await run(checkoutMigration);
  await run({
    op: "migrate",
    version: 3,
    name: "forma_stock_location",
    statements: [
      "CREATE INDEX stock_location ON market.stock(productid,warehouseid)",
    ],
  });
  await run({ op: "user", user, password });
  for (const [table, level, read, write] of [
    ["market.products", "select", ["id", "price"], []],
    [
      "market.stock",
      "select,update",
      ["id", "productid", "warehouseid", "available"],
      ["available"],
    ],
    ["market.pickups", "select,insert"],
    ["market.pickup_lines", "insert"],
    ["market.demo_charges", "insert"],
  ]) {
    await run({ op: "grant", user, scope: table, level });
    if (read) await run({ op: "set_columns", user, table, read, write });
  }
}

export class Declined extends Error {}
function requireValid(condition) {
  if (!condition) throw new Declined("INVALID_CART");
}
const shape = (o, n) =>
  o &&
  typeof o === "object" &&
  !Array.isArray(o) &&
  Object.keys(o).length === n;
function normalize(input) {
  requireValid(shape(input, 3));
  const { id, hub, items } = input;
  requireValid(
    typeof id === "string" &&
      /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(
        id,
      ),
  );
  requireValid(
    [1, 2, 3].includes(hub) &&
      Array.isArray(items) &&
      items.length > 0 &&
      items.length <= 18,
  );
  const lines = items
    .map((line) => {
      requireValid(shape(line, 3));
      const { id, qty, cents } = line;
      requireValid(
        [id, qty, cents].every(Number.isSafeInteger) &&
          id >= 1 &&
          id <= 18 &&
          qty > 0 &&
          qty <= 99 &&
          cents >= 0,
      );
      return { id, qty, cents };
    })
    .sort((a, b) => a.id - b.id);
  requireValid(new Set(lines.map((l) => l.id)).size === lines.length);
  return { id, hub, lines, cart: JSON.stringify({ hub, lines }) };
}
// Batch only identical quotes for one warehouse. Every distinct order
// keeps its own durable key, lines and charge. Only the commit is shared.
async function settle(pool, { hub, lines, cart }, ids) {
  function existing(order) {
    if (!order) return null;
    if (order.cart !== cart) return new Declined("KEY_MISMATCH");
    return { id: order.id, hub, cents: order.cents, replay: true };
  }
  if (ids.length === 1 && pool.atomic) {
    const id = ids[0];
    const cents = lines.reduce((total, l) => total + l.qty * l.cents, 0);
    requireValid(Number.isSafeInteger(cents));
    const commands = [
      { op: "insert", table: "market.pickups", row: { id, hub, cart, cents } },
      ...lines.map((l) => ({
        op: "guard",
        table: "market.products",
        id: l.id,
        equals: { price: l.cents / 100 },
      })),
      ...lines.map((l) => ({
        op: "decrement",
        table: "market.stock",
        by: { productid: l.id, warehouseid: hub },
        column: "available",
        amount: l.qty,
      })),
      {
        op: "insert_many",
        table: "market.pickup_lines",
        rows: lines.map((l) => ({
          id: id + ":" + l.id,
          orderid: id,
          productid: l.id,
          quantity: l.qty,
          unit_cents: l.cents,
        })),
      },
      { op: "insert", table: "market.demo_charges", row: { id, cents } },
    ];
    try {
      await pool.atomic(commands);
      return [{ id, hub, cents, replay: false }];
    } catch (error) {
      if (error.code === "DUPLICATE_KEY" || error.code === "UNKNOWN") {
        const order = await pool.run({
          op: "get",
          table: "market.pickups",
          id,
        });
        if (order) return [existing(order)];
      }
      if (error.code === "GUARD_FAILED") {
        if (error.step >= 1 && error.step <= 2 * lines.length)
          return [new Declined(error.step <= lines.length ? "PRICE_CHANGED" : "OUT_OF_STOCK")];
        // A fresh quote explains the decline. Never write based on this read.
        const prices = await pool.getMany(
          "market.products",
          lines.map((l) => l.id),
          ["price"],
        );
        const changed = prices.some(
          (p, i) =>
            p?.price == null || Math.round(p.price * 100) !== lines[i].cents,
        );
        return [new Declined(changed ? "PRICE_CHANGED" : "OUT_OF_STOCK")];
      }
      throw error;
    }
  }
  async function place(tx) {
    const prior = await tx.getMany("market.pickups", ids);
    const results = prior.map(existing);
    const fresh = ids.filter((_, i) => !prior[i]);
    if (!fresh.length) return results;
    const products = await tx.getMany(
      "market.products",
      lines.map((l) => l.id),
      ["id", "price"],
    );
    const keys = lines.map((l) => (l.id - 1) * 3 + hub);
    const stocks = await tx.getMany("market.stock", keys, [
      "id",
      "available",
      "productid",
      "warehouseid",
    ]);
    let count = fresh.length,
      cents = 0;
    for (const [i, line] of lines.entries()) {
      const product = products[i],
        stock = stocks[i];
      if (
        !product ||
        product.price == null ||
        Math.round(product.price * 100) !== line.cents
      )
        return results.map((r) => r ?? new Declined("PRICE_CHANGED"));
      if (
        stock?.productid !== line.id ||
        stock.warehouseid !== hub ||
        !Number.isSafeInteger(stock.available) ||
        stock.available < line.qty
      )
        return results.map((r) => r ?? new Declined("OUT_OF_STOCK"));
      count = Math.min(count, Math.floor(stock.available / line.qty));
      cents += line.qty * line.cents;
      requireValid(Number.isSafeInteger(cents));
    }
    const winners = fresh.slice(0, count);
    for (const [i, line] of lines.entries()) {
      await tx.run({
        op: "update",
        table: "market.stock",
        id: keys[i],
        row: { available: stocks[i].available - line.qty * count },
      });
    }
    const insert = (table, rows) => tx.run({ op: "insert_many", table, rows });
    await insert(
      "market.pickups",
      winners.map((id) => ({ id, hub, cart, cents })),
    );
    await insert(
      "market.pickup_lines",
      winners.flatMap((id) =>
        lines.map((line) => ({
          id: id + ":" + line.id,
          orderid: id,
          productid: line.id,
          quantity: line.qty,
          unit_cents: line.cents,
        })),
      ),
    );
    await insert(
      "market.demo_charges",
      winners.map((id) => ({ id, cents })),
    );
    const accepted = new Set(winners);
    return results.map(
      (r, i) =>
        r ??
        (accepted.has(ids[i])
          ? { id: ids[i], hub, cents, replay: false }
          : new Declined("OUT_OF_STOCK")),
    );
  }
  for (let attempt = 0; ; attempt++) {
    try {
      return await pool.transaction(place);
    } catch (error) {
      if (error.code === "UNKNOWN") {
        // Reconcile each key independently. Never infer a decline from absence.
        const orders = await pool.run({
          op: "get_many",
          table: "market.pickups",
          ids,
        });
        return orders.map((order) => existing(order) ?? error);
      }
      if (error.code !== "CONFLICT" || attempt >= 15) throw error;
      await delay(Math.random() * Math.min(64, 2 ** attempt));
    }
  }
}

export function createCheckout(pool) {
  const lanes = new Map();
  let pending = 0;
  const metrics = { batches: 0, maxBatch: 0, peakPending: 0 };
  async function drain(quote, queue) {
    while (queue.length) {
      const batch = queue.splice(0, 32);
      const ids = [...new Set(batch.map((b) => b.id))];
      metrics.batches++;
      metrics.maxBatch = Math.max(metrics.maxBatch, batch.length);
      try {
        const results = await settle(pool, quote, ids);
        const byId = new Map(ids.map((id, i) => [id, results[i]]));
        for (const { id, resolve, reject } of batch) {
          const result = byId.get(id);
          if (result instanceof Error) reject(result);
          else {
            resolve(result);
            byId.set(id, { ...result, replay: true });
          }
        }
      } catch (error) {
        for (const job of batch) job.reject(error);
      } finally {
        pending -= batch.length;
      }
    }
    lanes.delete(quote.cart);
  }
  function submit(input) {
    const quote = normalize(input);
    if (pending >= 132) throw new Error("Checkout queue full");
    return new Promise((resolve, reject) => {
      pending++;
      metrics.peakPending = Math.max(metrics.peakPending, pending);
      let queue = lanes.get(quote.cart);
      if (!queue) {
        queue = [];
        lanes.set(quote.cart, queue);
        setImmediate(() => drain(quote, queue));
      }
      queue.push({ id: quote.id, resolve, reject });
    });
  }
  return { submit, stats: () => ({ ...metrics, pending }) };
}

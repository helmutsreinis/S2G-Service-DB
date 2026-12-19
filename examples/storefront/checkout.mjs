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
export async function checkout(pool, input) {
  const { id, hub, lines, cart } = normalize(input);
  const lookup = { op: "get", table: "market.pickups", id };
  function receipt(order, replay) {
    if (order.cart !== cart) throw new Declined("KEY_MISMATCH");
    return { id, hub, cents: order.cents, replay };
  }
  async function place(tx) {
    const prior = await tx.run(lookup);
    if (prior) return receipt(prior, true);
    let cents = 0;
    const rows = [];
    for (const line of lines) {
      const product = await tx.run({
        op: "get",
        table: "market.products",
        id: line.id,
        select: ["id", "price"],
      });
      if (
        !product ||
        product.price == null ||
        Math.round(product.price * 100) !== line.cents
      )
        throw new Declined("PRICE_CHANGED");
      // The demo seed assigns three consecutive warehouse rows per product.
      const stockId = (line.id - 1) * 3 + hub;
      const stock = await tx.run({
        op: "get",
        table: "market.stock",
        id: stockId,
        select: ["id", "available", "productid", "warehouseid"],
      });
      if (
        stock?.productid !== line.id ||
        stock.warehouseid !== hub ||
        !Number.isSafeInteger(stock.available) ||
        stock.available < line.qty
      )
        throw new Declined("OUT_OF_STOCK");
      await tx.run({
        op: "update",
        table: "market.stock",
        id: stockId,
        row: { available: stock.available - line.qty },
      });
      rows.push({
        id: id + ":" + line.id,
        orderid: id,
        productid: line.id,
        quantity: line.qty,
        unit_cents: line.cents,
      });
      cents += line.qty * line.cents;
      requireValid(Number.isSafeInteger(cents));
    }
    const order = { id, hub, cart, cents };
    await tx.run({ op: "insert", table: "market.pickups", row: order });
    await tx.run({ op: "insert_many", table: "market.pickup_lines", rows });
    // This is a local ledger entry only. Never invoke a payment service on retry.
    await tx.run({
      op: "insert",
      table: "market.demo_charges",
      row: { id, cents },
    });
    return receipt(order, false);
  }
  for (let attempt = 0; ; attempt++) {
    try {
      return await pool.transaction(place);
    } catch (error) {
      if (error.code === "UNKNOWN") {
        const order = await pool.run(lookup);
        if (order) return receipt(order, true);
        throw error;
      }
      if (error.code !== "CONFLICT" || attempt >= 15) throw error;
      await delay(Math.random() * Math.min(64, 2 ** attempt));
    }
  }
}

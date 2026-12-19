// Schema, least-privilege accounts and synthetic seed data for the sample shop.
// Everything here runs once at deploy time through an administrator session.
import { setTimeout as delay } from "node:timers/promises";

// Never edit an applied migration. Append the next version instead.
export const migrations = [
  {
    op: "migrate",
    version: 1,
    name: "shop_initial",
    statements: [
      "CREATE DATABASE IF NOT EXISTS shop",
      "CREATE TABLE IF NOT EXISTS shop.categories (id INT PRIMARY KEY, name TEXT UNIQUE)",
      "CREATE TABLE IF NOT EXISTS shop.locations (id INT PRIMARY KEY, name TEXT NOT NULL, city TEXT NOT NULL)",
      "CREATE TABLE IF NOT EXISTS shop.products (id INT PRIMARY KEY, sku TEXT UNIQUE, name TEXT NOT NULL, categoryid INT NOT NULL, price_cents BIGINT NOT NULL, description TEXT, cost_cents BIGINT, supplier_note TEXT, FOREIGN KEY(categoryid) REFERENCES categories(id))",
      "CREATE TABLE IF NOT EXISTS shop.stock (id INT PRIMARY KEY, productid INT NOT NULL, locationid INT NOT NULL, available INT NOT NULL, reorder_at INT NOT NULL, FOREIGN KEY(productid) REFERENCES products(id), FOREIGN KEY(locationid) REFERENCES locations(id))",
      "CREATE INDEX IF NOT EXISTS stock_by_product_location ON shop.stock(productid, locationid)",
      "CREATE TABLE IF NOT EXISTS shop.orders (id TEXT PRIMARY KEY, locationid INT NOT NULL, cart TEXT NOT NULL, total_cents BIGINT NOT NULL, placed TEXT NOT NULL, customer TEXT NOT NULL)",
      "CREATE TABLE IF NOT EXISTS shop.order_lines (id TEXT PRIMARY KEY, orderid TEXT NOT NULL, productid INT NOT NULL, quantity INT NOT NULL, unit_cents BIGINT NOT NULL, FOREIGN KEY(orderid) REFERENCES orders(id))",
      "CREATE INDEX IF NOT EXISTS lines_by_order ON shop.order_lines(orderid)",
    ],
  },
  {
    op: "migrate",
    version: 2,
    name: "shop_payments",
    statements: [
      // The outbox row. A managed webhook delivers each committed insert.
      "CREATE TABLE IF NOT EXISTS shop.payment_requests (id TEXT PRIMARY KEY, cents BIGINT NOT NULL, FOREIGN KEY(id) REFERENCES orders(id))",
      // Written only by the payment receiver's callback account.
      "CREATE TABLE IF NOT EXISTS shop.payments (id TEXT PRIMARY KEY, status TEXT NOT NULL, cents BIGINT NOT NULL, delivery TEXT NOT NULL, recorded TEXT NOT NULL)",
    ],
  },
];

export const accounts = {
  // Catalogue reader: select only, with column lists. No cost or supplier data.
  catalog: [
    ["shop.categories", "select", ["id", "name"], []],
    ["shop.locations", "select", ["id", "name", "city"], []],
    [
      "shop.products",
      "select",
      ["id", "sku", "name", "categoryid", "price_cents", "description"],
      [],
    ],
    [
      "shop.stock",
      "select",
      ["id", "productid", "locationid", "available"],
      [],
    ],
  ],
  // Checkout: read prices, read stock and write only `available`, insert orders.
  checkout: [
    ["shop.products", "select", ["id", "price_cents"], []],
    [
      "shop.stock",
      "select,update",
      ["id", "productid", "locationid", "available"],
      ["available"],
    ],
    ["shop.orders", "select,insert"],
    ["shop.order_lines", "insert"],
    ["shop.payment_requests", "insert"],
  ],
  // Payment callback: records outcomes, nothing else.
  payments: [["shop.payments", "select,insert"]],
  // Receipts and the change-feed consumer: read-only on order data.
  ops: [
    ["shop.orders", "select"],
    ["shop.order_lines", "select"],
    ["shop.payments", "select"],
    ["shop.products", "select", ["id", "sku", "name"], []],
    ["shop.locations", "select", ["id", "name", "city"], []],
  ],
};

export const hookName = "payment_requests";
export const hookConfig = (overrides = {}) => ({
  table: "shop.payment_requests",
  events: ["INSERT"],
  fields: ["id", "cents"],
  groups: [],
  template: { orderId: "{{NEW.id}}", cents: "{{NEW.cents}}" },
  request: {
    url: "fixture",
    method: "POST",
    auth: "hmac",
    secret_ref: "fixture",
    headers: {},
    query: {},
    timeout_ms: 2000,
    max_attempts: 8,
    delay_s: 1,
    max_in_flight: 4,
    order: "unordered",
    ...overrides,
  },
});

// Migrations and catalog changes can lose a race with a checkpoint or another
// commit. The command is idempotent, so resend it unchanged.
export async function retry(fn, attempts = 12) {
  for (let i = 0; ; i++) {
    try {
      return await fn();
    } catch (error) {
      if (error?.code !== "CONFLICT" || i >= attempts) throw error;
      await delay(20 + Math.random() * 40 * (i + 1));
    }
  }
}

export async function migrate(run) {
  const applied = [];
  for (const migration of migrations)
    applied.push(await retry(() => run(migration)));
  return applied;
}

/** `passwords` maps account role -> password. Returns the login names. */
export async function provision(run, passwords) {
  const users = {};
  for (const [role, grants] of Object.entries(accounts)) {
    const user = "shop_" + role;
    users[role] = user;
    await retry(() => run({ op: "user", user, password: passwords[role] }));
    for (const [table, level, read, write] of grants) {
      await retry(() => run({ op: "grant", user, scope: table, level }));
      if (read)
        await retry(() =>
          run({ op: "set_columns", user, table, read, write }),
        );
    }
  }
  // Store-wide aggregate metrics for the ops page, without administrator
  // rights (engine 4023056+). Changing this revokes the account's sessions,
  // so it happens here, before any pool signs in.
  await retry(() =>
    run({ op: "set_monitor", user: users.ops, enabled: true }),
  );
  return users;
}

export async function saveHook(run, overrides) {
  return retry(() =>
    run({
      op: "save_hook",
      name: hookName,
      revision: 0,
      config: hookConfig(overrides),
    }),
  );
}

const catalogue = [
  ["Baltic oak desk", "Workspace", 42500],
  ["Linen shade lamp", "Lighting", 7950],
  ["Riga task chair", "Workspace", 18200],
  ["Dune wool throw", "Textiles", 8900],
  ["Studio wall shelf", "Storage", 6400],
  ["Amber glass pendant", "Lighting", 11500],
  ["Alto espresso cup", "Kitchen", 1650],
  ["Reed floor basket", "Storage", 3900],
  ["Birch serving tray", "Kitchen", 2800],
  ["Nord reading light", "Lighting", 6750],
  ["Baltic linen set", "Textiles", 12300],
  ["Oak sideboard", "Storage", 56500],
  ["Steel laptop stand", "Workspace", 5490],
  ["Stoneware bowl", "Kitchen", 2200],
  ["Harbor floor lamp", "Lighting", 14500],
  ["Cloud cushion", "Textiles", 3200],
  ["Maple bench", "Workspace", 20700],
  ["Juniper vase", "Living", 4850],
  ["Pine coat rack", "Living", 5900],
  ["Felt desk mat", "Workspace", 2450],
  ["Copper kettle", "Kitchen", 7400],
  ["Wool floor rug", "Textiles", 23900],
  ["Rattan magazine rack", "Storage", 4300],
  ["Ceramic table lamp", "Lighting", 9800],
];
export const places = [
  ["Old Town pickup", "Rīga"],
  ["Harbour depot", "Tallinn"],
  ["Station locker", "Vilnius"],
];
export const stockId = (productId, locationId) =>
  (productId - 1) * places.length + locationId;

/** Entirely synthetic. Money is integer cents, never a float. */
export function seedRows() {
  const names = [...new Set(catalogue.map((c) => c[1]))];
  const rows = {
    "shop.categories": names.map((name, i) => ({ id: i + 1, name })),
    "shop.locations": places.map(([name, city], i) => ({
      id: i + 1,
      name,
      city,
    })),
    "shop.products": [],
    "shop.stock": [],
  };
  catalogue.forEach(([name, group, cents], i) => {
    const id = i + 1;
    rows["shop.products"].push({
      id,
      sku: "SHOP-" + (1000 + id),
      name,
      categoryid: names.indexOf(group) + 1,
      price_cents: cents,
      description: `${name} from the ${group.toLowerCase()} range. Synthetic demo item.`,
      cost_cents: Math.round(cents * 0.55),
      supplier_note: "Internal: supplier " + ((i % 4) + 1),
    });
    places.forEach((_, j) =>
      rows["shop.stock"].push({
        id: stockId(id, j + 1),
        productid: id,
        locationid: j + 1,
        available: 20 + ((i * 17 + j * 7) % 60),
        reorder_at: 10,
      }),
    );
  });
  return rows;
}

export async function seed(run) {
  const rows = seedRows();
  for (const table of [
    "shop.categories",
    "shop.locations",
    "shop.products",
    "shop.stock",
  ])
    await retry(() => run({ op: "insert_many", table, rows: rows[table] }));
  return Object.values(rows).reduce((n, r) => n + r.length, 0);
}

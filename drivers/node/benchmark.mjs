// Compare the previous and current driver against one local synthetic fixture.
import { pathToFileURL } from "node:url";
if (process.env.DATABASE_URL !== undefined || !process.argv[3])
  throw Error(
    "Run in an isolated shell with the server and trusted prior driver paths",
  );
const { createPool: old } = await import(pathToFileURL(process.argv[3]));
import { createPool as current } from "./index.mjs";
import { withDemo } from "../../examples/storefront/demo.mjs";
import assert from "node:assert/strict";
await withDemo(process.argv[2], async (_, reader, admin, w) => {
  const cfg = { ...w, user: admin.user, password: admin.password, size: 4 };
  const small = process.argv[4] === "small";
  if (!small) {
    const bootstrap = current(cfg);
    try {
      await bootstrap.sql(
        "create table market.grid(id int primary key, price int, stock int, active boolean, label text)",
      );
      await bootstrap.bulkInsert(
        "market.grid",
        ["id", "price", "stock", "active", "label"],
        Array.from({ length: 512 }, (_, i) => [
          i,
          i + 2,
          i % 17,
          i % 3 === 0,
          "Rīga" + i,
        ]),
      );
    } finally {
      bootstrap.close();
    }
  }
  const query =
    "select id,price,stock,active,label from market.grid order by id limit 512";
  const text = small
    ? "select id,price from market.products order by id limit 32"
    : query;
  const repeats = small ? 1250 : 250;
  let reference;
  const timings = {};
  for (const [name, createPool] of [
    ["base", old],
    ["new", current],
    ["new", current],
    ["base", old],
  ]) {
    const pool = createPool(small ? { ...w, size: 4 } : cfg);
    try {
      await pool.ready();
      for (let i = 0; i < 32; i++) {
        const rows = await pool.sql(text);
        reference ??= rows;
        assert.deepEqual(rows, reference);
      }
      const start = performance.now();
      const times = (
        await Promise.all(
          Array.from({ length: 4 }, async () => {
            const latency = [];
            for (let j = 0; j < repeats; j++) {
              const t = performance.now();
              const rows = await pool.sql(text);
              latency.push(performance.now() - t);
              assert.equal(rows.length, reference.length);
            }
            return latency;
          }),
        )
      ).flat();
      const rate = (times.length * 1000) / (performance.now() - start);
      console.log(
        name,
        reference.length,
        rate.toFixed(1),
        times
          .sort((a, b) => a - b)
          [Math.ceil(times.length * 0.95) - 1].toFixed(3),
      );
      (timings[name] ??= []).push(...times);
    } finally {
      pool.close();
    }
  }
  for (const [n, t] of Object.entries(timings))
    console.log(
      n,
      t.sort((a, b) => a - b)[Math.ceil(t.length * 0.95) - 1].toFixed(3),
    );
});

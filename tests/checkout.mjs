import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { randomUUID } from "node:crypto";
import { withDemo } from "../examples/storefront/demo.mjs";
import { connect } from "../examples/storefront/server.mjs";

const item = { id: 2, qty: 1, cents: 7950 };
const cart = () => ({ id: randomUUID(), hub: 1, items: [item] });
const round = (x) => Math.round(x * 10) / 10;
export async function race(exe, maintenance) {
  await withDemo(
    exe,
    async ({ url, stats }, reader, admin) => {
      const api = await connect(admin);
      const send = async (input, origin = url) => {
        const start = performance.now();
        const response = await fetch(url + "/checkout", {
          method: "POST",
          headers: { origin, "Content-Type": "application/json" },
          body: JSON.stringify(input),
        });
        const body = await response.text();
        return {
          status: response.status,
          body: body ? JSON.parse(body) : {},
          ms: performance.now() - start,
        };
      };
      const query = (sql) => api({ op: "sql", sql });
      const stock = async (id) =>
        (await api({ op: "get", table: "market.stock", id })).available;
      const report = () => api({ op: "write_stats" });
      await api({
        op: "update",
        table: "market.stock",
        id: 4,
        row: { available: 10 },
      });
      if (maintenance) {
        // Make old generations eligible for reclamation before starting the timer.
        for (let i = 0; i < 2; i++) {
          await api({
            op: "update",
            table: "market.stock",
            id: 4,
            row: { available: 10 },
          });
          await api({ op: "checkpoint" });
        }
      }
      const before = await report();
      const began = performance.now();
      const inputs = Array.from({ length: 100 }, cart);
      const results = await Promise.all(inputs.map((c) => send(c)));
      const elapsed = performance.now() - began;
      const metrics = stats();
      const after = await report();
      const accepted = results.filter((r) => r.status === 200);
      const soldOut = results.filter(
        (r) => r.status === 409 && r.body.error === "OUT_OF_STOCK",
      );
      const ids = accepted.map((r) => r.body.id).sort();
      const times = results.map((r) => r.ms).sort((a, b) => a - b);
      const delta = (section, name) =>
        (after[section]?.[name] ?? 0) - (before[section]?.[name] ?? 0);
      const result = {
        maintenance,
        elapsedMs: round(elapsed),
        p50: round(times[49]),
        p95: round(times[94]),
        p99: round(times[98]),
        accepted: ids.length,
        soldOut: soldOut.length,
        rotations: delta("automatic", "rotations"),
        retired: delta("automatic", "retired"),
        exported: delta("audit_export", "through"),
        ...metrics,
      };
      console.log(JSON.stringify(result));
      assert.equal(ids.length, 10);
      assert.equal(soldOut.length, 90);
      assert.equal(new Set(ids).size, 10);
      assert.equal(await stock(4), 0);
      assert.equal(after.halted, false);
      assert.equal(after.automatic?.rotation.errors ?? 0, 0);
      assert.equal(after.audit_export?.worker.failures ?? 0, 0);
      const winner = inputs.find((c) => c.id === ids[0]);
      assert.equal((await send(winner)).body.replay, true);
      assert.equal(
        (await send({ ...winner, hub: 2 })).body.error,
        "KEY_MISMATCH",
      );
      assert.equal((await send(cart(), "https://example.invalid")).status, 403);
      assert.equal((await send({ ...cart(), extra: 1 })).status, 400);
      assert.equal(
        (await send({ ...cart(), items: [item, item] })).status,
        400,
      );
      assert.equal(
        (await send({ ...cart(), items: [{ ...item, cents: 0 }] })).body.error,
        "PRICE_CHANGED",
      );
      const { products } = await (await fetch(url + "/catalogue")).json();
      const line = (id) => ({
        id,
        qty: 1,
        cents: products.find((p) => p.id === id).cents,
      });
      const first = await stock(1);
      assert.equal(
        (await send({ ...cart(), items: [line(1), item] })).body.error,
        "OUT_OF_STOCK",
      );
      assert.equal(await stock(1), first);
      for (const [table, key] of [
        ["pickups", "id"],
        ["pickup_lines", "orderid"],
        ["demo_charges", "id"],
      ]) {
        const rows = await query(
          "select * from market." + table + " limit 100",
        );
        assert.deepEqual(rows.map((r) => r[key]).sort(), ids);
        for (const row of rows)
          assert.equal(row.cents ?? row.unit_cents * row.quantity, 7950);
      }
      const multi = { ...cart(), items: [line(3), line(1)] };
      const copies = await Promise.all(
        Array.from({ length: 8 }, () => send(multi)),
      );
      assert.ok(
        copies.every((r) => r.status === 200 && r.body.id === multi.id),
      );
      assert.equal(copies.filter((r) => !r.body.replay).length, 1);
      assert.equal(await stock(1), first - 1);
      assert.equal(await stock(7), 36);
      assert.equal(
        (await query("select * from market.pickup_lines limit 100")).length,
        12,
      );
      assert.equal(
        (await query("select * from market.demo_charges limit 100")).length,
        11,
      );
      await api({ op: "logout" });
    },
    undefined,
    maintenance,
  );
}
if (import.meta.url === pathToFileURL(process.argv[1]).href)
  await race(process.argv[2], true);

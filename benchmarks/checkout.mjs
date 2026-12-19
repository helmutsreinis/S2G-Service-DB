import { race } from "../tests/checkout.mjs";
import { withDemo } from "../examples/storefront/demo.mjs";
import { connect } from "../examples/storefront/server.mjs";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";

for (let i = 0; i < 3; i++)
  for (const maintenance of [false, true])
    await race(process.argv[2], maintenance);

// Reuse one store and live sessions across waves, including restocks.
await withDemo(
  process.argv[2],
  async ({ url, stats }, reader, admin) => {
    const api = await connect(admin);
    const report = () => api({ op: "write_stats" });
    async function buy() {
      const id = randomUUID();
      const start = performance.now();
      const response = await fetch(url + "/checkout", {
        method: "POST",
        headers: { origin: url, "Content-Type": "application/json" },
        body: JSON.stringify({
          id,
          hub: 1,
          items: [{ id: 2, qty: 1, cents: 7950 }],
        }),
      });
      const body = await response.json();
      const ms = performance.now() - start;
      if (response.status === 200) {
        assert.equal(body.id, id);
        assert.equal(body.replay, false);
        assert.equal(body.cents, 7950);
        return { ms, id };
      }
      assert.equal(response.status, 409);
      assert.equal(body.error, "OUT_OF_STOCK");
      return { ms };
    }
    await api({
      op: "update",
      table: "market.stock",
      id: 4,
      row: { available: 0 },
    });
    await Promise.all(Array.from({ length: 100 }, buy));
    const before = await report(),
      initial = stats();
    const times = [],
      accepted = [];
    const start = performance.now();
    for (let wave = 0; wave < 10; wave++) {
      await api({
        op: "update",
        table: "market.stock",
        id: 4,
        row: { available: 10 },
      });
      const results = await Promise.all(Array.from({ length: 100 }, buy));
      const wins = results.filter((r) => r.id);
      assert.equal(wins.length, 10);
      accepted.push(...wins.map((r) => r.id));
      times.push(...results.map((r) => r.ms));
      assert.equal(
        (await api({ op: "get", table: "market.stock", id: 4 })).available,
        0,
      );
    }
    const elapsedMs = performance.now() - start;
    const after = await report(),
      last = stats();
    assert.equal(after.automatic.rotation.errors, 0);
    assert.equal(after.automatic.reclamation.errors, 0);
    assert.equal(after.audit_export.worker.failures, 0);
    assert.equal(after.halted, false);
    times.sort((a, b) => a - b);
    assert.equal(new Set(accepted).size, 100);
    for (const table of ["pickups", "pickup_lines", "demo_charges"]) {
      const rows = await api({
        op: "sql",
        sql: "select * from market." + table + " limit 101",
      });
      assert.deepEqual(
        rows.map((r) => r.orderid ?? r.id).sort(),
        accepted.sort(),
      );
    }
    const round = (n) => Math.round(n * 10) / 10;
    console.log(
      JSON.stringify({
        maintenance: true,
        waves: 10,
        buyers: 1000,
        accepted: accepted.length,
        soldOut: times.length - accepted.length,
        elapsedMs: round(elapsedMs),
        p50: round(times[499]),
        p95: round(times[949]),
        p99: round(times[989]),
        requests: last.requests - initial.requests,
        transactions: last.transactions - initial.transactions,
        conflicts: last.conflicts - initial.conflicts,
        rotations: after.automatic.rotations - before.automatic.rotations,
        retired: after.automatic.retired - before.automatic.retired,
        exported: after.audit_export.through - before.audit_export.through,
      }),
    );
    await api({ op: "logout" });
  },
  undefined,
  true,
);

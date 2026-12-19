// Compare just the inventory operation. No order or payment is created.
import assert from "node:assert/strict";
import { createPool } from "../drivers/node/index.mjs";
import { withDemo } from "../examples/storefront/demo.mjs";
import { connect } from "../examples/storefront/server.mjs";

await withDemo(process.argv[2], async (site, reader, admin, writer) => {
  const control = await connect(admin);
  const pool = createPool(writer);
  const stock = {
    op: "get",
    table: "market.stock",
    id: 4,
    select: ["available"],
  };
  const set = (available) => ({
    op: "update",
    table: "market.stock",
    id: 4,
    row: { available },
  });
  const sql =
    "update market.stock set available=available-@q where id=@id and available>=@q";
  async function reserve(guarded) {
    const start = performance.now();
    let accepted;
    if (guarded) {
      accepted = (await pool.sql(sql, { q: 1, id: 4 })).affected;
    } else {
      for (let i = 0; ; i++) {
        try {
          accepted = await pool.transaction(async (tx) => {
            const { available } = await tx.run(stock);
            if (!available) return 0;
            await tx.run(set(available - 1));
            return 1;
          });
          break;
        } catch (e) {
          if (e.code !== "CONFLICT" || i >= 30) throw e;
        }
      }
    }
    return { accepted, ms: performance.now() - start };
  }
  try {
    await pool.ready();
    await control(set(2));
    for (const mode of [true, false])
      assert.equal((await reserve(mode)).accepted, 1);
    for (let repeat = 0; repeat < 3; repeat++)
      for (const guarded of repeat % 2 ? [true, false] : [false, true]) {
        await control(set(10));
        const before = pool.stats();
        const start = performance.now();
        const results = await Promise.all(
          Array.from({ length: 100 }, () => reserve(guarded)),
        );
        const elapsed = performance.now() - start;
        const after = pool.stats();
        const accepted = results.reduce((n, r) => n + r.accepted, 0);
        assert.equal(accepted, 10);
        assert.equal((await control(stock)).available, 0);
        assert.equal(after.unknown, 0);
        const lat = results.map((r) => r.ms).sort((a, b) => a - b);
        const round = (x) => Math.round(x * 10) / 10;
        console.log(
          JSON.stringify({
            guarded,
            accepted,
            elapsedMs: round(elapsed),
            p50: round(lat[49]),
            p95: round(lat[94]),
            p99: round(lat[98]),
            requests: after.requests - before.requests,
            conflicts: after.conflicts - before.conflicts,
          }),
        );
      }
  } finally {
    pool.close();
    await control({ op: "logout" });
  }
});

import { fork } from "node:child_process";
import { once } from "node:events";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { randomUUID } from "node:crypto";
import { withDemo } from "../examples/storefront/demo.mjs";
import { connect, startStorefront } from "../examples/storefront/server.mjs";

const item = { id: 2, qty: 1, cents: 7950 };
const cart = () => ({ id: randomUUID(), hub: 1, items: [item] });
const round = (x) => Math.round(x * 10) / 10;
export async function race(exe, maintenance) {
  await withDemo(
    exe,
    async ({ url, stats }, reader, admin, writer) => {
      const api = await connect(admin);
      const send = async (input, origin, base = url) => {
        const start = performance.now();
        const response = await fetch(base + "/checkout", {
          method: "POST",
          headers: {
            origin: origin ?? base,
            "Content-Type": "application/json",
          },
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
        connectMs: round(metrics.connectMs),
      };
      console.log(JSON.stringify(result));
      assert.equal(ids.length, 10);
      assert.equal(soldOut.length, 90);
      assert.equal(new Set(ids).size, 10);
      assert.equal(await stock(4), 0);
      assert.equal(after.halted, false);
      assert.equal(after.automatic?.rotation.errors ?? 0, 0);
      assert.equal(after.audit_export?.worker.failures ?? 0, 0);
      assert.equal(after.automatic?.reclamation.errors ?? 0, 0);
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
      // Two independent servers and two quantities compete for one row.
      // No process-local queue can guarantee this invariant.
      const other = await peer(reader, writer);
      try {
        await api({
          op: "update",
          table: "market.stock",
          id: 4,
          row: { available: 15 },
        });
        const mixed = await Promise.all(
          Array.from({ length: 32 }, (_, i) => {
            const qty = i % 4 < 2 ? 1 : 2;
            const input = { ...cart(), items: [{ ...item, qty }] };
            return send(input, undefined, i % 2 ? url : other.url);
          }),
        );
        assert.ok(
          mixed.every(
            (r) => r.status === 200 || r.body.error === "OUT_OF_STOCK",
          ),
        );
        const won = mixed.filter((r) => r.status === 200);
        assert.equal(await stock(4), 0);
        assert.equal(
          won.reduce((n, r) => n + r.body.cents, 0),
          15 * item.cents,
        );
        const keys = new Set(won.map((r) => r.body.id));
        const charges = await query(
          "select * from market.demo_charges limit 100",
        );
        assert.equal(charges.length, 11 + keys.size);
        assert.equal(charges.filter((c) => keys.has(c.id)).length, won.length);
      } finally {
        await other.close();
      }
      await api({ op: "logout" });
    },
    undefined,
    maintenance,
  );
}
async function peer(reader, writer) {
  const child = fork(import.meta.filename, ["--peer"], {
    serialization: "advanced",
    windowsHide: true,
  });
  const exit = once(child, "exit");
  try {
    const ready = once(child, "message", {
      signal: AbortSignal.timeout(15000),
    });
    child.send({ reader, writer });
    const [url] = await Promise.race([
      ready,
      exit.then(() => {
        throw Error("Peer startup failed");
      }),
    ]);
    return {
      url,
      async close() {
        child.disconnect();
        const [code] = await exit;
        assert.equal(code, 0);
      },
    };
  } catch (error) {
    child.kill();
    throw error;
  }
}
if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === "--peer" && process.send) {
    const [{ reader, writer }] = await once(process, "message");
    const site = await startStorefront(reader, 0, writer);
    const end = once(process, "disconnect");
    process.send(site.url);
    await end;
    await site.close();
  } else await race(process.argv[2], true);
}

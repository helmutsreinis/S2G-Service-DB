import assert from "node:assert/strict";
import { rootCertificates } from "node:tls";
import { createServer, connect } from "node:net";
import { once } from "node:events";
import { randomUUID } from "node:crypto";
import { createPool } from "../drivers/node/index.mjs";
import { checkout } from "../examples/storefront/checkout.mjs";
import { withDemo } from "../examples/storefront/demo.mjs";

await withDemo(
  process.argv[2],
  async (site, reader, admin, w, crash) => {
    const query = "select id,price from market.products where id=@id";
    const bad = createPool({ ...w, certificate: rootCertificates[0] });
    try {
      await assert.rejects(bad.sql(query, { id: 2 }), {
        code: "CONNECT_FAILED",
      });
    } finally {
      bad.close();
    }
    const p = createPool({ ...w, size: 1, maxQueue: 1, acquireTimeout: 60 });
    const stock = {
      op: "get",
      table: "market.stock",
      id: 4,
      select: ["available"],
    };
    const update = {
      op: "update",
      table: "market.stock",
      id: 4,
      row: { available: 0 },
    };
    try {
      assert.deepEqual(await p.sql(query, { id: 2 }), [{ id: 2, price: 79.5 }]);
      await assert.rejects(p.sql("select email from market.customers"), {
        code: "DENIED",
      });
      await assert.rejects(p.run({ ...update, row: { reorder_at: 0 } }), {
        code: "DENIED",
      });
      await assert.rejects(p.sql(" BEGIN;"), { code: "SESSION_CONTROL" });
      await assert.rejects(
        p.run({ op: "get", toJSON: () => ({ op: "begin" }) }),
        { code: "SESSION_CONTROL" },
      );
      await assert.rejects(
        p.transaction(async (tx) => {
          await tx.run(update);
          await tx.sql("COMMIT").catch(() => {});
        }),
        { code: "SESSION_CONTROL" },
      );
      assert.equal((await p.run(stock)).available, 20);
      await assert.rejects(p.run({ op: "sql", sql: "x".repeat(4 << 20) }), {
        code: "FRAME_LIMIT",
      });
      await assert.rejects(
        p.transaction(async (tx) => {
          await tx.run(update);
          const queued = p.run(stock);
          await assert.rejects(p.run(stock), { code: "POOL_FULL" });
          await assert.rejects(queued, { code: "POOL_TIMEOUT" });
          throw Error("cancel");
        }),
        /cancel/,
      );
      assert.equal((await p.run(stock)).available, 20);
      await assert.rejects(
        p.transaction(async (tx) => {
          await tx.run(update);
          await tx.sql("select email from market.customers").catch(() => {});
        }),
        { code: "DENIED" },
      );
      assert.equal((await p.run(stock)).available, 20);
      assert.equal(p.stats().connections, 1);
    } finally {
      p.close();
    }
    await assert.rejects(p.run(stock), { code: "CLOSED" });

    // Drop only the next TLS reply after the final staged insert. This relay
    // forwards opaque bytes between two disposable loopback sockets.
    let drop = false;
    const relay = createServer((client) => {
      const upstream = connect(w.port, "127.0.0.1");
      const stop = () => {
        client.destroy();
        upstream.destroy();
      };
      for (const socket of [client, upstream]) {
        socket.on("error", stop);
        socket.on("close", stop);
      }
      client.pipe(upstream);
      upstream.on("data", (chunk) => {
        if (drop) {
          drop = false;
          stop();
        } else client.write(chunk);
      });
    });
    relay.listen(0, "127.0.0.1");
    await once(relay, "listening");
    const pool = createPool({ ...w, port: relay.address().port, size: 1 });
    const order = {
      id: randomUUID(),
      hub: 1,
      items: [{ id: 2, qty: 1, cents: 7950 }],
    };
    const interrupted = { ...order, id: randomUUID() };
    let restarted;
    try {
      const result = await checkout(
        {
          run: pool.run,
          transaction: (fn) =>
            pool.transaction(async (tx) => {
              const result = await fn(tx);
              drop = true;
              return result;
            }),
        },
        order,
      );
      assert.equal(result.replay, true);
      assert.equal(pool.stats().unknown, 1);
      assert.equal(pool.stats().connections, 2);
      assert.equal((await pool.run(stock)).available, 19);
      // Kill the database with an entire second checkout staged before COMMIT.
      await assert.rejects(
        checkout(
          {
            run: pool.run,
            transaction: (fn) =>
              pool.transaction(async (tx) => {
                const result = await fn(tx);
                restarted = await crash();
                return result;
              }),
          },
          interrupted,
        ),
        (e) => ["DISCONNECTED", "CONNECT_FAILED", "UNKNOWN"].includes(e.code),
      );
    } finally {
      pool.close();
      relay.close();
    }
    assert.ok(restarted);
    const next = createPool(restarted);
    try {
      assert.equal((await next.run(stock)).available, 19);
      assert.equal((await checkout(next, order)).replay, true);
      assert.equal(
        await next.run({
          op: "get",
          table: "market.pickups",
          id: interrupted.id,
        }),
        null,
      );
      assert.equal((await checkout(next, interrupted)).replay, false);
      assert.equal((await next.run(stock)).available, 18);
      const verify = createPool({
        ...restarted,
        user: admin.user,
        password: admin.password,
      });
      try {
        for (const table of ["pickups", "pickup_lines", "demo_charges"]) {
          const rows = await verify.sql(
            "select * from market." + table + " limit 10",
          );
          assert.deepEqual(
            rows.map((r) => r.orderid ?? r.id).sort(),
            [order.id, interrupted.id].sort(),
          );
        }
      } finally {
        verify.close();
      }
    } finally {
      next.close();
    }
  },
  undefined,
  true,
);
console.log(
  "Native TLS, pool limits, rollback, lost COMMIT reply and crash recovery passed.",
);

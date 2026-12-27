import assert from "node:assert/strict";
import { rootCertificates } from "node:tls";
import { createServer, connect } from "node:net";
import { once } from "node:events";
import { randomUUID } from "node:crypto";
import { createPool } from "../drivers/node/index.mjs";
import { createCheckout } from "../examples/storefront/checkout.mjs";
import { withDemo } from "../examples/storefront/demo.mjs";

const checkout = (pool, input) => createCheckout(pool).submit(input);
await withDemo(
  process.argv[2],
  async (site, reader, admin, w, crash) => {
    const warm = Array.from({ length: 12 }, () =>
      createPool({ ...w, size: 1 }),
    );
    try {
      const start = performance.now();
      await Promise.all(warm.map((p) => p.ready()));
      console.log(
        "12 simultaneous valid logins passed in",
        Math.round(performance.now() - start),
        "ms",
      );
    } finally {
      for (const p of warm) p.close();
    }
    const query = "select id,price from market.products where id=@id";
    assert.throws(() => createPool({ ...w, size: 65 }), RangeError);
    const wide = createPool({ ...w, size: 16 });
    try {
      await wide.ready();
      assert.equal(wide.stats().connections, 16);
      const values = await Promise.all(
        Array.from({ length: 16 }, () => wide.sql(query, { id: 2 })),
      );
      for (const rows of values) assert.equal(rows[0].id, 2);
    } finally {
      wide.close();
    }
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
      await p.ready();
      await assert.rejects(p.monitor(), { code: "DENIED" });
      assert.deepEqual(
        await p.readBatch("market.stock", [
          { op: "get", id: 4, select: ["available"] },
          { op: "get_many", ids: [9999, 4], select: ["available"] },
        ]),
        [{ available: 20 }, [null, { available: 20 }]],
      );
      await assert.rejects(
        p.atomic([
          {
            op: "decrement",
            table: "market.stock",
            by: { productid: 2, warehouseid: 1 },
            column: "available",
            amount: 1,
          },
          {
            op: "guard",
            table: "market.products",
            id: 2,
            equals: { price: 1 },
          },
        ]),
        { code: "GUARD_FAILED", step: 1, missing: false },
      );
      assert.equal(p.stats().connections, 1);
      assert.deepEqual(
        await p.getMany("market.stock", [4, 9999, 4], ["available"]),
        [{ available: 20 }, null, { available: 20 }],
      );
      await assert.rejects(p.getMany("market.stock", [4], ["reorder_at"]), {
        code: "DENIED",
      });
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
      assert.equal(p.stats().queueTimeouts, 1);
      assert.equal(p.stats().queueFull, 1);
      assert.ok(p.stats().connectMs > 0);
      const sent = p.stats().requests;
      await Promise.all([p.run(stock), p.run(stock)]);
      assert.equal(p.stats().requests, sent + 2);
      assert.ok(p.stats().maxWaitMs > 0);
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
    const single = { ...order, id: randomUUID() };
    const second = { ...order, id: randomUUID() };
    // Bound the admission queue even if all callers resend the same UUID.
    const capped = createCheckout(pool);
    const invalidQuote = { ...order, items: [{ ...order.items[0], cents: 0 }] };
    const queued = Array.from({ length: 132 }, () =>
      capped.submit(invalidQuote),
    );
    assert.throws(() => capped.submit(invalidQuote), /queue full/);
    const declined = await Promise.allSettled(queued);
    assert.ok(
      declined.every(
        (r) => r.status === "rejected" && r.reason.message === "PRICE_CHANGED",
      ),
    );
    assert.equal(capped.stats().pending, 0);
    assert.equal(capped.stats().maxBatch, 32);
    const interrupted = { ...order, id: randomUUID() };
    let restarted;
    try {
      const grouped = createCheckout({
        run: pool.run,
        transaction: (fn) =>
          pool.transaction(async (tx) => {
            const result = await fn(tx);
            drop = true;
            return result;
          }),
      });
      const results = await Promise.all(
        [order, second, order].map(grouped.submit),
      );
      assert.equal(grouped.stats().maxBatch, 3);
      assert.deepEqual(
        results.map((r) => r.id),
        [order.id, second.id, order.id],
      );
      assert.ok(results.every((r) => r.replay));
      assert.equal(pool.stats().unknown, 1);
      assert.equal(pool.stats().connections, 2);
      assert.equal((await pool.run(stock)).available, 18);
      drop = true;
      const recovered = await checkout(pool, single);
      assert.equal(recovered.id, single.id);
      assert.equal(recovered.replay, true);
      assert.equal(pool.stats().unknown, 2);
      assert.equal((await pool.run(stock)).available, 17);
      // Kill the database with another checkout staged before COMMIT.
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
      assert.equal((await next.run(stock)).available, 17);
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
      assert.equal((await next.run(stock)).available, 16);
      const verify = createPool({
        ...restarted,
        user: admin.user,
        password: admin.password,
      });
      try {
        await verify.sql("create table market.hot_probe(id int primary key, n int)");
        await verify.sql("insert into market.hot_probe(id,n) values(1,0)");
        const writers = createPool({
          ...restarted,
          user: admin.user,
          password: admin.password,
          size: 16,
        });
        try {
          await writers.ready();
          await Promise.all(
            Array.from({ length: 32 }, async () => {
              for (let j = 0; j < 4; j++)
                await writers.sql("update market.hot_probe set n=n+1 where id=1");
            }),
          );
          assert.deepEqual(await verify.sql("select n from market.hot_probe where id=1"), [
            { n: 128 },
          ]);
          const before = writers.stats().requests;
          const outcomes = await Promise.allSettled(
            Array.from({ length: 64 }, (_, i) =>
              writers.increment("market.hot_probe", i === 4 ? 2 : 1, i === 3 ? "bad" : "n"),
            ),
          );
          assert.equal(writers.stats().requests - before, 2);
          assert.equal(outcomes[3].status, "rejected");
          assert.equal(outcomes[4].value.affected, 0);
          assert.equal(outcomes.filter((r) => r.value?.affected === 1).length, 62);
          await assert.rejects(writers.increment("market.hot_probe", 1, "n", 0), {
            code: "INVALID",
          });
          assert.deepEqual(await verify.sql("select n from market.hot_probe where id=1"), [
            { n: 190 },
          ]);
          const token = randomUUID();
          for (let replay = 0; replay < 2; replay++)
            assert.equal(
              (await writers.increment("market.hot_probe", 1, "n", 2n, token)).affected,
              1,
            );
          assert.deepEqual(await verify.sql("select n from market.hot_probe where id=1"), [
            { n: 192 },
          ]);
          const add = { op: "sql", sql: "insert into market.hot_probe(id,n) values(2,@n)", params: { n: 1 } };
          await assert.rejects(writers.writePipeline([add, { op: "sql", sql: "begin" }]));
          const replies = await writers.writePipeline([
            add, add,
            { op: "sql", sql: "update market.hot_probe set n=n*3 where id=2" },
            { op: "atomic", commands: [
              { op: "decrement", table: "market.hot_probe", id: 2, column: "n", amount: 1 },
              { op: "insert", table: "market.hot_probe", row: { id: 1, n: 0 } },
            ] },
          ]);
          assert.equal(replies[0].ok.id, 2);
          assert.equal(replies[1].error, "DUPLICATE_KEY");
          assert.equal(replies[2].ok.affected, 1);
          assert.equal(replies[3].error, "DUPLICATE_KEY");
          assert.deepEqual(await verify.sql("select n from market.hot_probe where id=2"), [
            { n: 3 },
          ]);
          assert.equal(writers.stats().connections, 16);
          assert.equal(writers.stats().waiting, 0);
        } finally {
          writers.close();
        }
        await verify.sql(
          "create table market.exact_probe(id bigint primary key, n bigint not null unique)",
        );
        const large = 9007199254740993n;
        await verify.sql(
          "insert into market.exact_probe(id,n) values(@id,@n)",
          { id: large, n: -(1n << 63n) },
        );
        await verify.sql(
          "insert into market.exact_probe(id,n) values(2,9223372036854775807)",
        );
        assert.deepEqual(
          await verify.getMany("market.exact_probe", [large, 2]),
          [
            { id: large, n: -(1n << 63n) },
            { id: 2, n: (1n << 63n) - 1n },
          ],
        );
        const exact = createPool({
          ...restarted,
          user: admin.user,
          password: admin.password,
          losslessNumbers: true,
        });
        try {
          await verify.sql(
            "create table market.short_numbers(id int primary key, price decimal, label text)",
          );
          await verify.sql(
            "insert into market.short_numbers(id,price,label) values(1,1.25,@label)",
            { label: "Rīga 😀" },
          );
          const text =
            "select price,label from market.short_numbers where id=1";
          const [normal] = await verify.sql(text);
          const [raw] = await exact.sql(text);
          assert.equal(normal.price, 1.25);
          assert.equal(raw.price.rawJSON, "1.25");
          assert.equal(raw.label, "Rīga 😀");
        } finally {
          exact.close();
        }
        const sent = verify.stats().requests;
        for (const [id, code] of [
          [Number(large), "UNSAFE_INTEGER"],
          [1n << 64n, "INTEGER_RANGE"],
        ]) {
          await assert.rejects(verify.getMany("market.exact_probe", [id]), {
            code,
          });
        }
        assert.equal(verify.stats().requests, sent);
        for (const [sql, code] of [
          ["insert into market.exact_probe(id,n) values(2,8)", "DUPLICATE_KEY"],
          [
            "insert into market.exact_probe(id,n) values(3,9223372036854775807)",
            "DUPLICATE_KEY",
          ],
          ["insert into market.exact_probe(id,n) values(3,null)", "NOT_NULL"],
          [
            "insert into market.demo_charges(id,cents) values('absent',1)",
            "FOREIGN_KEY",
          ],
        ]) {
          await assert.rejects(verify.sql(sql), { code });
        }
        // A projected response can exceed the frame limit even with only
        // one stored row. Reject it before the native transport closes.
        await verify.sql(
          "create table market.bulk_probe(id int primary key, payload text)",
        );
        await verify.sql(
          "insert into market.bulk_probe(id,payload) values(1,@text)",
          { text: "x".repeat(32768) },
        );
        // A multi-record TLS response followed immediately by a small one.
        for (const column of ["payload", "id"]) {
          const [row] = await verify.sql(
            `select ${column} from market.bulk_probe where id=1`,
          );
          assert.equal(row[column], column === "id" ? 1 : "x".repeat(32768));
        }
        const ids = Array(128).fill(1);
        await assert.rejects(verify.getMany("market.bulk_probe", ids), {
          code: "INVALID",
        });
        const rows = await verify.getMany("market.bulk_probe", ids, ["id"]);
        assert.equal(rows.length, 128);
        assert.equal(verify.stats().connections, 1);
        for (const table of ["pickups", "pickup_lines", "demo_charges"]) {
          const rows = await verify.sql(
            "select * from market." + table + " limit 10",
          );
          assert.deepEqual(
            rows.map((r) => r.orderid ?? r.id).sort(),
            [order.id, second.id, single.id, interrupted.id].sort(),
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

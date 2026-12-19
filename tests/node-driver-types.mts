// Compile only. Exercise consumer inference without connecting to a server.
import {
  createPool,
  PulseError,
  type PoolOptions,
} from "../drivers/node/index.mjs";

export async function read(options: PoolOptions) {
  const db = createPool(options);
  try {
    await db.ready();
    const status = await db.monitor();
    const batch = await db.atomic([
      { op: "guard", table: "market.products", id: 2, equals: { price: 79.5 } },
      {
        op: "decrement",
        table: "market.stock",
        by: { warehouseid: 1, productid: 2 },
        column: "available",
        amount: 1,
      },
    ]);
    // @ts-expect-error Session control cannot appear inside a batch.
    await db.atomic([{ op: "commit", table: "market.stock" }]);
    const available: number | undefined = await db.transaction(async (tx) => {
      const rows = await tx.getMany<{ available: number }>(
        "market.stock",
        [4],
        ["available"],
      );
      // @ts-expect-error Missing or hidden keys must be handled.
      const unsafe: number = rows[0].available;
      // @ts-expect-error A transaction handle cannot lease a second session.
      void tx.transaction;
      return rows[0]?.available;
    });
    const orders = await db.getMany<{ id: bigint | number }>(
      "market.orders",
      [9007199254740993n],
      ["id"],
    );
    const results = await db.sql<{ id: number }[]>(
      "select id from market.stock where id=@id",
      { id: 4 },
    );
    return {
      status,
      batch,
      available,
      orders,
      results,
      wait: db.stats().maxWaitMs,
    };
  } catch (error) {
    if (error instanceof PulseError && error.code === "DENIED") return null;
    throw error;
  } finally {
    db.close();
  }
}

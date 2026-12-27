# PulseDB Node.js driver

This experimental ES module uses native TLS protocol v1 on loopback. Node 22 or later needs no extra packages. The driver ships as source with [TypeScript declarations](index.d.mts). The generic result types describe the caller’s expected schema. Validate untrusted data at runtime. Use it in the server process only.

```js
import { readFileSync } from "node:fs";
import { createPool } from "./drivers/node/index.mjs";

const db = createPool({
  port: Number(process.env.PULSE_NATIVE_PORT),
  certificate: readFileSync(process.env.PULSE_CERT),
  user: process.env.PULSE_USER,
  password: process.env.PULSE_PASSWORD,
});
try {
  const product = await db.transaction(async tx => {
    const rows = await tx.sql(
      "select id,price from market.products where id=@id",
      { id: 2 },
    );
    return rows[0];
  });
  console.log(product);
} finally {
  db.close();
}
```

Use the native port printed by `pulsedb serve` and a trusted copy of that instance’s `server.der`. By default each restart generates a fresh certificate. For restart continuity configure a [stable identity](../../docs/operations.md#listeners-and-login) and fixed port. Retire the pool when rotating pins. A dropped in-flight command can still produce UNKNOWN. The driver verifies the localhost certificate and matches its exact bytes before sending credentials. Keep the certificate source protected against replacement.

- `sql(text, params)` binds named parameters. `run(command)` sends a JSON command. Use qualified table names. Keep commands and identifiers under application control. Never proxy arbitrary browser input.
- `await db.prepared("select qty from demo.parts where sku=@sku", { sku: "A" })` prepares on first use per physical connection. The pool caches 16 statements per connection and evicts the oldest first. Reconnecting starts empty. Raw statement controls are blocked in pooled commands. Use this method on the pool outside transaction callbacks. A third argument supplies an operation ID for a mutation. Keep secrets in parameters.
- `await db.bulkInsert("demo.parts", ["id","sku","qty"], [[1,"A",9]], { upsert: true, operationId: "load-42" })` returns inserted, updated and skipped counts. Each batch is atomic within the [server limits](../../docs/ingest.md#compact-batches) and 4 MiB driver frame. On a transaction handle omit the operation ID. The driver never automatically resends uncertain writes.
- Size the pool for independent concurrent commands. Larger pools increase TLS setup costs and can increase write latency once commits saturate. See the [Node and .NET TLS results](../../benchmarks/concurrency-tls.md).
- `await db.ready()` preconnects the pool when called before serving traffic. Skip it to keep lazy startup. If authentication fails, close the pool in your startup error handler.
- `await db.atomic(commands, operationId?)` submits one [guarded batch](../../docs/operations.md#atomic-batches) and returns `{ applied }` including guards. Use it on the pool, outside a transaction. Catch `GUARD_FAILED` for unmet conditions. `PulseError.step` identifies the zero-based command and optional `missing` indicates when no row was visible. Both fields can be absent on older servers. Integer adjustments support `increment` and `decrement`. Reconcile unknown outcomes using the original business key. See [Forma checkout](../../examples/storefront/checkout.mjs).
- `await db.increment(table, id, column, amount = 1, operationId?)` adds a positive integer to a visible, writable integer counter by primary key. Check `affected` (0 or 1). The pool collects up to 32 immediately available increments per native pipeline and dispatches partial groups on the next microtask. Each has its own authorization, durable commit outcome and promise. Groups may complete out of order. Use `Promise.allSettled` to see individual failures. Await pending calls before closing the pool. Queue limits count pipelines, and pool request metrics count frames. This API requires a server with increment pipeline support. Older servers reject it. No retry or SQL fallback is automatic. For an uncertain result use the original operation ID and identical arguments under the same account within the retry window. For multi-step consistency use a transaction or atomic batch.
- `await db.writePipeline(commands)` sends 1–32 independent writes on one session. Supported SQL includes INSERT and UPDATE without RETURNING. Inspect each ordered `{ ok }` or `{ error }` outcome, including zero affected rows. An invalid SQL statement rejects the envelope. A constraint failure affects its own member. For stock and order consistency, combine both operations inside one atomic member. Older servers reject SQL and atomic members. Reconcile any uncertain result before retrying. See the [contention measurements](../../benchmarks/orders-tls.md).

```js
const results = await db.writePipeline([
  { op: "sql", sql: "insert into shop.events(id,sku) values(@id,@sku)", params: { id: 1, sku: 7 } },
  { op: "sql", sql: "update shop.stock set qty=qty+1 where id=@id", params: { id: 8 } },
  { op: "atomic", operation_id: "order-42", commands: [
    { op: "decrement", table: "shop.stock", id: 7, column: "qty", amount: 1 },
    { op: "insert", table: "shop.orders", row: { id: 42, sku: 7 } },
  ] },
]);
```

- `await db.monitor()` fetches [store-wide aggregate metrics](../../docs/security.md#restricted-monitoring). Use a separate observer pool and keep credentials on the server.
- `await db.readBatch(table, commands)` combines 1–16 native point, bulk and SELECT reads of one table into an ordered array on one snapshot with one protected access decision. See [same-table read batches](../../docs/operations.md#same-table-read-batches).
- `await db.getMany("market.stock", [4, 7, 4], ["available"])` reads 1–128 primary keys from a single table snapshot. The same method works on the transaction handle. Results retain input order and repeated keys. Missing and tenant-hidden rows produce `null`. Forbidden projections fail the entire request. The server caps the combined serialized rows at 4 MiB minus 1 KiB and audits the protected read once per command. Use the matching server version for this new operation.
- `transaction(fn)` holds one session until commit or rollback. Await each statement sequentially using the supplied handle. A failed statement aborts the transaction even if its exception is caught. Keep callbacks short. There is no deadline on user callback code. Use the transaction API for session control.
- `for await (const rows of tx.pages(sql, params, 512))` pulls one bounded page at a time inside a read transaction. See [snapshot streaming](../../docs/streaming.md) for limits and cleanup.
- Default limits are four lazy connections (`size` from 1 to 64), 128 waiting requests (`maxQueue`), a 15,000 ms queue timeout (`acquireTimeout`) and 10,000 ms per handshake or exchange (`timeout`). `stats()` includes cumulative native requests excluding login, successful connection setup time (`connectMs`), time spent waiting for slots that were granted (`queueMs`, `maxWaitMs`), `queueFull` and `queueTimeouts`. Concurrent waits overlap, so cumulative time can exceed wall time. `close()` rejects queued work and retires active sessions when returned.
- Inspect `PulseError.code`. A saturated login queue returns `LOGIN_BUSY`. Authentication failures still return `DENIED`. `POOL_FULL` and `POOL_TIMEOUT` precede dispatch. `CONFLICT` allows a fresh transaction with bounded retries if the callback has no external side effects. `UNKNOWN` means a reply was lost or the database cannot confirm the outcome. The driver discards the connection and never automatically retries writes. Reconcile using a durable unique operation ID before repeating a purchase. [Forma](../../examples/storefront/checkout.mjs) demonstrates this pattern.
- JSON frames are limited to 4 MiB. Use JavaScript safe integers for numeric IDs and money in cents. Pass larger integers as JavaScript `bigint` (for example `9007199254740993n`). The native driver preserves integer tokens outside the safe Number range as bigint. It rejects unsafe Number inputs with UNSAFE_INTEGER before dispatch. Integer arguments must fit signed 64-bit or unsigned 64-bit JSON limits. PulseDB BIGINT columns accept signed 64-bit values. Explicitly stringify bigint values as decimal strings at HTTP or logging boundaries. This does not change ordinary JSON parsing in browser clients.

Run `node tests/node-driver.mjs target/release/pulsedb.exe` from the repository root to exercise the protocol and crash recovery on disposable data.


### Exact numeric replies

Set `losslessNumbers: true` on a Node 22+ pool to receive fractional or exponent tokens and integers beyond the supported bigint range as `JSON.rawJSON` objects. Read `value.rawJSON` for the exact text. Safe integer tokens remain numbers and other supported integer tokens remain bigint. The default retains the existing numeric API. Pass a decimal string for a decimal column or a validated `JSON.rawJSON` number token to avoid rounding on send. For composite primary keys, supply an array in declared order, for example `pool.getMany("db.items", [["a", 1], ["b", 2]])`.

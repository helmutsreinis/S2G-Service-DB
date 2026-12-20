# Pickup Shop: a sample webstore on PulseDB

A small but realistic store used to trial PulseDB as a webstore backend. It exercises the integration layer (transactional outbox and webhooks, change feed, column policies, audit export, migrations, MCP), not just CRUD. All data is synthetic. Everything runs on loopback in a disposable store.

See [FINDINGS.md](FINDINGS.md) for every engine limitation and workaround hit while building it, and [RESULTS.md](RESULTS.md) for test outcomes and latency figures.

## Run it

Build the engine once, then start the launcher. Use Node.js 22. There are no npm dependencies.

```sh
cargo build --release --locked --bin pulsedb
node examples/shop/launch.mjs target/release/pulsedb.exe
```

Omit `.exe` on Linux. The launcher prints the shop URL and an ops page URL. Press Ctrl+C to stop. The store directory is deleted on exit.

| Variable | Effect |
| --- | --- |
| `SHOP_PORT` | Fixed port for the site. Default is a free port. |
| `SHOP_MAINTENANCE=1` | Starts PulseDB with `PULSE_AUTO_CHECKPOINT_BYTES` and `PULSE_AUTO_RECLAIM=generations`. |
| `SHOP_AUDIT_EXPORT=1` | Starts PulseDB with `PULSE_AUDIT_EXPORT_DIR` pointing at a directory inside the disposable run folder. |
| `SHOP_CHECKOUT=transaction` | Uses the original multi-request checkout transaction instead of the one-request atomic batch. For comparison. |
| `SHOP_OPS_DETAIL=1` | Adds the per-delivery list to the ops page. This is the only setting that gives the running site an administrator session. |
| `PULSE_TLS_CERT_DER`, `PULSE_TLS_KEY_DER` | Paths to a stable localhost certificate and PKCS#8 key in DER form, passed through to PulseDB. The certificate then survives restarts. Keep the key outside the store and the source tree. |

The launcher generates a fresh random password for every account on every run. Passwords and the webhook signing key travel only through process environments (`PULSE_PASSWORD`, `PULSE_HOOK_KEY`) and memory. Nothing secret is written to a file, printed or passed as an argument.

What the launcher does, in order:

1. `pulsedb init` a new store in the OS temp directory.
2. Starts the payment receiver, then `pulsedb serve` with `PULSE_FIXTURE_ADDR` pointing at it.
3. Applies the two versioned migrations through the `migrate` ledger as `admin`.
4. Creates the four least-privilege accounts and their column lists.
5. Inserts the synthetic catalogue and registers the `payment_requests` webhook.
6. Starts the site.

## Run the tests

```sh
node tests/shop.mjs target/release/pulsedb.exe
```

The suite takes a few minutes and creates seven disposable stores. `SHOP_ONLY=oversell,webhooks` runs a subset (`permissions`, `findings`, `oversell`, `multi-item`, `lost-reply`, `latency`, `webhooks`, `crash`, `restart`, `stable-identity`). `SHOP_CHECKOUT=transaction` runs the whole suite on the original checkout path. `stable-identity` needs `openssl` on the PATH to make a throwaway certificate and reports itself as skipped without it. `SHOP_RESULTS=path.json` also writes the summary as JSON. The `findings` scenario re-probes each known engine gap and prints `confirmed` or `RESOLVED`, so rerunning it against a new engine build shows what changed.

Engine read-latency experiment (own disposable store, about 40 seconds). It measures a point read with and without a column policy, idle and next to writers. The reader pauses 5 ms after each response. The report includes idle WAL flushes per read, audit frames sharing a flush and groups containing both audit decisions and mutations. Set `READ_SECONDS` for the duration per case and `READ_WRITERS` for the number of loops sharing the four-session writer pool.

```sh
node examples/shop/read-latency.mjs target/release/pulsedb.exe
```

Optional read-only MCP example for an AI agent:

```sh
node examples/shop/mcp-example.mjs target/release/pulsedb.exe
```

## What is in the box

| File | Role |
| --- | --- |
| [launch.mjs](launch.mjs) | Disposable store, migrations, accounts, seed, webhook, receiver, site. `withShop()` is also the test harness. |
| [schema.mjs](schema.mjs) | Migrations, grants per account, webhook definition, synthetic seed. |
| [db.mjs](db.mjs) | Pool wrapper over the stock Node driver: reloads `server.der` after a restart when no stable identity is configured, and backs off on `LOGIN_BUSY`. |
| [checkout.mjs](checkout.mjs) | The idempotent checkout: one atomic batch by default, the original transaction as an option, with `UNKNOWN` handling for both. |
| [payments.mjs](payments.mjs) | Simulated payment provider: signed webhook receiver plus an idempotent callback write. |
| [ops.mjs](ops.mjs) | Receipts, the durable change-feed consumer and the ops status report. |
| [server.mjs](server.mjs) | The site's HTTP routes. Fixed, parameterized queries only. |
| [public/](public) | Static storefront and ops page. |
| [mcp-example.mjs](mcp-example.mjs) | An AI principal querying the catalogue over `/mcp`. |

### Accounts

| Account | Rights |
| --- | --- |
| `shop_catalog` | Select on categories, locations, products and stock, with column lists. `cost_cents`, `supplier_note` and `reorder_at` are hidden. |
| `shop_checkout` | Select `id, price_cents` on products. Select on stock and update of `available` only. Select and insert on orders. Insert on order lines and payment requests. |
| `shop_payments` | Select and insert on `payments`. Used only by the payment receiver's callback. |
| `shop_ops` | Select on orders, order lines and payments, plus product and location names. Serves receipts and owns the change-feed position. Holds the restricted monitoring grant, which supplies the ops page with store-wide aggregates. |
| `admin` | Migrations and provisioning at launch only. The running site holds no administrator session unless `SHOP_OPS_DETAIL=1` is set. |

### Routes

| Route | Behaviour |
| --- | --- |
| `GET /api/catalogue?q=&category=` | Products with stock per pickup location. Cached for one second. Serves the last good snapshot, marked `stale`, while the database is unreachable. |
| `POST /api/checkout` | `{id, location, items:[{id, qty, cents}], customer}`. The browser generates the order UUID. `200` placed or replayed, `409` declined (`OUT_OF_STOCK`, `PRICE_CHANGED`, `KEY_MISMATCH`), `400` invalid, `202` being verified, `503` nothing was sent. |
| `GET /api/orders/:uuid` | Receipt with lines and payment state. |
| `GET /api/ops`, `GET /ops` | Webhook delivery totals (pending, dead letters, oldest age), audit export, automatic maintenance, change-feed consumer, recent orders. The figures come from `monitor`, which reports the same aggregates as `write_stats.audit_export` and `write_stats.automatic`. |

### How checkout works

One request per order (`atomic`, engine `4023056` or later). The batch is evaluated in order at one position in the writer queue and commits once or not at all:

1. Insert the order under its UUID. A repeated UUID fails here with `DUPLICATE_KEY`.
2. Guard each product's price against what the customer saw.
3. Decrement each stock row through the `(productid, locationid)` index, only if `available >= qty`.
4. Insert the lines (`insert_many`) and one `payment_requests` row.

Outcomes:

- `DUPLICATE_KEY`: read the stored order and compare carts. Same cart returns the original receipt. A different cart is `KEY_MISMATCH`.
- A failed guard includes the zero-based step and whether a matching row was visible. This lets the client distinguish missing records, changed prices and insufficient quantities in one response. Older servers require follow-up reads.
- `UNKNOWN`: send the same batch again with the same UUID, up to four more times with backoff. If the first one landed, step 1 answers `DUPLICATE_KEY` and the customer gets the original receipt. If it is still unresolved the customer sees "your order is being verified" (HTTP 202) and keeps the same UUID. The site never reports an unknown outcome as failed.

There is no optimistic retry on this path: the test runs record zero `CONFLICT`s.

`SHOP_CHECKOUT=transaction` selects the original path, which still works on every engine version: an explicit transaction that looks up the order, checks prices with `get_many`, reads each stock row through the index, updates by primary key and inserts, in nine or more round trips, rerunning on `CONFLICT` up to 24 times.

### How payment works

Checkout never calls the payment provider. The committed `payment_requests` row is delivered by PulseDB's managed webhook to the signed loopback receiver. The receiver verifies the HMAC signature and timestamp, charges each order UUID at most once, records the outcome in `shop.payments` through its own account and only then answers 204. Retries, lost acknowledgements and dead-letter replays all land on the same idempotent path.

## Limits of this sample

- The site is a single Node process.
- The cart lives in the browser's `localStorage`. There are no customer accounts.
- The receiver's charge ledger is in memory. The `payments` table is the durable record.
- The ops page has no authentication. It is loopback only, like the rest of the demo.

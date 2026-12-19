# Forma · A PulseDB storefront

Explore 18 illustrated homewares from the synthetic [market fixture](../market.mjs). Search, filter, save favorites and compare stock across Rīga, Tallinn and Vilnius. Choose a pickup location, add quantities and print a list. **Check availability** reads current prices and quantities from PulseDB. This demo makes no reservations, orders or payments.

## Run locally

Use Node.js 22 or later. Run these commands from the repository root on Windows. On Linux and macOS, omit `.exe`. Skip the build if a release binary is already available.

```sh
cargo build --release --locked --bin pulsedb
node examples/storefront/demo.mjs target/release/pulsedb.exe
```

Open the loopback URL printed in the terminal. The launcher creates a temporary store, seeds the fixture, applies the [pickup migration](../../docs/migrations.md) twice to verify idempotence, creates a restricted account and starts the site. Press Ctrl+C to stop the two servers and remove the temporary store. Each launch selects an available port. Saved pieces, the location and the list stay in browser storage for that origin, so a new port starts with a fresh list. If storage is disabled, they last until you reload.

No npm dependencies are needed for the site. [studio.mjs](studio.mjs) generates the product and room illustrations from local SVG shapes.

## Connect an existing local demo

Apply the versioned `pickupMigration` from [demo.mjs](demo.mjs) to the synthetic market fixture as an administrator before connecting the reader. This example assumes no prior migration ledger. If you already have migrations, assign the next version. Grant read access to `pickup_days` alongside the existing product columns.

For an already populated `market` fixture, set `PULSE_HTTP_PORT` to its loopback HTTP port, `PULSE_STORE_USER` to a dedicated reader and `PULSE_STORE_PASSWORD` to its password in the server process environment. Run `node examples/storefront/server.mjs`. Never use the administrator account for this mode. This command leaves the existing database running when you close the site.

Follow [demo.mjs](demo.mjs) for the read grants and column policies. Leave write lists empty.

| Table | Read columns |
| --- | --- |
| `market.products` | `id`, `sku`, `name`, `price`, `specs`, `pickup_days` |
| `market.stock` | `id`, `productid`, `warehouseid`, `available` |
| `market.warehouses` | `id`, `city` |

The browser asks [server.mjs](server.mjs) for `GET /catalogue`. Node holds a PulseDB bearer session, runs two fixed queries and returns selected fields only. Search and sorting run in the browser. The service rejects unknown routes and query strings, and never forwards arbitrary commands. The warehouse list and the product-stock join are separate reads. The fixture has 3 warehouses and 54 joined rows. The example fails closed at 10 warehouses or 100 joined rows to avoid showing truncated results. It requires known artwork SKUs and one stock row at most per product and warehouse.

Keep this example on loopback. Anyone with access to the site can read its catalogue. Restart the site with a valid reader if the database session expires or is revoked. A failed refresh leaves the previous quantities visible with a warning.

## Verification

Run the integration test against a disposable store. It checks the public response, table and column permissions, write denial, an inventory change and session revocation.

```sh
node tests/storefront.mjs target/release/pulsedb.exe
```

To exercise an upgrade, append `--upgrade-from=path/to/previous/pulsedb.exe` to the integration test. The test seeds with the earlier binary, shuts down, reopens the same store with the new binary and verifies the migration. It checks structured errors, permissions and the pickup lead time.

The optional browser test uses Chrome and the existing management console's `playwright-core` dev dependency. Run `npm ci --prefix ui/management` if those dependencies are missing. Set `CHROME_CHANNEL=msedge` to use an installed Edge browser instead. Set `STORE_SCREENSHOTS=1` to save local screenshots in the ignored `examples/storefront/.run/` directory.

```sh
node tests/storefront.mjs target/release/pulsedb.exe --browser
```

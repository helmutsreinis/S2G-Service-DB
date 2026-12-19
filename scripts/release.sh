#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
npm --prefix ui/management ci --ignore-scripts --no-audit --no-fund
npm --prefix ui/management run build
node ui/management/node_modules/typescript/bin/tsc --strict --noEmit --target es2022 --module nodenext tests/node-driver-types.mts
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --features ui -- -D warnings
cargo test --locked --workspace --features ui
cargo build --locked --workspace --release --features ui --bins
mkdir -p target/package/docs target/package/benchmarks target/package/examples target/package/tests
mkdir -p target/package/examples/storefront target/package/drivers/node
cp drivers/node/index.mjs drivers/node/index.d.mts drivers/node/README.md target/package/drivers/node/
cp examples/storefront/*.mjs examples/storefront/app.js examples/storefront/index.html examples/storefront/style.css examples/storefront/README.md target/package/examples/storefront/
cp examples/website.mjs examples/market.mjs target/package/examples/
cp tests/checkout.mjs tests/node-driver.mjs tests/rotation.mjs tests/storefront.mjs tests/website.mjs tests/market.mjs tests/webhook-recovery.mjs tests/webhook-server.mjs tests/webhook-flow.mjs tests/publication-compat.mjs tests/policy-compat.mjs tests/audit-compat.mjs tests/webhook-tenants.mjs target/package/tests/
cp benchmarks/atomic.mjs benchmarks/stock.mjs benchmarks/checkout.mjs benchmarks/rotation.mjs benchmarks/workers.mjs benchmarks/traffic.mjs benchmarks/publication.mjs benchmarks/transactions.mjs benchmarks/security.mjs benchmarks/audit.mjs benchmarks/tenant-hooks.mjs target/package/benchmarks/
cp docs/*.md target/package/docs/
cp benchmarks/*.md benchmarks/compaction.json benchmarks/*.jsonl benchmarks/*.txt target/package/benchmarks/
cp target/release/pulsedb target/release/pulsedb-cli target/release/pulsedb-bench README.md IMPLEMENTATION_STATUS.md target/package/
PULSE_TEST_SERVER="$PWD/target/package/pulsedb" cargo test --locked --features ui --test protocol
node target/package/tests/website.mjs target/package/pulsedb
node target/package/tests/node-driver.mjs target/package/pulsedb
node target/package/tests/checkout.mjs target/package/pulsedb
node target/package/tests/storefront.mjs target/package/pulsedb
node target/package/tests/market.mjs target/package/pulsedb
node target/package/tests/webhook-recovery.mjs target/package/pulsedb
node target/package/tests/webhook-flow.mjs target/package/pulsedb
node target/package/tests/webhook-tenants.mjs target/package/pulsedb
echo "Ready in target/package"

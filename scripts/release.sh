#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
npm --prefix ui/management ci --ignore-scripts --no-audit --no-fund
npm --prefix ui/management run build
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --features ui -- -D warnings
cargo test --locked --workspace --features ui
cargo build --locked --workspace --release --features ui --bins
mkdir -p target/package/docs target/package/benchmarks
cp docs/*.md target/package/docs/
cp benchmarks/*.md benchmarks/compaction.json benchmarks/*.jsonl benchmarks/*.txt target/package/benchmarks/
cp target/release/pulsedb target/release/pulsedb-cli target/release/pulsedb-bench README.md IMPLEMENTATION_STATUS.md target/package/
PULSE_TEST_SERVER="$PWD/target/package/pulsedb" cargo test --locked --features ui --test protocol
echo "Ready in target/package"

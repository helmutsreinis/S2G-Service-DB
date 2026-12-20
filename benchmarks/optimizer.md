# Query statistics and bounded reads

Windows x64, synthetic disposable local stores. Run the following from the repository root with the locked PostgreSQL tool dependencies installed. On Windows add .exe to the executable paths.

```sh
cargo build --locked --release --features ui --bin pulsedb --example optimizer --example ingest
target/release/examples/optimizer
target/release/examples/ingest
cargo test --locked --features ui --lib storage::tests::smoke_log -- --ignored --exact --nocapture
node tools/postgresql/test.mjs target/release/pulsedb --scale
```

The [query harness](../examples/optimizer.rs) creates a secondary integer index, loads 8,192 rows and checkpoints. One value occurs 7,500 times. The other 692 keys are unique. Each lookup time averages 20 calls after EXPLAIN ANALYZE. The benchmark checks result counts. The [stream tests](../tests/optimization.rs) also compare individual results, ties and join fanout with ordinary SQL.

Two consecutive release runs without concurrent workspace tests gave these results.

| Operation | Run 1 | Run 2 |
|---|---:|---:|
| Common key before analysis | 20.07 ms | 20.17 ms |
| Rare key before analysis | 21.35 µs | 20.86 µs |
| ANALYZE | 2.74 ms | 2.82 ms |
| Common key after analysis | 19.58 ms | 19.80 ms |
| Rare key after analysis | 16.95 µs | 20.81 µs |
| Plain scan, 16 pages | 18.74 ms | 19.15 ms |
| Ordered scan, 16 pages | 280.35 ms | 280.57 ms |
| Grouped scan, 693 groups in 2 pages | 30.58 ms | 31.06 ms |

Both plans stayed the same across ANALYZE. The existing estimates already chose a scan for the common key and an equality lookup for the rare one. The fixed execution order and warm caches preclude attributing the timing differences to better plans.

Plain pulls seek by key. Each ordered pull rescans all 8,192 rows to retain a bounded window, so the 16 pulls evaluate 131,072 input rows. The grouped query rescans twice. This trades CPU and repeated reads for bounded working sets. A spillable sort or reusable sorted run would address this cost. The harness does not measure peak RSS.

The local Node and PGlite scale test copied 250,277 synthetic rows across seven tables in 250 batches in 19.161 seconds, including target row count checks. It ran concurrently with the workspace suite. This is a compatibility check under load, with no remote database access or end-to-end network comparison.

The [ingest harness](ingest.md) measured 105,486 and 106,846 inserts/s and 78,588 and 80,044 updates/s with compact 4,096-row batches. Prepared reads averaged 16.66–16.81 µs across four passes with 39,999 plan hits and one miss per run on an unanalyzed table.

The separate unoptimized WAL smoke test performed 200 durable commits per case after ten warmups. Small records reached 1,253 commits/s with p95 of 890 µs. With 100 KiB bodies it reached 209 commits/s with p95 of 5,212 µs.

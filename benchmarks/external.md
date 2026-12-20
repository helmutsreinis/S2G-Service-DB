# Ordered pulls, external grouping and join planning

Windows x64, optimized embedded engine, two consecutive runs on disposable local stores after workspace tests finished. Use [the benchmark harness](../examples/optimizer.rs).

```sh
cargo build --release --locked --features ui --example optimizer
target/release/examples/optimizer --scale
```

The fixture has 8,192 checkpointed rows. The secondary integer key repeats 7,500 times and has 692 other distinct values. The test warms the table with lookup measurements, runs ANALYZE, adds 64 referencing rows and checks join results. It then pulls 512 rows per page in a single read transaction. Timings cover all pages and include the initial index directory or temporary result construction. Each run verifies counts and checks that live temporary bytes return to zero. See [integration tests](../tests/external.rs) for value-by-value checks and rollback, quota and revocation cases.

| Query | Run 1 | Run 2 |
|---|---:|---:|
| Plain scan, 16 pages | 19.00 ms | 18.26 ms |
| Covered secondary ORDER BY, 16 pages | 17.02 ms | 16.46 ms |
| GROUP BY, 693 groups | 18.58 ms | 18.88 ms |
| Two-column external ORDER BY, 16 pages | 43.35 ms | 43.49 ms |
| GROUP BY and ORDER BY, 8,192 groups | 61.25 ms | 62.47 ms |
| Indexed inner join, 64 matches | 0.60 ms | 0.52 ms |
| Hash left join, 64 matches | 15.76 ms | 16.00 ms |
| Two-column external ORDER BY, 131,072 rows | 1.433 s | 1.426 s |
| GROUP BY and ORDER BY, 131,072 groups | 2.031 s | 2.072 s |

The [previous ordered scan](optimizer.md) took 280.35 and 280.57 ms. The same projection and data now take about one sixteenth of that time. The new path reads a directory of 693 typed keys once and resumes in the posting lists. This example benefits from coverage and low cardinality. The two-column query takes the external path and projects an extra field. The first three queries used no temporary disk. Across the two smaller external cases, the store reported a peak of 443,384 temporary bytes.

The inner join starts from 64 rows and probes the 8,192-row primary index. The left join must preserve all 8,192 left rows, so it hashes the 64 right rows. Both examined 64 candidate matches, with hash build work separate. During development the nested left join examined 524,288 pairs and took 428 ms in one run. That observation predates the final build and is only a diagnostic comparison. The timings for joins come from EXPLAIN ANALYZE. The benchmark reruns both queries to check the counts.

With `--scale`, a second table has 131,072 rows and 64 repeating keys. The harness verifies each returned ID, sort position and group count across 256 pages per query. The store-wide logical temporary high-water mark was 10,483,688 bytes in both runs. This counter spans all cases and excludes filesystem overhead and RAM. Inputs, merge outputs and result cursors can coexist. This benchmark does not establish a process memory ceiling or measure concurrent workloads.

One separate [ingest regression run](ingest.md) reached 106,221 compact inserts/s and 78,756 compact upserts/s in batches of 4,096. Prepared reads averaged 17.26 and 17.02 µs. The unoptimized durable WAL smoke test completed 200 commits per case with p95 of 947 µs for small records and 6,254 µs for 100 KiB bodies.

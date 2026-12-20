# High-cardinality ordering and join planning

Windows x64, release build, disposable local stores. Run [the harness](../examples/join_planning.rs) twice from the repository root.

```sh
cargo build --locked --release --features ui --example join_planning
target/release/examples/join_planning
```

The two main tables contain 32,768 rows each. Their integer join columns have unique values in opposite orders, with no secondary indexes at the start. The first table carries an additional 512-byte text field. A third table has 128 rows referencing the second by primary key. Inputs are checkpointed before join tests.

The large equality join has 1,073,741,824 possible pairs. The harness checks the result count and sum against a closed-form answer, then checks that the planner starts the three-table join from the small table and returns 128 matches. Join timings are single EXPLAIN ANALYZE measurements in each process. The candidate counter excludes building partitions and seeks. Peak temporary bytes are store-wide logical file lengths at the end of the partition benchmark, before sorting. The test does not measure process RSS or peak memory.

The ordering comparison runs first without an index and then with a secondary index on the first table's ordering field, followed by another checkpoint. Both top-64 cases use the same bounded selection algorithm. Each mean covers three executions after EXPLAIN ANALYZE and verifies row identifiers and payload lengths. The full pull projects only the ordering key and ID, checks every value across 64 pages, and includes the initial scan and merge. The harness checks that live scratch bytes return to zero. Fixed execution order and warm caches limit comparisons.

| Operation | Run 1 | Run 2 |
|---|---:|---:|
| Unindexed top 64 with payload | 124.45 ms | 126.01 ms |
| Secondary index top 64 with payload | 54.44 ms | 54.61 ms |
| Unindexed full ordered pull | 258.66 ms | 266.47 ms |
| Covered full ordered pull | 215.77 ms | 217.36 ms |
| Partitioned hash join | 586.25 ms | 586.42 ms |
| Three-table indexed chain | 5.91 ms | 4.50 ms |

The indexed top-64 query was about 2.3 times as fast. Both paths reported zero initial spill runs. The indexed version orders compact keys before fetching the 64 payloads. The covered full pull still sorts every key and spills intermediate runs. The improvement for the full pull was smaller, about 17–18% less elapsed time.

Both partitioned joins used eight partitions, examined 32,768 matching candidates and reached 1,795,942 peak logical temporary bytes. The three-table plan started at the 128-row table and made 256 matching probes. These are different workloads. The tests also exercise null extension, duplicate matches, skew beyond a hash chunk, quota exhaustion and tenant checks. See [query tests](../tests/join_planning.rs) and [operating limits](../docs/optimizer.md#partitioned-hash-joins).

A separate [scale regression run](external.md) verified every output row while sorting 131,072 rows in 1.398 s and grouping and ordering 131,072 groups in 2.026 s. The [ingest harness](ingest.md) reached 106,717 compact inserts/s and 79,558 compact upserts/s in batches of 4,096. The unoptimized WAL smoke test completed 200 durable commits per case with p95 of 893 µs for small records and 5,582 µs with 100 KiB bodies.

# Compound join and schema validation measurements

Local Windows release build, synthetic temporary stores. Run the following from the workspace root.

```sh
cargo run --locked --release --features ui --example online
cargo run --locked --release --features ui --example ingest
```

## Compound join

Each run creates two checkpointed tables of 16,384 rows. Each first key has 256 matches. The second equality narrows that to one. The benchmark checks the output count of 256 and the sum of 32,640 on every timed query. Each cell below is the median of five executions after EXPLAIN ANALYZE. Each run starts with a fresh store.

| Plan | Candidates | Run 1 ms | Run 2 ms | Run 3 ms |
| --- | ---: | ---: | ---: | ---: |
| Partitioned hash, final filter | 16,384 | 247.38 | 245.37 | 245.08 |
| Partitioned hash, pushed filter | 256 | 123.14 | 123.67 | 122.71 |
| Composite index, pushed filter | 256 | 29.56 | 29.79 | 29.55 |

The control uses `b.flag=1 OR a.id<0` so the planner must keep both alternatives until after joining. All fixture IDs are nonnegative. The other cases use `b.flag=1`. The last adds an index on `a(k,n)`. These comparisons measure different plans on the same build. The control includes an extra comparison. The index build and checkpoint are outside the timed queries. Low selectivity, different key distributions or cold storage can change the result.

## Concurrent updates

The worker checks `flag>=0` across 16,384 rows. The caller polls and updates one row after each running response. Each phase uses a different key range and every update changes a value. A final negative write must fail after publication.

| Job | Run 1 ms | Run 2 ms | Run 3 ms | Updates per run | Slowest update across runs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Validation only | 28.25 | 27.64 | 28.37 | 33 | 1.37 ms |
| Validate and apply | 29.79 | 29.96 | 29.84 | 35 | 1.73 ms |

Timings include polling. A write can finish after the job completes. This short single-writer run does not measure sustained contention or guarantee a stall bound. Deterministic publication tests in `src/faults.rs` exercise invalid concurrent changes and missing event history.

The separate ingest run loaded 108,463 rows/s and upserted 83,010 rows/s at batch size 4,096. Validation and commit over 32,768 rows took 36.89 ms.

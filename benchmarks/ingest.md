# Prepared lookups and durable ingest

Windows x64, release mode, disposable local stores. Use the same binary for the Node.js integration test. Install the locked PostgreSQL tool dependencies as described in the [import guide](../tools/postgresql/README.md).

```sh
cargo build --locked --release --features ui --bin pulsedb --example ingest
target/release/examples/ingest
node tools/postgresql/test.mjs target/release/pulsedb --scale
```

## Embedded

The [harness](../examples/ingest.rs) times request construction through durable acknowledgement for 32,768 four-column rows per case. Each table has an integer primary key and a unique text index. The last case updates all existing quantities. Compact writes send positional arrays and receive counts. Object batches receive ordered keys. All cases share a process and run in a fixed order. The comparison includes different response sizes and cache warmup. The harness checks the final row count and integrity.

The lookup workload executes four alternating passes of 20,000 parameterized SELECTs over the updated table. It probes a unique SKU with a quantity predicate and verifies each returned quantity. A prepared handle spans both prepared passes. Times are mean end-to-end microseconds per embedded read. They exclude network and authentication.

Two consecutive final release runs, without concurrent workspace tests, produced the following rates.

| Operation | Rows per commit | First run, rows/s | Second run, rows/s |
|---|---:|---:|---:|
| Object insert_many | 128 | 59,101 | 58,942 |
| Compact insert | 128 | 61,033 | 60,954 |
| Object insert_many | 1,024 | 99,080 | 100,739 |
| Compact insert | 1,024 | 102,462 | 106,081 |
| Compact insert | 4,096 | 107,999 | 107,679 |
| Compact UPSERT, existing keys | 4,096 | 76,672 | 78,187 |

Most of the insert gain came from sharing a commit across more rows. At the same batch size of 1,024, compact writes gained about 3–5% over object input.

| Run | SQL pass 1 | Prepared pass 1 | SQL pass 2 | Prepared pass 2 |
|---|---:|---:|---:|---:|
| First, µs/read | 28.60 | 21.09 | 24.06 | 16.87 |
| Second, µs/read | 23.17 | 16.56 | 23.04 | 16.26 |

Across equal-length passes the means were 24.72 µs for regular SQL and 17.70 µs for prepared reads, about 28% lower. Both runs reported 39,999 plan hits after one initial miss. This comparison combines parsing and planning savings.

## Migration

The PGlite workload transfers 250,277 synthetic rows into seven tables over loopback TLS. The large table has 250,000 rows with an 800-character payload and a generated local key. Timing includes schema creation, copy, ordered field-by-field readback, counts and foreign key binding. It excludes source generation. The previous importer used 1,961 write batches and took 23.868 and 23.902 seconds. The compact path used 250 write batches with the same verification limit of 128 keys per read.

The first compact trial overlapped focused tests and took 17.332 seconds. The final release run after the workspace suite took 15.267 seconds (about 16,394 rows/s). Both verified all 250,277 rows. Against the previous 23.902-second run, elapsed time fell by 27–36%. These runs compare the complete importer changes, including batch sizing.

Treat these as local observations. Most of the migration volume is keyless data. Index density, write contention, disk latency, concurrent tests and remote source latency can change these results.

## Transactional schema validation and snapshot streams

Two later runs of the extended harness timed an INT to BIGINT change and an added positive-quantity check over 32,768 existing rows. The combined validation scans and durable transaction commit took **39.21 ms** and **38.56 ms**. Both changes preserve the encoded row layout. This does not measure a data rewrite.

After checkpointing, each run read all 32,768 rows from one table with the embedded stream API. Timing includes opening the snapshot, projecting ID and quantity, checking the relationship between those values for each returned row, requesting subsequent pages and releasing the snapshot. It excludes the preceding checkpoint and network transport.

| Requested rows per page | Pages | First run, rows/s | Second run, rows/s |
|---:|---:|---:|---:|
| 64 | 512 | 269,634 | 264,110 |
| 512 | 64 | 305,668 | 325,982 |
| 1,000 | 33 | 312,036 | 322,734 |

The harness visits sizes in ascending order, so cache warming can favor later passes. The two larger sizes finished within a few percent of each other. Measure the actual row width and consumer latency before selecting a page size.

The corresponding Node.js TLS integration run also exercised the transaction page iterator. The separate synthetic transfer phase verified all 250,277 rows in 250 batches in 15.439 seconds. No external database was required.

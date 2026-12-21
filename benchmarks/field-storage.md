# Field placement and cache redistribution

[66 raw samples](field-storage.jsonl) from [the field harness](../tests/field_storage.rs) and [the page and group harness](../tests/adaptive_storage.rs). Run on Windows x64 and Ubuntu 24.04 x64 under WSL on the same host, sequentially after compilation, Rust 1.100.1 release, synthetic temporary stores and default durability. No OS cache flush. Times are medians of three trials with rotating policy order. Engine byte counters exclude filesystem metadata and device amplification.

```sh
cargo test --locked --release --test field_storage --test adaptive_storage
cargo test --locked --release --test field_storage --test adaptive_storage -- --ignored --nocapture --test-threads=1
```

## Updating scalars beside stable text

Seed and checkpoint 48 rows with distinct 12,288-byte text bodies. Each of eight rounds updates all 48 counters in one transaction and checkpoints. Then perform 480 native point reads projecting only the counter. Group ceilings are 32 KiB cache, 4 MiB dirty and 2 MiB metadata. The first round includes the cost of moving stable fields. All rounds include statistics collection.

| Policy | First round bytes | All segment bytes | New payload bytes | Page bytes read for projection |
|---|---:|---:|---:|---:|
| Standard | 600,286 | 4,897,739 | 0 | 35,506,320 |
| Small | 603,181 | 4,920,896 | 0 | 5,917,720 |
| Adaptive | 607,574 | 236,632 | 589,920 | 6,412 |

Adaptive placement wrote 826,552 bytes of segments and new payloads combined, down 83.1% from standard. First-round bytes include payloads. Each layout added another 43,288 WAL bytes across eight rounds. The adaptive run staged 48 unique files, so the payload counter measures distinct bytes here. Duplicate content can reduce actual file writes elsewhere. Standard pages exceeded this small cache's capacity. The projected adaptive working set fit.

| Platform | Policy | First round ms | Eight rounds ms | 480 projected reads ms |
|---|---|---:|---:|---:|
| Windows | Standard | 49.97 | 442.49 | 10.28 |
| Windows | Small | 50.21 | 417.98 | 6.72 |
| Windows | Adaptive | 564.16 | 958.27 | 3.47 |
| Ubuntu | Standard | 39.93 | 319.94 | 9.18 |
| Ubuntu | Small | 44.95 | 319.90 | 4.67 |
| Ubuntu | Adaptive | 353.68 | 618.55 | 1.93 |

Conversion was expensive. Adaptive writes took 2.17× standard on Windows and 1.93× on Ubuntu including conversion. The first round includes individual file syncs. Full reads and row updates can also fetch separate bodies. One Ubuntu small-page trial took 1,512 ms versus 299 and 320 ms. Its cause is unknown. Keep standard as the default. Measure full-body access and a longer update horizon before enabling adaptive placement.

## Three stores sharing one budget

Repeat the [earlier experiment](adaptive-storage.md) with 512 rows per store and two passes over every eighth row per store. Time includes seeding, checkpoints and reads. The constrained group has 128 KiB cache and 256 KiB dirty capacity. The larger group has 8 MiB each. Both allow 2 MiB metadata.

| Group | Page bytes read | Peer bytes evicted | Spill bytes | Windows ms | Ubuntu ms |
|---|---:|---:|---:|---:|---:|
| Constrained | 3,290,112 | 167,700 | 1,353,924 | 177.26 | 150.55 |
| Larger | 1,645,056 | 0 | 0 | 152.64 | 155.86 |

The [prior constrained run](adaptive-storage.jsonl) read 17,598,672 page bytes. Allowing stores to evict peers reduced this by 81.3%. The larger group read the same number of bytes as before. This workload shifts demand sequentially. A separate four-store test checks simultaneous lookups and the group ceiling. It does not measure fairness.

## Sparse updates and verification

The 12-round sparse workload reproduced the [prior segment counts](adaptive-storage.md) for all layouts. Adaptive and standard medians for repeated keys were 476 and 526 ms on Windows, 484 and 484 ms on Ubuntu. Moving keys took 571 and 633 ms on Windows, 497 and 463 ms on Ubuntu. Smaller segments did not consistently improve elapsed time.

Both platforms passed 93 library tests and 163 integration tests across 25 selected suites, plus the WAL smoke benchmark and the three ignored storage benchmarks above. Windows also ran the compatibility fixture with PULSE_PREVIOUS_SERVER pointing at the e0c61f8 executable. It accepted the initial store and the standalone backup and rejected the PC16 store. See [upgrade guidance](../docs/operations.md#adaptive-row-pages-and-shared-memory).

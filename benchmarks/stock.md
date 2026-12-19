# Guarded stock decrement

Run `node benchmarks/stock.mjs target/release/pulsedb.exe` after building the release server with the UI feature. Both modes use the same Rust engine, actor, column policies, durable WAL and four warmed native TLS connections. The benchmark restocks one warehouse row to ten units before each burst of 100 simultaneous calls. It checks ten successful reservations and zero remaining units each time. It does not create orders or payment intents.

| Median over three bursts | Read then update in transaction | Guarded autocommit |
|---|---:|---:|
| p50 | 171.4 ms | 80.9 ms |
| p95 | 252.9 ms | 152.1 ms |
| p99 | 261.8 ms | 158.2 ms |
| Burst duration | 262.1 ms | 158.7 ms |
| Native requests | 445 | 100 |
| Conflict retries | 27 | 0 |

All buyers, including declines, enter the nearest-rank percentiles. The explicit transaction checks stock and updates only when available, retrying conflicts immediately. The guarded version sends one [conditional decrement](../docs/operations.md#guarded-stock-updates) and reads its affected count. Each burst starts with a new set of callers on the same pool. The warmup runs one successful request per mode. Order reverses in the middle repetition.

[Raw data](stock.jsonl) from Node 22.15.1 on Windows x64, Ryzen 5 3600, 32 GiB RAM, Rust 1.100.1 release, synthetic Forma store in the system temporary directory. Filesystem cache and background CPU and disk use were uncontrolled. Rust tests were compiling concurrently. These short bursts measure round trips, auditing and contention together. Full checkout still needs an atomic transaction and conflict handling.

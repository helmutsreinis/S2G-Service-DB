# Managed webhook measurements

These are historical single-delivery results from the original editor release. For the worker and batch comparison see [parallel webhook delivery](workers.md).

[Driver](webhooks.mjs) · [Windows trials](webhooks-windows.jsonl) · [Ubuntu WSL trials](webhooks-wsl.jsonl)

The driver uses Node.js 22 on the same host as a separate optimized Rust server. It submits individual autocommit inserts through the authenticated loopback console API, then checks the outbox. The second workload runs a real signed local receiver. Both use a fresh database for every independent trial and a single producer. No remote destination is contacted.

## Measurements

| Platform | Matching hooks | Receiver | Inserts / run | Commit p50 ms | Commit p99 ms | Rows/s | WAL bytes / row | Signed HTTP/s |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Windows](webhooks-windows.jsonl) | 0 | queued | 100 | 3.55 | 4.62 | 275.18 | 435.00 | — |
| [Windows](webhooks-windows.jsonl) | 1 | queued | 100 | 3.80 | 5.83 | 249.49 | 809.00 | — |
| [Windows](webhooks-windows.jsonl) | 10 | queued | 100 | 3.68 | 4.90 | 267.53 | 4130.00 | — |
| [Windows](webhooks-windows.jsonl) | 100 | queued | 10 | 5.93 | 7.00 | 165.05 | 37520.00 | — |
| [Windows](webhooks-windows.jsonl) | 1000 | queued | 5 | 28.35 | 31.45 | 34.55 | 375222.00 | — |
| [Windows](webhooks-windows.jsonl) | 1 | loopback | 100 | 5.51 | 9.62 | 176.95 | 1402.63 | 162.46 |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 0 | queued | 100 | 6.49 | 7.78 | 152.96 | 435.00 | — |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 1 | queued | 100 | 6.28 | 10.73 | 153.32 | 809.00 | — |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 10 | queued | 100 | 6.72 | 8.23 | 146.45 | 4130.00 | — |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 100 | queued | 10 | 8.87 | 9.85 | 110.39 | 37520.00 | — |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 1000 | queued | 5 | 31.02 | 34.35 | 32.13 | 375222.00 | — |
| [Ubuntu WSL](webhooks-wsl.jsonl) | 1 | loopback | 100 | 11.02 | 14.02 | 92.49 | 1359.54 | 83.00 |

At 1,000 subscriptions a single insert added 375,222 bytes to the WAL, compared with 435 bytes without hooks. Each matching subscriber incurs separate durable routing and payload data. The next performance experiment should measure sharing immutable route definitions by revision while preserving the original destination and exact payload of each pending delivery.

Small differences at low counts fall within run-to-run variation. For example, Windows baseline p50 was 3.43, 18.46 and 3.55 ms. All three are included. Windows signed delivery throughput ranged from 91.40 to 174.45 requests/s and Ubuntu from 76.41 to 85.33. The median time to observe the last durable delivery acknowledgment was 626 ms on Windows and 1,226 ms on Ubuntu for 100 requests. The receiver only validates and acknowledges requests.

Each column reports the median of the per-run values from three release runs per system. Each platform's file holds 18 JSON lines, six per run. There were 2,490 measured inserts across the six runs, with 42,600 offline deliveries checked and 600 signed HTTP requests verified. Eight warmup inserts precede each workload. The two large hook counts have only ten and five observations per run, so p99 is the slowest insert in each. Treat those rows as a scaling check.

## Method

* Build with the console, network features and Cargo release profile using Rust 1.100.1, the system allocator and locked dependencies. The [development host](README.md) runs Windows x86-64 on local NTFS and Ubuntu 24.04 x86-64 on WSL ext4. The operating systems share hardware. Trials run sequentially after compilation and test traffic end, with Windows first. The interactive demos remained available. A development smoke pass during compilation was separate from this series.
* Each row has an integer primary key, the text state `paid` and a repeated 256-byte note. The only index is the primary key. Each hook tests equality on the state, selects the ID and renders one numeric field into a custom JSON body. Every hook matches every measured insert. There are no historical matches on registration.
* In the queued workload, one fresh store steps through 0, 1, 10, 100 and 1,000 subscriptions. The receiver is disabled. Prior deliveries remain in the queue, so catalog and queue size both increase. The driver validates the accumulated suspended counts at each step. Hook registration, status queries, seeding and initialization are outside the timed insert intervals. Counts include 100 rows per step through 10 hooks, 10 at 100 and 5 at 1,000. WAL growth is the measured log delta divided by committed inserts. It includes the row, events and immutable delivery bodies and routing metadata.
* The loopback workload uses a different fresh store with one hook and 100 inserts. The receiver checks the HMAC over the exact bytes, query-independent delivery ID and timestamp, verifies each projected key, rejects duplicates, and replies with 204. Signed HTTP/s is 100 divided by elapsed time from the first measured insert to the final verified request. The driver also waits for all 100 acknowledgments to be durable. The observed drain time includes polling every 20 ms. Log growth in this row includes any acknowledgments committed by the final stats read. It can vary with timing.
* Commit time starts before the local HTTP client sends an insert and ends after decoding its reply. It includes JSON serialization, transport, permission checks, predicate evaluation, projection, WAL persistence, publication and response parsing. Percentiles use nearest ranks. The separately running sender can contend with the writer. This trace does not measure isolated predicate CPU, physical write amplification, end-to-end remote HTTPS, receiver saturation, long-running overload or non-matching workloads. No peak throughput claim follows from these runs.

## Reproduce

From the repository root with the [UI dependencies installed](../README.md#build-and-package)

```sh
npm --prefix ui/management run build
cargo build --locked --release --features ui --bins
node benchmarks/webhooks.mjs target/release/pulsedb
```

Append `.exe` to the server path on Windows. Run the final command three times per system. The child uses an empty PATH, private synthetic credentials and ephemeral ports. The driver removes its disposable stores at the end. See [editor and policy](../docs/webhooks.md) for deployment boundaries.

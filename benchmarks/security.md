# Tenant enforcement and durable auditing

This benchmark measures the additional cost of applying tenant and column rules and recording reads in the write-ahead log. It uses the [same HTTP client](security.mjs) and a fresh directory for each run. Three configurations run on each platform.

1. The [previous release](https://github.com/helmutsreinis/S2G-Service-DB/commit/05bd58d47768d9256a46dd80be7412553870e89c) uses ordinary table grants and an explicit tenant filter in the count query.
2. The current build in plain mode has the same data, permissions and queries as the previous build.
3. The current build in tenant mode derives the tenant from the account, permits three readable columns and one writable column, and synchronously logs protected reads. The count relies on the server's tenant check.

## Results

Each cell shows the median of the three per-run measurements. For the timing columns the numbers are p50 / p95 in milliseconds, using nearest-rank percentiles. WAL growth is the median number of bytes appended during all requests including warm-up. See the [raw records](security.jsonl).

| System | Configuration | Point read ms | Indexed count ms | Update ms | WAL bytes |
| --- | --- | ---: | ---: | ---: | ---: |
| Windows | 05bd58d | 0.521 / 1.274 | 0.743 / 1.294 | 3.526 / 4.010 | 8783 |
| Windows | plain | 0.514 / 1.007 | 0.761 / 1.070 | 3.313 / 4.210 | 8783 |
| Windows | tenant | 3.288 / 3.922 | 3.582 / 4.124 | 3.315 / 3.795 | 51709 |
| Linux | 05bd58d | 0.724 / 1.898 | 0.925 / 1.561 | 7.364 / 8.124 | 8783 |
| Linux | plain | 0.685 / 1.480 | 0.806 / 1.271 | 7.052 / 7.944 | 8783 |
| Linux | tenant | 7.259 / 7.775 | 7.528 / 8.356 | 7.285 / 9.380 | 51709 |

All 18 trials recovered the expected state. Relative to the same build in plain mode, median point reads added 2.774 ms on Windows and 6.574 ms on Linux. Updates added 0.002 ms and 0.233 ms respectively. The protected workload appended 51,709 bytes per run, up from 8,783 bytes. That is 5.89 times as much log data for these 168 requests.

In tenant mode each read waits for a separate durable audit commit. Each update includes its audit summary in the existing write transaction. The cost of the read path is the main result here. The comparison combines authorization, label checks, audit serialization and synchronization. It cannot isolate the cost of each part. Differences between short runs in plain mode do not establish a general speedup. This serial workload measures client latency and excludes login, setup, initial access checks and restart from the timed intervals.

## Workload and checks

Each release server starts with 2,048 rows across four tenants and a secondary index on the tag column. A checkpoint precedes measurement. One authenticated application session issues serial requests over loopback HTTP. Each of three stages has eight warm-up requests and 48 timed requests. Elapsed time includes the JSON response. Correctness assertions run outside the measured interval.

- Retrieve the ID and value of one row by primary key.
- Count 16 rows belonging to the caller among 64 matching index entries.
- Update the same authorized row 56 times, with values from 1 through 56.

Each server reopens its directory and verifies the final value, the other tenant's unchanged row and the count. The protected trials also require a null foreign lookup, rejection of a hidden projection and a cross-tenant update, 56 committed update summaries, two denial records, 57 authorized count records and 568 visible change events with the expected tenant's keys. At no point does the benchmark send a webhook.

## Reproduction

The test host was an AMD Ryzen 5 3600 with six cores, twelve hardware threads and about 32 GiB of RAM. Windows x64 build 26300 used NTFS and Node 22.15.1. Ubuntu 24.04 x86-64 on WSL2 used ext4 and Node 22.22.2 on the same host. Rust 1.100.1 release builds used the system allocator, networking and the bundled UI. The platforms ran one at a time with warm OS caches. Each invocation below runs three trials. Use the previous executable in `previous` and append `.exe` to native binary paths on Windows.

```sh
npm --prefix ui/management ci --ignore-scripts --no-audit --no-fund
npm --prefix ui/management run build
cargo build --release --locked --workspace --features ui --bins
node benchmarks/security.mjs previous/pulsedb plain
node benchmarks/security.mjs target/release/pulsedb plain
node benchmarks/security.mjs target/release/pulsedb tenant
```

See the [security guide](../docs/security.md) for audit retention, revocation and trust boundaries. The [verification report](../docs/verification.md#security-checks) covers cross-version recovery and scoped access over TLS and MCP.

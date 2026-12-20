# Checkpoint recovery and row paging

## Windows x64, scheduled writes

The median time to reopen a 100,000-row store fell by 65.8%. With 10,000 rows and 4 KiB payloads it fell by 73.5%. The digest still covers the entire file. The loader decodes the JSON catalog and sparse page directory, then reads the rows touched by the continuation WAL. Point reads and scans pay for decoding the remaining rows later.

| Median of three trials | 100k × 256 B, prior | 100k × 256 B, paged | 10k × 4 KiB, prior | 10k × 4 KiB, paged |
| --- | ---: | ---: | ---: | ---: |
| Reopen after checkpoint, ms | 403 | 138 | 257 | 68 |
| Initial server startup from WAL, ms | 454 | 470 | 107 | 154 |
| Checkpoint round trip, ms | 370.35 | 404.39 | 371.23 | 406.93 |
| Cumulative checkpoint writer lock, ms | 3.85 | 3.82 | 3.71 | 5.26 |
| Scheduled write p99, ms | 21.70 | 19.18 | 26.15 | 23.80 |
| Sampled peak server working set, MiB | 117.02 | 128.29 | 61.65 | 62.04 |

[Prior release 2e2d08f](decode-before.jsonl) · [Paged release](decode-after.jsonl)

The first generation takes roughly 9–10% longer to create here. Each row now carries lengths and a version. The small-row file grew from about 39.1 to 40.1 MB. The small-row test pins the whole pre-checkpoint view while the new generation starts filling its cache. Peak sampled memory rose 9.6%. Starting from an uncheckpointed WAL gets more expensive, especially when recent row data exceeds the default 32 MiB budget and spills. Use the larger experiment below to evaluate constrained memory.

Two individual 4 KiB trials had large scheduled p99 outliers, 637.37 ms before and 651.11 ms after. Both are included. Three trials are insufficient to establish a tail latency improvement or identify a cause. All 14,400 scheduled operations across the 12 trials succeeded without conflicts. Each run checked durable frame counts, WAL growth including any duplicated continuation, pinned reader visibility, recovered events, integrity and possible last writers.

### Method

Use the release server with the console enabled and the matching sibling benchmark driver. Run each pair three times in order on fresh local synthetic stores, once per version. The same driver source ran against each matching server. Windows trials preceded a final change to iterate secondary-index matches lazily. Neither workload creates a secondary index. Both sets use default group, page and durability settings.

```powershell
$env:PULSE_BENCH_RSS="1"
.\target\release\pulsedb-bench.exe 100000 150 8 100 256 32 0 0 0 500 1 1
.\target\release\pulsedb-bench.exe 10000 150 8 100 4096 32 0 0 0 500 1 1
```

Eight TLS connections submit 150 updates each at a combined 500 requests/s. Another session begins a snapshot before writes start. A separate connection checkpoints halfway through. Scheduled latency starts at the planned dispatch time. The server process exits by forced termination before `Database::open` is timed in the driver. This `replay_ms` measurement includes file verification and WAL replay and excludes login and the subsequent full integrity scan. Startup includes process launch. Sampling covers the live child server during the scheduled workload. The RSS figures exclude the driver, recovery and OS file cache accounting. Filesystem caches were left in their natural state. See the [earlier checkpoint study](checkpoints.md) for additional methodology.

## Ubuntu 24.04 x86-64 under WSL

Build the [embedded benchmark](../examples/paged.rs) outside the limit. Run each trial in a new process. Reserve at least 2 GiB of free space on a private disk-backed temporary volume.

```sh
cargo build --release --locked --no-default-features --example paged
for n in 1 2 3
do
  (ulimit -v 131072 && target/release/examples/paged 49152)
done
```

The example writes 49,152 unique 8 KiB strings with a repeating key-specific hexadecimal pattern. These are inline fields below the 32 KiB blob threshold. It uses 128 inserts per transaction, 1,024 retained change events, a 4 MiB recent-row budget and a 2 MiB page cache. There are no secondary indexes, receipts or webhook deliveries. It reopens from WAL, checkpoints, checks scratch release, reopens from PC03 with zero row-page fetches before queries, checks 1,024 deterministic point reads, updates one row and deletes another while an older reader verifies both originals. An aggregate scan validates the sum and count. A read-only reopen checks the continuation, verifies integrity and compacts to a fresh destination. The copy must retain the update and deletion.

A separate scale check used the same limit and 131,072 rows. Reserve at least 4 GiB free for that run. Use `(ulimit -v 131072 && target/release/examples/paged 131072)`. The table shows medians of the three smaller trials and the single larger trial. Only runs that include compaction and verify the resulting copy are included.

| Metric | [49,152 rows](paged-linux.jsonl) | [131,072 rows](paged-linux-gib.jsonl) |
| --- | ---: | ---: |
| Checkpoint size, MiB | 386.95 | 1031.84 |
| Peak resident memory, MiB | 37.41 | 52.16 |
| Create, authenticate and ingest, ms | 7,781 | 23,001 |
| WAL-only reopen, ms | 1,361 | 3,939 |
| Checkpoint, ms | 2,360 | 13,734 |
| PC03 reopen, ms | 234 | 629 |
| 1,024 payload checks, ms | 32 | 31 |
| Aggregate scan, ms | 258 | 703 |
| Offline compaction, ms | 3,047 | 8,304 |
| Verified live rows | 49,151 | 131,071 |

The limit was 134,217,728 bytes of virtual address space per process, verified through `/proc/self/limits`. Linux reported peak RSS through `VmHWM` in `/proc/self/status`. This demonstrates that the row data can exceed process memory on this workload. The host had additional memory for its filesystem cache. No physical RAM exhaustion or cold-cache condition was simulated. Separate stages reuse the process, so the high-water mark covers ingestion, WAL replay, checkpoint, queries and compaction together. The point-read timer includes building requests and checking the returned strings. The compaction timer includes integrity scans and reopening the new copy. The WAL and scratch files can temporarily coexist with a full generation.

The next limiting factor is metadata. Repeat with high-cardinality secondary indexes, a growing write set and longer retained change history. Compare the cost of paging those structures with the cost of recursively decoding them on every open. Investigate the slower WAL-only restart and checkpoint path before raising defaults.

## Wide rows in the console

On Windows x64, build with the console assets and run the Chrome smoke test from the project root.

```powershell
npm.cmd run build --prefix ui/management
cargo build --locked --release --features ui --bin pulsedb
node ui/management/paging-smoke.mjs target/release/pulsedb.exe
```

The test creates 12,000 synthetic rows with 3,000 ASCII body characters each, checkpoints the store and reads over loopback HTTP. The unpaged SELECT of 10,000 rows exceeds the default 16 MiB result ceiling. A single release run measured the following.

| Measurement | Result |
|---|---:|
| First 250 rows | 10.0 ms |
| All 10,000 distinct rows in 40 pages | 400.8 ms |
| Largest encoded page with a 1 MiB budget | 760,699 bytes |
| Full NDJSON export | 36,493,780 bytes |
| Export of 12,000 rows including a concurrent insert and client parsing | 234.0 ms |

A second run during workspace testing took 14.0 ms for the first page, 634.7 ms for all 40 pages and 327.8 ms for the export. Peak page size and export bytes were unchanged. Timings include HTTP and decoding, exclude browser rendering and file writes, and represent warm local runs.

The export excludes the late insert. The separate browser checks cover the DOM row bound, scrolling, previous and next navigation and cancellation with a simulated file writer. A later export through Chromium's private file writer included all 12,001 rows. The test read the file back and counted its lines.

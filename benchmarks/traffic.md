# Ordered webhook traffic and TCP reuse

All 128 signed requests used one TCP connection in each keep-alive trial. Forcing the receiver to close the connection after every response used 128 sockets. With keep-alive the median receiver interval was 15.6% shorter on Windows and 1.5% shorter on Linux under WSL. The Linux timing ranges overlap. The clearest result here is the reduction in socket creation.

## Measurements

Medians of three runs per mode on 19 December 2026. Both systems used the same Ryzen 5 3600 development machine, 32 GiB of RAM, optimized Rust 1.100.1 builds and Node.js 22. The Windows and Ubuntu 24.04 WSL timing trials ran consecutively after the main test suites. See the [Windows observations](traffic-windows.jsonl) and [WSL observations](traffic-wsl.jsonl).

| Receiver behavior | Signed events per run | TCP connections per run | Windows elapsed | WSL elapsed | Windows intervals/s | WSL intervals/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Force close | 128 | 128 | 534.00 ms | 868.06 ms | 237.83 | 146.30 |
| Keep alive | 128 | 1 | 450.44 ms | 855.37 ms | 281.94 | 148.47 |
| Keep alive, 20 requests/s, burst 1 | 21 | 1 | 1,320.97 ms | 1,364.30 ms | 15.14 | 14.66 |

The [driver](traffic.mjs) creates a new store for every observation. Four workers, four per-host slots and four per-hook slots are available. Hook ordering serializes ordinary requests. The driver enqueues a single transaction with the receiver offline and reopens the store with a signed HTTP/1.1 receiver on loopback. Each event travels alone. The receiver checks the HMAC over the exact bytes, first attempt, unique ID and ascending expected payload. It counts server TCP connection events separately. Both 128-event modes built one client and reported 127 cache hits. Client hits alone cannot establish socket reuse.

Elapsed time runs from the first request arriving at the receiver until it finishes issuing the last 204 response. Intervals per second divide the number of gaps between events by elapsed seconds. The window excludes initial startup and final local acknowledgment, and includes intermediate durable commits. Every run waits for zero pending and verifies the retained count. The first two modes use a 1,000/s budget and burst 16. The low-rate case spans 20 gaps and must take at least 950 ms with a 50 ms tolerance. The 20 ms dispatch poll, per-event commits and scheduling can leave capacity unused. A configured rate is a ceiling with burst allowance. The experiment excludes public DNS, remote TLS, WAN latency, external receiver work and third-party credentials.

## Admission and recovery

Every run sets the pending cap to the event count, attempts one extra insert, requires `OUTBOX_FULL` and verifies the original row count. The 128 pending deliveries reserved 442,532 logical bytes. After success the same 128 retained records charged 86,180–86,182 bytes. The 21-event trials moved from 72,577 to 14,113 bytes. These measurements cover the live outbox accounting used in [Delivery limits](../docs/webhooks.md#destination-traffic-and-queue-storage). History, WAL and physical storage management are described in [operations](../docs/operations.md#webhook-capacity).

The [separate restart check](traffic-restart.jsonl) verified 35,000 events in 70 signed batches of 500 on each platform. It paused after 35 requests, restarted and drained the remainder with zero pending. This check ran alongside other verification work and is included for correctness. The [flow test](../tests/webhook-flow.mjs) covers a stalled key, two hooks sharing a rate, a single recovery probe, atomic rollback, retention and byte quotas for tests and replays. The [crash test](../tests/webhook-recovery.mjs) covers receiver deduplication and ordered retry after a lost acknowledgment.

## Reproduction

Build the release server with the console, then run these commands from the repository root. Append `.exe` to the server path on Windows. The driver uses temporary stores, synthetic credentials and local receivers.

```sh
node benchmarks/traffic.mjs target/release/pulsedb
node benchmarks/workers.mjs target/release/pulsedb restart
node tests/webhook-flow.mjs target/release/pulsedb
node tests/webhook-recovery.mjs target/release/pulsedb
```

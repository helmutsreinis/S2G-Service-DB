# Parallel delivery and batch recovery

[Driver](workers.mjs) · [Windows observations](workers-windows.jsonl) · [Ubuntu WSL observations](workers-wsl.jsonl) · [Receiver failure test](../tests/webhook-recovery.mjs)

## Delayed receiver

Preload 203 events in a fresh store, then start a separate optimized Rust server with the real dispatcher and a local HMAC receiver. The receiver waits 15 ms per request after validation. The hook allows four outstanding requests. Three trials rotate configuration order on each platform. Values are medians. Peak is measured at the receiver. The server counters also include worker time for local commits.

| Platform | Workers | Per host | Batch size | Requests | Peak | Enqueue ms | Receiver ms | Events/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 1 | 4 | Off | 203 | 1 | 10.47 | 6418.19 | 31.63 |
| Windows | 4 | 2 | Off | 203 | 2 | 11.29 | 3252.13 | 62.42 |
| Windows | 4 | 4 | Off | 203 | 4 | 11.70 | 1623.77 | 125.02 |
| Windows | 4 | 4 | 25 | 9 | 4 | 12.22 | 88.75 | 2287.41 |
| Ubuntu WSL | 1 | 4 | Off | 203 | 1 | 15.99 | 5305.55 | 38.26 |
| Ubuntu WSL | 4 | 2 | Off | 203 | 2 | 15.83 | 2640.83 | 76.87 |
| Ubuntu WSL | 4 | 4 | Off | 203 | 4 | 15.50 | 1328.48 | 152.81 |
| Ubuntu WSL | 4 | 4 | 25 | 9 | 2 | 17.70 | 154.14 | 1316.98 |

With single-event requests and four slots per host, four workers delivered 3.95× the throughput of one worker on Windows and 3.99× on Ubuntu WSL. At four workers and four slots per host, batches of 25 raised event throughput by another 18.30× and 8.62× respectively. Each batched run sent eight full requests and one partial request with three events. The encoded size bound was 1 MiB and the flush threshold was 100 ms. A preloaded queue can already be old enough to flush when delivery starts.

## Midpoint restart

One separate run on each platform uses a 500-event limit, 1 MiB per body, 60-second flush threshold and one in-flight request on the hook to establish an exact restart boundary. There is no artificial receiver delay. The receiver pauses the hook during request 35. After the server commits all 17,500 acknowledgments, the driver stops the child process, reopens the store, verifies exactly 17,500 pending records and resumes delivery. All 70 requests must contain exactly 500 events. Every row key, delivery ID and event ID must occur once, and the final delivered count must agree with the receiver. The driver also verifies signatures, unique batch IDs and attempt numbers.

| Platform | Enqueue ms | Receiver ms | WAL bytes at enqueue | Requests | Verified events | Pending |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 1648.15 | 4795.17 | 21554506 | 70 | 35000 | 0 |
| Ubuntu WSL | 2205.43 | 4838.18 | 21554506 | 70 | 35000 | 0 |

This run checks recovery between completed requests. The [lost acknowledgment case](../tests/webhook-recovery.mjs) separately exercises an interrupted in-flight partial batch, later arrivals and a 503 retry. Duplicates are possible after a crash. See the [receiver contract](../docs/webhooks.md#parallel-delivery-and-batching).

## Method and limitations

* Node.js 22 drives the authenticated loopback console API, inserts groups of up to 500 records with the dispatcher offline, and starts the server again with a signed local fixture. Each insert uses a durable transaction. The recorded enqueue interval covers the HTTP writes including the client and server, with no network delivery. WAL growth is measured before starting the sender.
* Receiver time starts when the first request reaches Node and ends just before it returns the last 204. For the restart case it sums the two receiver windows, including the pause command. It excludes process startup, offline time, the initial wait for work and final local acknowledgment. The driver verifies the durable completion separately. Events/s uses only this receiver interval.
* The platforms share one development machine. These measurements reflect loopback HTTP, HMAC, local storage, OS timers and a synthetic receiver. They do not predict Internet, OAuth or mTLS throughput. A server with a live writer can have additional contention. See [earlier fan-out trials](webhooks.md) for a separate experiment.

## Reproduce

From the repository root, build the release server with the UI enabled. On Windows append `.exe` to the server path. For a release archive run the scripts from the extracted directory with the path to its server executable.

```sh
node benchmarks/workers.mjs target/release/pulsedb
node tests/webhook-recovery.mjs target/release/pulsedb
```

Append `timing` or `restart` to the first command to isolate one workload. Each trial creates a temporary store, uses random test credentials and ports, and removes only its own temporary directory.

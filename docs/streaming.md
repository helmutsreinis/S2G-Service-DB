# Snapshot streaming and native pooling

Use streaming when a single result would exceed the normal SELECT row or byte limits. Each request pulls one page. The client decides when to ask for the next one. No background task fills another page while the consumer is busy.

## Rust

The async TLS pool uses one principal and a trusted server certificate. Use fully qualified names. The following example accepts a configured pool.

```rust
use pulsedb::{Result, net::Pool};
use serde_json::json;

async fn count_active(pool: &Pool) -> Result<usize> {
    let mut stream = pool.stream(
        "select id from demo.events where status=@state",
        json!({"state":"active"}),
        512,
    ).await?;
    let mut count = 0;
    while let Some(rows) = stream.next_page().await? {
        count += rows.len();
    }
    Ok(count)
}
```

Construct the pool with `Pool::new(address, certificate_der, user, password, size)?`. Connections open lazily. Choose 1–32 connections. At most 128 additional callers wait for a permit with a 30-second acquisition deadline. The pool keeps credentials to establish new connections. Protect its process and never put credentials in SQL.

- `pool.sql(sql, params)` accepts one stateless SELECT, EXPLAIN SELECT or DML command. Use a dedicated Client for session control, prepared handles or administrative commands.
- A stream leases one connection until exhaustion. The first page request executes the SELECT. Call `stream.finish().await?` to stop early and recycle the session. Dropping early, cancelling an in-flight page or receiving an error discards the connection.
- Idle sessions older than four minutes or sessions opened at least 55 minutes ago are replaced on checkout. A server restart can still invalidate a socket. The pool does not replay a failed request. Reconcile uncertain mutations before retrying.

## Node.js

Use the transaction handle to keep the stream on a single connection.

```js
await pool.transaction(async (tx) => {
  for await (const page of tx.pages(
    "select id from demo.events where status=@state",
    { state: "active" },
    512,
  )) {
    await processPage(page);
  }
});
```

Finish consuming pages inside the callback. Keep parameters unchanged throughout. A normal loop break ends the iterator. Return from the callback promptly to release the snapshot. Do not mix pending calls on the same connection.

## Native protocol

Send `{"op":"begin"}`, then send the following command on the same authenticated session.

```json
{"op":"stream_page","sql":"select id from demo.events where status=@state","params":{"state":"active"},"page":{"size":512}}
```

Process `rows`. If `next` is non-null, copy it verbatim to `page.cursor` on the next request. Keep the same query and bindings. The cursor includes the table, schema epoch, snapshot sequence, query digest, resume key and consumed count. It is a continuation position, never a permission grant. End the transaction with rollback when done. On session loss restart the scan and account for any previously consumed rows.

- A page contains up to 1–1,000 requested rows and at most 3 MiB of serialized row data, subject to the configured result budget. A single oversized row fails. Select fewer fields. Without LIMIT the scan runs to exhaustion. An explicit LIMIT applies across all pages.
- Each pull requires access to the outer primary key and a transaction with no staged writes. Simple scans seek in storage order, which can differ from numeric order.
- Small-directory indexed ordering resumes by primary key within the corresponding posting list. Other ordered and grouped pulls reuse one in-memory or temporary result per pinned transaction. The first page may require the entire input scan. Later pages read the same result until exhaustion. Rollback, cancellation or transaction disposal releases retained files. Interleaving a second materialized query or replaying an older cursor can require rebuilding the first result and skipping rows. Multi-table plans and partitioned joins retain a materialized result for pulls, including unordered results. Other unordered two-table joins rescan and skip earlier matches.
- ORDER BY accepts multiple projected scalar fields and can follow GROUP BY. Use one non-null type per sort field. See [limits and plans](optimizer.md#ordering-and-grouping) and [measurements](../benchmarks/external.md).
- Other sessions can commit between pages. Their new rows remain outside the pinned snapshot. Each page rechecks authorization. A schema change or revoked access can end a scan. Long streams pin data and can delay reclamation. Native connections have a five-minute idle timeout.
- The existing console paging API and ordinary SQL limits are unchanged.

## Independent parallel reads

Rust callers can open a dedicated `pulsedb::net::ReadChannel::connect(address, certificate_der, user, password).await?` and call `run` with a vector of 1–8 fully qualified native select, get, get_many or describe commands. Each command runs with independent access checks and its own snapshot. Responses arrive in completion order and the driver returns ok/error envelopes in input order. For shared snapshot semantics use read_batch or a transaction. Drop a channel after a timeout or interrupted request.

The version 1 TLS login must request and receive mode `reads-lz4-v1`. Each request frame carries a reads array. Each response carries a zero-based request index. Successful replies of at least 1 KiB may use LZ4 block compression when it saves space. The high bit of the big-endian length flags a compressed payload and the next four bytes hold its uncompressed size. Both lengths are capped at 4 MiB. Login, errors and ordinary clients keep their original framing. Compression reveals information about response sizes. Use ordinary clients for sensitive workloads. This mode handles one batch at a time.

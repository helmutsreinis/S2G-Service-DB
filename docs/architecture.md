# How PulseDB stores and serves data

## Components

```mermaid
flowchart TD
    CLI[CLI or Rust client] -->|TLS| N[Native protocol]
    UI[Bundled React console] --> H[Axum on loopback]
    Agent[MCP client] -->|Streamable HTTP| H
    Agent -->|Standalone stdio| M[rmcp tool handler]
    H --> M
    H --> S[Authorized session]
    N --> S
    M --> S
    Embedded[Rust application] --> S
    S --> T[Snapshot and private changes]
    T --> Q[Query and relationship indexes]
    T --> E[Net events and delivery records]
    E --> W[Ordered commit and sync]
    W --> L[(Active WAL)]
    W --> R[Published snapshot]
    R --> I[Sparse page directory]
    I --> B[(Immutable row pages)]
    Q --> C[Point lookup cache]
    B --> C
    R --> V[Recent versions and tombstones]
    V --> X[(Temporary spill files)]
    R --> D[Local delivery worker]
    D -->|Signed POST| F[Opt-in test receiver]
```

All entry points use the same Rust engine. The embedded crate works without networking. The server moves blocking authentication and session work off the asynchronous socket executor. The CLI and the server use the same versioned command envelope. The HTTP console and the MCP adapters translate input into session operations. A database directory is owned by a single process, including offline tools and standalone stdio.

## Files and compatibility

| File | Purpose |
| --- | --- |
| `pulse.wal` | Always locked while in use. Initial log until a checkpoint is published. |
| `gen-<sequence>-<nonce>.seg` | Immutable PC03 row pages followed by the JSON catalog and sparse directory. Earlier PC01 and PC02 snapshots use a single JSON object. |
| `gen-<sequence>-<nonce>.wal` | Continuation log starting at the checkpoint sequence plus one. |
| `gen-<sequence>.active` | Manifest containing PC01, PC02 or PC03, generation prefix and snapshot SHA-256. Highest published sequence wins. |
| 64 hex digits | Serialized JSON field value addressed by SHA-256. Read with hash verification. |
| `tail-*.bin` | Preserved incomplete final frame before normal startup truncates that tail. |
| `server.der` | Public TLS certificate regenerated on every server start. Its key lives in memory. |

**Format 1** starts with eight bytes, ASCII PULSE01 and a zero byte. Each transaction has the following layout. All frame integers are little endian.

| Bytes | Meaning |
| --- | --- |
| 0–3 | TX01 marker |
| 4–7 | Unsigned body length up to 16 MiB |
| 8–15 | Monotonically increasing 64-bit commit sequence |
| 16–19 | CRC32 of the preceding 16 bytes |
| 20 through body end | JSON array of typed changes, including committed events and outbox work |
| Last eight | Body CRC32 followed by DONE |

The reader supports PC01 and PC02. New checkpoints, backups and compacted copies use PC03. Older binaries reject PC03. Retain the previous store or a verified backup made by the previous binary if you need to downgrade. Repeating a checkpoint at the same sequence leaves an existing generation unchanged. The WAL frame layout stays unchanged.

The loader checks the magic, lengths, contiguous sequence, checksums and footer. Unknown magic and invalid complete frames fail closed. An incomplete final frame causes read-only inspection to fail. Writable startup saves a copy of the tail and returns to the last complete frame. Corrupt manifests or segments cause an error. There is no automatic fallback to an older generation which might omit acknowledged commits. Incompatible layouts require a new version and explicit migration. No migration utility or long-term compatibility guarantee exists yet.

## Writes and recovery

1. Validate names, types, permissions, foreign keys and limits. Copy modified state privately. Index changes are derived from row changes. Unchanged columns are omitted from update frames.
2. Store large fields separately before the referencing frame. Strings over 32 KiB and containers with serialized sizes over 32 KiB use immutable blobs. Binary input is base64. A nested JSON patch rewrites the changed top-level field. Repeated content can share a blob. Rollbacks can leave unreferenced blobs.
3. Derive one net event for each changed primary key per transaction. Evaluate active INSERT hooks against the final row. Write eligible projections and delivery metadata with the same commit.
4. Serialize writers. The oldest waiting caller leads one group. Other callers wait on individual completion channels. The coordinator passes leadership to the next queued caller after it finishes. By default a group takes up to 32 requests with a 4 MiB target and no deliberate wait. A frame crossing the target is deferred and revalidated, except that a single larger transaction can occupy a group by itself. Each accepted operation observes earlier candidates. Each transaction retains its own frame. A reusable group buffer serializes directly after the header and restores its previous boundary on error. Buffers above 1 MiB are released after a group.
5. Append and call `sync_all` before publishing a new immutable state and replying. On write or sync failure, treat outcomes as unknown and reopen the directory before retrying. A complete unacknowledged frame may be recovered after a crash. A batch can recover a prefix of its transactions.
6. A checkpoint captures a sequence, an immutable state and its exact WAL end under the commit lock. It sends row pages followed by a buffered catalog to a SHA-256 writer and syncs the segment outside that lock. A separate gate admits one online checkpoint per store. A competing request receives a busy error.
7. Commits continue on the original WAL. The checkpoint reads committed bytes beyond the captured end in chunks of at most 128 KiB. Each read holds the log lock and restores the append position before unlocking. This works with Windows exclusive file locks. Each chunk is written to a new continuation log after unlocking. The copy may straddle a frame, but the checkpoint cannot publish until the entire committed range is present. If copying falls more than 512 MiB beyond the captured offset the attempt stops and the old generation remains authoritative.
8. Sync the continuation and reacquire the writer lock. If more than one chunk arrived during the sync, catch up again. Otherwise reauthorize the administrator, copy and sync the final tail, publish the manifest without replacing an earlier generation and switch to the new log. The snapshot sequence can be behind the published sequence. The log continues numbering from the latest committed transaction. The new WAL includes the intervening frames, so physical byte growth across all log files can exceed the sum of unique frame sizes.
9. Errors before publication leave the active log in place. A failure to restore its cursor stops writes. The checkpoint cleans up newly staged files on ordinary errors before publication. Once manifest publication starts, failures halt writes and recovery chooses the active generation. A process kill can leave unused files. Older generations are retained. The loader streams the segment, checks its hash, format and sequence before making state available, then replays its continuation. A backup into a fresh directory can omit historical generations and unreachable blobs.

Integrity inspection checks each expected index membership and compares the total against all stored memberships. It also checks primary keys, foreign keys and referenced payload hashes.

Directory syncing is implemented on Unix. Windows uses file flushes. Tests exercise process termination and file damage. They do not prove safety against actual power loss, storage controllers that ignore flushes, missing directory entries or malicious file edits. Hashes detect corruption and do not authenticate the owner. Use private local storage.

## Storage decisions

| Change | Reason | Cost |
| --- | --- | --- |
| PC02 added durable cursors and event retention | Clients can resume after a restart | An explicit retention policy can expire slow consumers |
| PC03 keeps row pages outside the catalog | Recovery can defer decoding individual rows | Older servers reject new manifests and an uncached read must fetch a page |
| Keep the full segment SHA-256 and add per-page CRC32 | Detect file damage at startup and again on page reads | Every open reads the entire file |
| Use temporary storage for recent values and compare committed row sequences | Bound retained body bytes while preserving snapshot and conflict semantics | Long readers can keep scratch files live. The WAL remains necessary for recovery |

## PC03 row pages

A PC03 segment starts at byte zero with table data in sorted table-name order. A table has zero or more pages ordered by the UTF-8 bytes of the primary key's JSON representation. The directory stores a 64-bit offset, 32-bit length, 32-bit row count, inclusive high key and CRC32 per page. These are JSON fields in the footer. A page closes when it reaches 64 KiB or the table ends. The last row may extend past the target. Each frame has the following layout.

| Byte range | Encoding |
| --- | --- |
| 0–1 | Little-endian unsigned key length K, 1 to 1,024 |
| 2–5 | Little-endian unsigned body length N, 2 to 33,554,432 |
| 6–13 | Little-endian unsigned 64-bit sequence of the row's last write |
| 14 through 13 + K | UTF-8 primary key, including JSON quotes for string keys |
| 14 + K through 13 + K + N | UTF-8 JSON object with sorted field names |

For key 7 at sequence 5, the body `{"id":7}` occupies eight bytes. The entire frame is `01 00 08 00 00 00 05 00 00 00 00 00 00 00 37 7b 22 69 64 22 3a 37 7d`. The [byte fixture](../src/pages.rs) checks encoding, version bounds, key order, invalid lengths and UTF-8. These bodies still encode null, numbers, strings and blob references as JSON. There is no typed column layout or null bitmap.

The data region ends with a JSON array containing the catalog and page directory. An unsigned 64-bit little-endian catalog length and the four bytes `PC03` terminate the segment. Only this JSON region has the 256 MiB limit. The limit includes indexes, retained events, cursors, receipts, pending deliveries, accounts, plans and audit entries. The manifest SHA-256 covers every byte including the trailer.

Opening validates the entire digest with a 128 KiB buffer. On-disk verification therefore scales with segment size. The loader decodes the catalog from a bounded slice up to 32 MiB and uses a buffered reader above that threshold. It rejects bad offsets, gaps, count bounds, invalid high keys and trailing data. A point read searches the directory, checks a page's CRC and frame bounds on a miss, then binary-searches the validated offsets and decodes the requested row. Scans bypass the cache, validate the underlying pages again and merge them with ordered recent changes. Inserts and updates supersede old frames, and tombstones hide deleted keys. A new checkpoint discards obsolete entries and can copy verified row bodies without decoding them again.

Each database has a shared least-recently-used cache keyed by file identity and byte offset. The cache charges the encoded page and its row offset array. A page too large for the cache can still be read. The recent-row budget charges encoded body lengths once per retained version. On overflow, new bodies go to CRC-protected temporary files that roll over at 16 MiB. The last reference releases each file. Only the WAL and published generations are authoritative during recovery. Opening even a read-only database may need temporary space to replay changes. A full temporary volume or a checksum error surfaces as a storage error.

Checkpoints compare the persistent maps at the cut and during catch-up. They copy only later overlay entries to the new view and use the latest indexes and metadata. Under the writer lock they include final changes and install the durable generation before swapping the view. Readers keep the old file alive. Row version comparisons use the stored sequence, so cache eviction and checkpoint rewrites preserve identity. Rewriting a value and then restoring it in another transaction still causes a conflict.

The two byte budgets exclude allocator overhead, concurrently active reads, large rows and blobs being decoded, transaction buffers, query results, the catalog, index structures, recent keys and historical metadata. See [operating limits](operations.md#row-memory-and-temporary-space) and the [address-space experiment](../benchmarks/paging.md).

## Isolation and access

| Operation | Visibility and conflicts |
| --- | --- |
| Autocommit read | One published snapshot with current permissions. |
| Explicit transaction | BEGIN captures a snapshot. Later reads see private writes. Other sessions cannot see them before commit. |
| Concurrent autocommit mutation | Revalidated in queue order against preceding accepted changes. |
| Explicit updates on existing rows | After an intervening commit, reapply patches under the log lock only if every target still has its original row identity and the accounts have not changed. Recompute the net events at the new sequence. The transaction keeps its original read snapshot until commit. |
| Other explicit writes and catalog changes | Inserting, deleting, changing a primary, unique or foreign key, or modifying metadata retains the whole-database sequence check. A conflict requires retrying the entire transaction. |
| Disconnect or rollback | Private state is discarded. On any statement failure issue ROLLBACK and start over. An execution error can abort the transaction. |
| Unknown client outcome | Reconnect and verify. Use a stable operation ID on a structured single mutation when retrying. |

Resident rows use sorted, exactly sized arrays of shared cells. A field update reuses untouched cells across row versions. A retained change uses a typed record with its event ID, key, operation, sequence and table. Both formats serialize with the original field names. Row keys, secondary index buckets, reverse memberships and historical records use structurally shared collections. Updating one row copies changed tree paths. Indexes on unaffected columns are skipped. Catalog entries, secondary indexes and recent primary keys remain memory-resident. Long readers can pin old versions and temporary files. Distributed consensus and replication remain open. An optional limit bounds retained change events. Receipts, audit entries, deliveries and old generations still need retention policies.

Explicit transactions count encoded changes as they are staged, including array delimiters. Exceeding the 16 MiB WAL body limit aborts the transaction before another change is applied. Event and outbox creation can also push a commit over the limit. The limit measures serialized change bytes. Index entries, old versions, requests and referenced payload files have separate costs.

The snapshot registry holds weak handles to explicit transactions and in-flight checkpoints. Its oldest sequence is a diagnostic for long-lived readers. Autocommit requests and backups can still have short-term references. Durable manifests, retained changes, pending deliveries and shared payloads have separate lifetimes. No storage is reclaimed on the strength of the registry alone.

The engine does not detect every read/write dependency. Transactions making decisions from the same snapshot and updating different rows can exhibit write skew. Cross-row invariants need explicit constraints. A stale patch cannot overwrite a row that was updated and then restored, because its last-write sequence changed. The rebase path relies on immutable table definitions. Adding schema alterations will require catalog version checks.

The bootstrap administrator can manage users, policies, plans and delivery rules. Other identities start with no grants. Direct and nested role grants are combined across database and object scopes. Any applicable DENY masks corresponding rights. Roles cannot log in. Cycles are rejected. Password changes and account disabling invalidate existing sessions. Changed grants are checked on subsequent requests and can invalidate an open transaction. Sessions expire after an hour. Password verifiers use salted Argon2id. Audit capture is partial.

A foreign key points to a single compatible primary key. Reverse indexes drive a breadth-first traversal with a visited set. CASCADE adds dependent rows, RESTRICT blocks a surviving reference and SET NULL requires a nullable field and update access. Surviving references are checked after computing the full deletion set. Denial or a budget violation aborts the operation. Ordinary deletes require read and delete rights on every affected table. A tree is limited to 100 rows by default. A delete defaults to 50,000 rows with a hard maximum of 100,000 and a 500,000 pending-edge guard.

AI identities cannot directly delete records. An authorized requester submits a five-minute plan. A different administrator must approve it outside MCP. Execution rechecks requester, expiration, schema, current rights and content hashes of the affected records, and consumes the plan in the same commit. A changed footprint invalidates approval. This binds the current content, without tracking intervening changes that returned it to the same value.

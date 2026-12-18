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
    R --> D[Local delivery worker]
    D -->|Signed POST| F[Opt-in test receiver]
```

All entry points use the same Rust engine. The embedded crate works without networking. The server moves blocking authentication and session work off the asynchronous socket executor. The CLI and the server use the same versioned command envelope. The HTTP console and the MCP adapters translate input into session operations. A database directory is owned by a single process, including offline tools and standalone stdio.

## Files and compatibility

| File | Purpose |
| --- | --- |
| `pulse.wal` | Always locked while in use. Initial log until a checkpoint is published. |
| `gen-<sequence>-<nonce>.seg` | Immutable JSON snapshot of the catalog, users, rows, indexes, operations, approval state, changes and delivery queue. Limit 256 MiB. |
| `gen-<sequence>-<nonce>.wal` | Continuation log starting at the checkpoint sequence plus one. |
| `gen-<sequence>.active` | Manifest containing PC01 or PC02, generation prefix and snapshot SHA-256. Highest published sequence wins. |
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

PC01 remains available for stores using the original operations. Persisting a consumer position or configuring event retention opts the directory into new WAL change types and PC02 checkpoints. Earlier binaries reject the new change types and manifests. Take a verified backup before enabling these features. Downgrade by restoring that pre-upgrade backup to a different directory. The frame layout stays unchanged.

The loader checks the magic, lengths, contiguous sequence, checksums and footer. Unknown magic and invalid complete frames fail closed. An incomplete final frame causes read-only inspection to fail. Writable startup saves a copy of the tail and returns to the last complete frame. Corrupt manifests or segments cause an error. There is no automatic fallback to an older generation which might omit acknowledged commits. Incompatible layouts require a new version and explicit migration. No migration utility or long-term compatibility guarantee exists yet.

## Writes and recovery

1. Validate names, types, permissions, foreign keys and limits. Copy modified state privately. Index changes are derived from row changes. Unchanged columns are omitted from update frames.
2. Store large fields separately before the referencing frame. Strings over 32 KiB and containers with serialized sizes over 32 KiB use immutable blobs. Binary input is base64. A nested JSON patch rewrites the changed top-level field. Repeated content can share a blob. Rollbacks can leave unreferenced blobs.
3. Derive one net event for each changed primary key per transaction. Evaluate active INSERT hooks against the final row. Write eligible projections and delivery metadata with the same commit.
4. Serialize writers. The oldest waiting caller leads one group. Other callers wait on individual completion channels. The coordinator passes leadership to the next queued caller after it finishes. By default a group takes up to 32 requests with a 4 MiB target and no deliberate wait. A frame crossing the target is deferred and revalidated, except that a single larger transaction can occupy a group by itself. Each accepted operation observes earlier candidates. Each transaction retains its own frame. A reusable group buffer serializes directly after the header and restores its previous boundary on error. Buffers above 1 MiB are released after a group.
5. Append and call `sync_all` before publishing a new immutable state and replying. On write or sync failure, treat outcomes as unknown and reopen the directory before retrying. A complete unacknowledged frame may be recovered after a crash. A batch can recover a prefix of its transactions.
6. A checkpoint holds the commit lock, syncs a new segment and log, then publishes a manifest without replacing earlier generations. The loader verifies and restores the snapshot before replaying its continuation. Old files are retained indefinitely. A backup into a new directory can omit historical generations and unreachable blobs.

Directory syncing is implemented on Unix. Windows uses file flushes. Tests exercise process termination and file damage. They do not prove safety against actual power loss, storage controllers that ignore flushes, missing directory entries or malicious file edits. Hashes detect corruption and do not authenticate the owner. Use private local storage.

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

Row keys, secondary index buckets, reverse memberships and historical records use structurally shared collections. Updating one row copies changed tree paths. Indexes on unaffected columns are skipped. The catalog and row metadata remain memory-resident. Snapshot sharing reduces copying but a long reader can pin old values. There is no bounded buffer pool, distributed consensus or replication. An optional limit bounds retained change events. Receipts, audit entries, deliveries and old generations still need retention policies.

The engine does not detect every read/write dependency. Transactions making decisions from the same snapshot and updating different rows can exhibit write skew. Cross-row invariants need explicit constraints. A stale patch cannot overwrite a row that was updated and then restored, because its shared identity changed. The rebase path relies on immutable table definitions. Adding schema alterations will require catalog version checks.

The bootstrap administrator can manage users, policies, plans and delivery rules. Other identities start with no grants. Direct and nested role grants are combined across database and object scopes. Any applicable DENY masks corresponding rights. Roles cannot log in. Cycles are rejected. Password changes and account disabling invalidate existing sessions. Changed grants are checked on subsequent requests and can invalidate an open transaction. Sessions expire after an hour. Password verifiers use salted Argon2id. Audit capture is partial.

A foreign key points to a single compatible primary key. Reverse indexes drive a breadth-first traversal with a visited set. CASCADE adds dependent rows, RESTRICT blocks a surviving reference and SET NULL requires a nullable field and update access. Surviving references are checked after computing the full deletion set. Denial or a budget violation aborts the operation. Ordinary deletes require read and delete rights on every affected table. A tree is limited to 100 rows by default. A delete defaults to 50,000 rows with a hard maximum of 100,000 and a 500,000 pending-edge guard.

AI identities cannot directly delete records. An authorized requester submits a five-minute plan. A different administrator must approve it outside MCP. Execution rechecks requester, expiration, schema, current rights and content hashes of the affected records, and consumes the plan in the same commit. A changed footprint invalidates approval. This binds the current content, without tracking intervening changes that returned it to the same value.

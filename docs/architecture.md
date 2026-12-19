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
    I --> B[(Immutable row and index pages)]
    Q --> C[Shared page cache]
    B --> C
    R --> V[Recent versions and tombstones]
    V --> X[(Temporary spill files)]
    R --> D[Policy-checked delivery worker]
    D -->|Pinned HTTPS or local signed HTTP| F[Approved receiver]
```

All entry points use the same Rust engine. The embedded crate works without networking. The server moves blocking authentication and session work off the asynchronous socket executor. The CLI and the server use the same versioned command envelope. The HTTP console and the MCP adapters translate input into session operations. A database directory is owned by a single process, including offline tools and standalone stdio.

## Files and compatibility

| File | Purpose |
| --- | --- |
| `pulse.wal` | Always locked while in use. Initial log until a checkpoint is published. |
| `gen-<sequence>-<nonce>.seg` | PC04 through PC06 store immutable row and index pages, the catalog and a sparse directory. PC03 stored only rows in pages. PC01 and PC02 used a single JSON object. |
| `gen-<sequence>-<nonce>.wal` | Continuation log starting at the checkpoint sequence plus one. |
| `gen-<sequence>.active` | Manifest containing PC01 through PC06, generation prefix and snapshot SHA-256. Highest published sequence wins. |
| 64 hex digits | Serialized JSON field value addressed by SHA-256. Read with hash verification. |
| `pulse-index-<24 alphanumeric characters>.pidx` | Optional compressed PR01 or PR02 index run. The matching WAL frame records its digest. |
| `gen-<sequence>.retired` | Recovery has stopped selecting this manifest. Cleanup keeps it until the segment and WAL are gone. |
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

The reader imports PC01 through PC03, including the old inline secondary indexes. A changed checkpoint, backup or compacted copy writes PC06 for a managed hook catalog. Without one it writes PC04 without procedures and PC05 with them. Older binaries reject PC04 and do not understand WAL records for history limits. Upgrade every reader before using either feature. Retain the previous store or a verified backup made by the previous binary if you need to downgrade. Repeating a checkpoint at the same sequence leaves an existing generation unchanged. The WAL frame layout stays unchanged. A procedure definition or grant uses a new Procedure change within a TX01 frame. Readers without this variant reject replay once a procedure is created. PC05 prevents an old reader from ignoring and then losing this catalog on rewrite. Dropping the last procedure without a managed hook catalog permits PC04 again. A ManagedHook change, including a retirement marker, requires a PC06-capable reader. Restore a backup made by the older release for rollback because older logs or recovery roots may still reference procedures.

The loader checks the magic, lengths, contiguous sequence, checksums and footer. Unknown magic and invalid complete frames fail closed. An incomplete final frame causes read-only inspection to fail. Writable startup saves a copy of the tail and returns to the last complete frame. Corrupt manifests or segments cause an error. There is no automatic fallback to an older generation which might omit acknowledged commits. Incompatible layouts require a new version and explicit migration. No migration utility or long-term compatibility guarantee exists yet.

## Writes and recovery

1. Validate names, types, permissions, foreign keys and limits. Copy modified state privately. Index changes are derived from row changes. Unchanged columns are omitted from update frames.
2. Store large fields separately before the referencing frame. Strings over 32 KiB and containers with serialized sizes over 32 KiB use immutable blobs. Binary input is base64. A nested JSON patch rewrites the changed top-level field. Repeated content can share a blob. Rollbacks can leave unreferenced blobs.
3. Derive one net event for each changed primary key per transaction. Evaluate active hook predicates against the old and new rows. Legacy hooks still see only inserts. Write eligible projections and delivery metadata with the same commit.
4. Serialize writers. The oldest waiting caller leads one group. Other callers wait on individual completion channels. The coordinator passes leadership to the next queued caller after it finishes. By default a group takes up to 32 requests with a 4 MiB target and no deliberate wait. A frame crossing the target is deferred and revalidated, except that a single larger transaction can occupy a group by itself. Each accepted operation observes earlier candidates. Each transaction retains its own frame. A reusable group buffer serializes directly after the header and restores its previous boundary on error. Buffers above 1 MiB are released after a group.
5. Sync each newly staged external file before installing its name. For transactions that use external values, sync the directory once before appending the referencing WAL frames. Explicit transactions do this outside the WAL lock while still registered as writers. Grouped commits do it once for all admitted frames under the ordered commit lock. This includes reuse of an existing name because its creator may have rolled back. A failed directory barrier leaves the WAL untouched. A crash here can leave orphaned files. Append and call `sync_all` before publishing a new immutable state and replying. On WAL write or sync failure, treat outcomes as unknown and reopen the directory before retrying. A complete unacknowledged frame may be recovered after a crash. A batch can recover a prefix of its transactions.
6. A checkpoint captures a sequence, an immutable state and its exact WAL end under the commit lock. It sends changed row and index pages followed by a buffered catalog and page directory to a SHA-256 writer and syncs the segment outside that lock. A separate gate admits one online checkpoint per store. A competing request receives a busy error.
7. Commits continue on the original WAL. The checkpoint reads committed bytes beyond the captured end in chunks of at most 128 KiB. Each read holds the log lock and restores the append position before unlocking. This works with Windows exclusive file locks. Each chunk is written to a new continuation log after unlocking. The copy may straddle a frame, but the checkpoint cannot publish until the entire committed range is present. If copying falls more than 512 MiB beyond the captured offset the attempt stops and the old generation remains authoritative.
8. Sync the continuation and reacquire the writer lock. If more than one chunk arrived during the sync, catch up again. Otherwise reauthorize the administrator, copy and sync the final tail, publish the manifest without replacing an earlier generation and switch to the new log. The snapshot sequence can be behind the published sequence. The log continues numbering from the latest committed transaction. The new WAL includes the intervening frames, so physical byte growth across all log files can exceed the sum of unique frame sizes.
9. Errors before publication leave the active log in place. A failure to restore its cursor stops writes. The checkpoint cleans up newly staged files on ordinary errors before publication. Once manifest publication starts, failures halt writes and recovery chooses the active generation. A process kill can leave unused files. Older generations are retained until an administrator requests reclamation. The loader verifies the current segment and the SHA-256 of every referenced segment before replaying the continuation. A backup into a fresh directory can omit historical generations and unreachable blobs.

### Write boundaries

The [SQL parser](../src/sql.rs) binds all tuples of a multirow insert before execution. The transaction checks and applies rows in input order on one private state. A constraint failure discards that state. Successful autocommit publishes one WAL frame, including all of its changes and outbox records. The on-disk recovery format is unchanged.

[Automatic sizing](operations.md#automatic-pipeline-sizing) is local to one producer. The [controller](../src/pipeline.rs) chooses a ready prefix within both limits, reserves framing overhead and checks the length and shape of replies. It adapts only future submissions. Clients await the same per-frame durable acknowledgements as fixed pipelines.

[Restricted stored procedures](operations.md#restricted-stored-procedures) use a closed, serialized operation list. [Definition checks](../src/procedure.rs) run on creation, catalog updates, WAL replay and reopen. A CALL binds data without reparsing it, checks every step against the caller's current account, then routes a finite set of commands through a private transaction. The audit entry is part of that transaction and prevents a stale call from rebasing as a set of independent updates. A concurrent catalog or account change forces a conflict if it commits first. A read-only body still records a durable audit event. Explicit transactions, arbitrary scripts and agent access are excluded.

[Login limits](operations.md#login-limits-and-revocation) cover native TLS, local HTTP, stdio and embedded sessions of a given database handle. Login reserves a slot before Argon2id verification and rechecks the account generation after it. The [rolling window](../src/login.rs) stores only a bounded set of names, attempt IDs and timestamps. Explicit account-wide session revocation advances the durable generation. Authorization occurs at command boundaries and at grouped write preparation.

A [write pipeline](operations.md#independent-writes-in-one-request) reserves space for the entire submission under the queue mutex. Each member then uses the existing autocommit validation, permission check, operation receipt and WAL path. Admission rejects submissions that would take the pending queue above 128 members. The writer may put one in-flight command back at the front when it would exceed the group byte target. A single pipeline takes at most 32 positions. Its caller waits for every reply in order, even after errors, so a later member can inherit group leadership across a size or byte boundary. A failed WAL sync halts further publication. Uncertain replies require reconciliation, including any later members that could not safely execute.

### Online reclamation

[Reclamation](../src/reclaim.rs) takes the checkpoint guard and captures the active manifest, sequence and committed WAL length under the writer lock. It releases that lock before reading files. Before a destructive pass it checks the current identity against the open log, verifies both newest PC04 through PC06 segments and their direct parent digests, and checks contiguous frame sequences, headers, payload checksums and commit footers. The previous WAL must reach the current checkpoint cut. The live WAL is checked only through the captured prefix, so later commits can append. The prior log can lack those later commits. Recovery always selects the latest active manifest.

The planner keeps at most 66 active sequence numbers, protects the newest two and retires up to 64 others. Older active roots cannot depend on newer segments. When older roots remain, cleanup excludes retired files below the batch floor. It also excludes live segment handles tracked by weak references at layout binding. This covers reads, explicit snapshots and backup views even when the current roots have stopped referring to those files.

Full verification hashes each retained segment once per pass. A continued blob batch may reuse a previous result for immutable segments as described below. If a second reference has a different digest the pass fails. It validates generation names, regular files, segment digests and retired WAL magic before changing visibility. Optional pacing sleeps between verification chunks outside the writer mutex. Apply renames old manifests from `.active` to `.retired` and requests a directory sync. It unlinks unprotected data files in a batch, requests one directory sync for the batch, then removes its retirement records. A final barrier covers marker and payload removals. When there are no older active or retired manifests, a payload-only batch skips the initial rename barrier and performs just the final sync if anything was removed. Another pass can handle interrupted renames and partly removed pairs.

[External value cleanup](../src/blob_sweep.rs) only considers a bounded sorted set of 64-digit lowercase hex names. During the same checksum passes it marks literal `"$pulse":"<digest>"` references in both retained PC04 through PC06 generations, including complete parent segments, and every committed TX01 body in their retained logs. A small overlap buffer catches references crossing chunks. These formats use compact JSON with literal ASCII reference keys and IDs. Changes to reference encoding, row compression or log formats must update this scanner before enabling collection. Unused parent pages and overwritten changes may conservatively retain a value. CDC stores row keys and operations. Current webhook bodies carry projected values. The scanner includes catalog and logged outbox data. The bootstrap WAL ceases to be a recovery root once a generation is published.

Every state between checkpoint switches shares a lifetime token. A weak reference to the outgoing token protects old snapshots, backups and implicit readers. External writers register before checking a blob path, even when reusing identical content. Explicit writers hold their guard through publication or rollback. Grouped preparation already holds the log mutex until publication. Under that same mutex the collector captures the committed end and a position in a bounded journal of 32-byte payload IDs. Older recovery points and snapshots still defer reclamation. For overlapping staged writers the collector protects all IDs registered since the last instant with no writers. This can conservatively protect a recently committed or rolled-back value. For later writes it checks the journal again under the registration gate before each unlink. A writer must register the exact ID before checking whether a file exists. If removal wins, the writer recreates and syncs the payload. If registration wins, cleanup skips that file and can continue through unrelated names. Missing journal history defers the remaining removals. The journal stores up to 1,024 touches per open store and counts repeated uses separately.

Before deletion the collector verifies size, regular-file status, SHA-256 and leading JSON type. Hashing and directory synchronization run outside the registration gate. Scalar commits can proceed. Each pass checks the WALs through its own captured boundaries.

[Per-generation summaries](../src/blob_refs.rs) are private to the open database. A multi-batch sweep captures every matching ID during the first successful verification of both roots and their parent segments, even after it has found every candidate in the current batch. It sorts and deduplicates the 32-byte IDs separately per file. The logical allowance includes 512 bytes per segment and is at most 1 MiB per open store. If the builder exceeds its limit the entire partial result is discarded. The candidate scanner remains active throughout.

Continuation requires a nonempty selection, a cursor, the same two PC04 through PC06 roots, matching names and digests, and no active generation to retire. The cache keeps the complete previously verified set of backing files. Each must still be a regular file with the same length and timestamps. Unix also compares device, inode and change time. A mismatch falls back to full verification. The collector does not reconstruct the dependency graph from an unchecked footer. Finishing an interrupted file retirement requires hashing all retained segments again. The cache is never persisted. Restart and checkpoint rotation invalidate it. Undetected same-metadata changes or latent disk damage may remain invisible on a continuation until a deliberate full scan or reopen.

[WAL verification](../src/wal_verify.rs) uses any remaining reference allowance for exact log ID sets. The closed log must retain the same file stamp. Under the log mutex, the head writer records a weak reference to the current sweep token. It compares the stamp before appending and records the new stamp and expected length only after successful sync. A mismatched stamp or expired token breaks the chain. Between captures the watch expires after 30 seconds. An abandoned sweep then adds no metadata calls on subsequent writes.

For either log the verifier rereads the magic and the previous final frame footer if present. It marks the cached IDs, seeks to the verified boundary and checks consecutive frame numbers and both CRCs through the captured end. A new proof includes both old and appended IDs. If a writer advances the head before verification starts, the verifier checks the whole captured prefix. If the file changes during the scan it discards the new proof. A failed, incomplete or oversized proof never becomes an authority for a later page. Recovery on open always verifies the log independently.

[Directory enumeration](../src/blob_directory.rs) decodes lowercase hexadecimal filenames into 32-byte keys. Binary order preserves filename order. A bounded max heap keeps the lowest keys above the cursor, then sorts them. A cached page requires two active roots, a matching directory stamp, the expected cursor and enough names to determine whether another page exists. A weak observer can advance the stamp across a known payload installation. When writers have advanced, the collector reconciles the complete recent journal against the filesystem, including files left by rollback. An insertion into a full window evicts its highest key. A truncated window never extends beyond its known range. If history has wrapped or the stamp no longer matches, the collector enumerates the directory again. A repeated preview can use the same starting cursor until apply. File removal advances the cursor and refreshes the directory stamp. The next pass checks active and retired manifests and current reader pins again. More than 64 retired names triggers a second streaming pass. A directory hit identifies candidates only.

[Adaptive cleanup](../src/reclaim.rs) keeps at most one cursor hint in the existing in-memory continuation. An initial page takes up to eight names. For a successful nonterminal apply it subtracts time in directory barriers from elapsed time to estimate variable work. A page grows by a factor of two if another page's worth of variable work would fit within 90% of the target. It halves, rounding up, when elapsed time exceeds the target and variable work exceeds a quarter of the target. Otherwise it holds its size. This avoids repeatedly shrinking in response to a single expensive directory flush. The estimate can be wrong when the next page has different payload sizes or an intervening writer stalls a check. No hint grants permission to skip verification.

[Shared disk admission](../src/maintenance.rs) takes the store's checkpoint guard first. A short registration lock serializes inspection of the private ticket directory. When there is no predecessor and the original disk lock is free, the call proceeds immediately. Otherwise it registers a new locked, empty file before releasing the registration lock. It retains handles to at most 127 earlier tickets and waits for those locks to become available before taking the disk lock. New registrations see its ticket until it acquires the disk lock, times out or exits. The next registration removes unlocked tickets. The lock order only depends on earlier registrations, so neither clock synchronization nor a persistent sequence counter is necessary.

Waiting uses polls up to 2 ms apart without a WAL lock or a pinned checkpoint. The process checks administrator access again after admission. The disk lock stays with the job through publication or cleanup. A timed-out job relinquishes its place. Lock ownership ends on close or process exit. Ordering applies after registration among upgraded participants. It does not bound the time of a running job or ensure equal disk bandwidth. An older process still respects the original disk lock. The coordination directory is explicitly configured per group and must stay private.

Adaptive pacing is independently optional. It samples grouped writes including queueing and explicit commit publication including log waits. The controller remembers whether each of the last eight write attempts reached the configured target. With an active writer and at least four slow completions it checks every 1 MiB and requests a 1 ms pause. Outside sustained pressure, a new slow completion or multiple pending writes halve the byte interval down to 256 KiB and request 2 ms. Other intervals recover 256 KiB at a time up to 2 MiB. A single healthy request can proceed without a pause. Each job earns 1 ms of adaptive sleep per 4 ms outside those sleeps. It charges actual elapsed sleep including wakeup delay, so an overshoot reduces later pauses. Only staging writes and reclamation checksum reads consult the controller. No pause holds the WAL mutex or blob gate, and the final handoff, log sync and backup paths are unchanged. The feedback is local to the store. A neighboring store can only influence it indirectly through observed write delays.

Access assumes an exclusive store owner and no external file edits. File lengths exclude filesystem allocation overhead. See [operating instructions](operations.md#online-checkpoint-cleanup).

Integrity inspection checks each expected index membership and compares the total against all stored memberships. It also checks primary keys, foreign keys and referenced payload hashes.

Directory syncing is implemented on Unix. Windows uses file flushes. Tests exercise process termination and file damage. They do not prove safety against actual power loss, storage controllers that ignore flushes, missing directory entries or malicious file edits. Hashes detect corruption and do not authenticate the owner. Use private local storage.

## Storage decisions

| Change | Reason | Cost |
| --- | --- | --- |
| Reuse exact per-file references for continued sweeps | Avoid rereading immutable segment contents for every batch | Bounded memory and reliance on exclusive file ownership between passes |
| Share long common prefixes in index directories | Avoid decompressing page boundaries on each binary search | Extra binding work and temporary metadata headroom |
| Opt in to a shared OS lock for maintenance | Limit simultaneous scans and rotations on one disk | Queueing and a retryable native error before admission |
| PC02 added durable cursors and event retention | Clients can resume after a restart | An explicit retention policy can expire slow consumers |
| PC03 keeps row pages outside the catalog | Recovery can defer decoding individual rows | Older servers reject new manifests and an uncached read must fetch a page |
| PC04 moves ordered index entries into the page cache | Reopen needs only sparse high keys and the catalog | A cold lookup can read both an index and a row page |
| Protect recently accessed index pages within the shared byte ceiling | Random row reads can displace an index that would fit by itself | A recent index can temporarily displace hot row pages |
| Write smaller durable index pages and buffer checkpoint output | Reduce bytes read on a miss | Larger sparse directories and more page boundaries |
| Sort large index builds in private runs | Avoid keeping every membership in a tree at once | Temporary disk space, merge work and potential rebuild on WAL replay |
| Reference unchanged immutable pages directly | Small updates usually write less data | Older files remain necessary. Periodic full checkpoints still rewrite every page |
| Make historical limits explicit and log the cutoff time | Deterministic eviction during replay | A slow consumer may need to resynchronize and old retries can require reconciliation |
| Keep the full segment SHA-256 and add per-page CRC32 | Detect file damage at startup and again on page reads | Every open reads the entire file |
| Use temporary storage for recent values and compare committed row sequences | Bound retained body bytes while preserving snapshot and conflict semantics | Long readers can keep scratch files live. The WAL remains necessary for recovery |

## PC04 pages and incremental checkpoints

PC04 retains the PC03 row encoding. Starting at byte zero, the writer visits tables in name order. Within each table it emits new row pages first, then new membership pages by index name. A table has zero or more pages ordered by the UTF-8 bytes of the primary key's JSON representation. The directory stores a 64-bit offset, 32-bit length, 32-bit entry count, inclusive high key and CRC32 per page. These are JSON fields in the footer. Rows and finished temporary runs target 64 KiB pages. Intermediate sort files target 32 KiB. Newly written durable index pages target 16 KiB for high keys up to 1,024 bytes. Larger high keys use the 64 KiB target to limit directory growth. Pages also close at the end of a rewritten range. The checkpoint writer buffers 128 KiB before hashing and writing. Existing PC04 pages remain valid and can be reused unchanged. A final entry can extend past the target. Each row has the following layout.

| Byte range | Encoding |
| --- | --- |
| 0–1 | Little-endian unsigned key length K, 1 to 1,024 |
| 2–5 | Little-endian unsigned body length N, 2 to 33,554,432 |
| 6–13 | Little-endian unsigned 64-bit sequence of the row's last write |
| 14 through 13 + K | UTF-8 primary key, including JSON quotes for string keys |
| 14 + K through 13 + K + N | UTF-8 JSON object with sorted field names |

For key 7 at sequence 5, the body `{"id":7}` occupies eight bytes. The entire frame is `01 00 08 00 00 00 05 00 00 00 00 00 00 00 37 7b 22 69 64 22 3a 37 7d`. The [byte fixture](../src/pages.rs) checks encoding, version bounds, key order, invalid lengths and UTF-8. These bodies still encode null, numbers, strings and blob references as JSON. There is no typed column layout or null bitmap.

Each secondary, unique or reverse index stores a sorted sequence of memberships. The key is the UTF-8 JSON value, one zero byte and the primary key in JSON. Composite values use a JSON array. JSON escapes embedded NULs, so this boundary is unambiguous. A four-byte unsigned little-endian length precedes the key. For value 1 and primary key 7 the frame is `03 00 00 00 31 00 37`. The loader limits the combined key to 32 MiB plus 2,048 bytes. An equality probe binary-searches the page directory and the starting block for the prefix ending in zero. It stops before the same prefix ending in byte 1. This streams even a high-fanout bucket across page boundaries and merges later additions and deletions in order.

The footer is a JSON pair of catalog and layout, followed by its unsigned 64-bit little-endian length and the four bytes `PC04`, `PC05` or `PC06` matching the manifest. The three formats share the same page and parent representation. PC05 requires a nonempty procedure catalog. PC06 requires a versioned webhook record and may also contain procedures. The 256 MiB JSON limit includes sparse directories, retained events, cursors, receipts, pending deliveries, accounts, plans, retention queues and audit entries. The manifest SHA-256 covers the entire segment including the trailer.

[The writer](../src/layout.rs) partitions the overlay by the prior pages' inclusive high keys. It rewrites ranges touched by updates or tombstones and appends any new tail. A clean page keeps its original generation name and offset. A local page omits the name. Every checkpoint writes a complete footer, even if only metadata changed. The layout lists each required parent directly with its generation stem, digest and data boundary. Opening verifies at most seven parents plus the current file, with no recursive traversal. Only syntactically valid generation names with earlier sequences are accepted. Missing files and digest failures stop recovery. The writer also checks reused files for disappearance or changed length during staging. Same-length external damage can remain undetected until a page read, integrity scan or reopen.

After seven successive incremental generations the next rotation writes a self-contained snapshot. Full output also occurs when there are no reusable pages, on migration, and for backup and offline compaction. Consolidation resets dependency depth. It does not remove any old files. Readers, earlier manifests and active pages can all depend on them.

Opening streams each digest with a 128 KiB buffer. Verification cost scales with the total size of referenced files, including obsolete pages inside those files. The loader decodes the catalog from a bounded slice up to 32 MiB and uses a buffered reader above that threshold. It rejects bad offsets, gaps, count bounds, invalid high keys and trailing data. A point read searches the directory, checks a page's CRC and frame bounds on a miss, then binary-searches the validated offsets and decodes the requested row. Scans bypass the cache, validate the underlying pages again and merge them with ordered recent changes. Inserts and updates supersede old frames, and tombstones hide deleted keys. A new checkpoint discards obsolete entries and can copy verified row bodies without decoding them again.

Each database shares one cache budget across row and index pages. Each class keeps a least-recently-used list keyed by file identity and byte offset. The cache charges encoded bytes and frame offsets. Pages too large to fit bypass admission. Either class can borrow all available capacity.

When space is needed, the cache normally discards the oldest entry across both classes. While index pages occupy at most about two thirds of capacity, the cache favors them over row pages if their oldest entry was recently used. The recency window is eight times the current total block count. Lookups and admissions advance the clock. Idle indexes eventually lose protection. This heuristic does not reserve memory at startup.

The recent-row budget charges encoded body lengths once per retained version. On overflow, new bodies go to CRC-protected temporary files that roll over at 16 MiB. The last reference releases each file. Only the WAL and published generations are authoritative during recovery. Opening even a read-only database may need temporary space to replay changes. A full temporary volume or a checksum error surfaces as a storage error.

Checkpoints compare the persistent maps at the cut and during catch-up. They carry forward later row and index changes, new tables, new indexes and current metadata. Under the writer lock they include final changes and install the durable generation before swapping the view. Readers keep the old file alive. Row version comparisons use the stored sequence, so cache eviction and checkpoint rewrites preserve identity. Rewriting a value and then restoring it in another transaction still causes a conflict.

The two byte budgets exclude allocator overhead, concurrently active reads, large rows and blobs being decoded, transaction buffers, query results, the catalog, recent index and row keys, index creation and historical metadata. See [operating limits](operations.md#row-memory-and-temporary-space) and the [address-space experiment](../benchmarks/paging.md).

### Common prefixes in index directories

After validating boundary order, the loader compares the first and last key in an index directory of at least four pages. It rounds the shared byte count down to a UTF-8 character boundary. For prefixes of 64 bytes through 128 KiB it can store one copy followed by all exact suffixes in one string. This representation must cost less than the existing keys, fit in 16 MiB and receive its own metadata lease before old key charges are released. Otherwise the existing keys stay in place.

A probe whose bounds share that prefix searches the suffix slices without decompression. Out-of-prefix probes still compare against the whole key. The lower bound identifies the first possible page. The search for the upper bound runs only if that page's last key precedes it. A duplicate value may still span many pages. Page validation and serialization reconstruct full keys. Reused pages are rebound so an earlier directory cannot stay pinned by a single shared suffix. Neither PC04 nor PR02 changes on disk.

## Store budgets

[Shared atomic counters](../src/budget.rs) reserve temporary bytes before writes and release them at successful truncation or final close. Reopened cache files count at their full file length. A row spill is charged until all references to its shared file are gone. A denied reservation stops the operation. Failed open due to a quota leaves the optional cache available for a later open with more headroom.

A metadata lease follows each retained overlay version and directory entry. Persistent map clones share leases on unchanged versions. The logical charge is the byte length of the key plus the Rust size of the key and version pair. Directory entries use the stored high key size plus the page descriptor size. A lease is kept directly in the descriptor and file names are shared per layout. Page vectors drop spare capacity on binding. The [in-memory high key](../src/high_key.rs) keeps the first 16 bytes of long keys directly comparable. For lengths from 128 bytes to 128 KiB it uses LZ4 on the suffix if the entire representation saves at least 25%. A prefix tie decodes the complete key for exact ordering. Prefixes can end inside UTF-8 characters. Only full keys are converted back to text. Checkpoints and run files retain the original string representation. The decoder reserves each page as it parses the directory. Reused pages need a new directory entry when staging a checkpoint. Other state, including history, map allocation overhead and temporary codec buffers, remains outside this budget. See [scope and recovery](operations.md#row-memory-and-temporary-space).

## Creating an index on a populated table

[The builder](../src/index_build.rs) streams the transaction's row snapshot. For a single column on a disk page, a JSON visitor skips unrelated fields and serializes the selected value with the same encoder as ordinary index updates. Missing fields create no entry. Composite and overlay keys still use the full record path. Each store admits two active sorts in arrival order. A waiting session retains its snapshot but has no sort batch. The permit covers the scan, sort and merge. It returns before commit and releases on errors. A queued worker can take over an emptied buffer. When nobody is waiting the buffers are dropped. A sort can finish successfully and still lose a commit conflict.

A batch holds at most 32,768 memberships in a contiguous string with pairs of 32-bit offsets. The key data and slot target is 2 MiB. One oversized key may exceed it. Up to 64 KiB of keys and occupied slots stay in the overlay. Larger builds sort by the PC04 membership bytes. The last batch feeds the final merge from memory. Earlier batches spill in reverse page order with ascending entries inside each page. The merge validates a page and holds the decoded bytes before attempting to truncate at least 256 KiB from the consumed end. Only a privately owned first-pass file is eligible. A failed truncate leaves the space allocated until close.

A merge reads up to 32 inputs with one decoded page and one next key per file. A tier also merges once its largest page per input totals at least 2 MiB across two or more files. These are scheduling thresholds. Sparse directories, large keys, older snapshots and request buffers have separate costs. Input pages bypass the point cache. Pages up to 128 KiB use safe LZ4 block encoding if it saves more than 5%. After an unprofitable LZ4 sample the next 15 pages skip LZ4. On eligible pages of 512 bytes to 128 KiB without a successful match, [the dictionary codec](../src/alphabet.rs) counts distinct byte values across the entire frame stream, including lengths and primary keys. At most 64 distinct values fit a 64-byte dictionary and four six-bit codes per three data bytes. The decoded length determines padding. Wider alphabets fall back to raw frames. CRC32 covers the decoded page. The cache charges the decoded size.

### Recovering a completed build

The [run writer](../src/index_run.rs) creates the final large run directly in the store when possible. A PR01 file contains data pages, a JSON page directory, its little-endian 64-bit length and the four bytes `PR01`. Directory offsets address stored bytes and lengths describe decoded bytes. Consecutive offsets or the start of the directory delimit a stored block. PR01 uses LZ4 for shorter blocks. PR02 uses the same layout with a `PR02` footer and marks dictionary pages with `packed`. Other blocks still use LZ4 or raw bytes. Only runs containing dictionary pages require PR02. Older binaries rebuild unsupported caches from the WAL. The WAL records the original index definition followed by the index audit in the same checksummed transaction. Optional audit details identify the table, columns, entry count, generated basename, byte length and SHA-256 of the entire file. Previous PC04 readers can ignore the added audit fields. No file sync is required for this cache.

On replay, the reader checks the matching action, sequence and definition. It accepts a regular file with a reserved name and the recorded size and digest, reads a directory of at most 256 MiB and checks bounds and counts. Each page still undergoes checksum, framing and order checks on access. An absent, truncated, unsupported or damaged cache at open falls back to rebuilding from the snapshot at the logged command. A fallback uses anonymous files and leaves the original WAL unchanged. Later writes replay over the recovered index. The digest checks accidental damage. Local filesystem access must be trusted.

A rollback releases the staged file. Only a successful commit keeps its name. A writable open removes abandoned files in the reserved namespace after successful recovery. Read-only inspection leaves the directory alone. A checkpoint, backup or compaction materializes the index in PC04 even if it reuses the table's row pages. A manifest never depends on either cache format. Only successful online checkpoint publication retires the cache names from its cut. Later index builds retain theirs, and a pinned snapshot can continue reading its open handle until release.

## Query access paths

A secondary equality probe can supply both the exact bound values and the primary key stored in each membership. If every projected, filtered and grouped field is available this way, the query builds a small record from the membership and skips the row page. This also covers `COUNT(*)`. The usual authorization, predicates, aggregation, ordering and result budgets still apply. A wildcard projection or join needs full records. Integrity checking independently reads the underlying data.

For inner and left equality joins the executor can probe a primary or single-column secondary index on the right. It resolves the operand aliases in either order, verifies both tables' permissions and requires matching integer, boolean or text comparison semantics. A null left value has no match. Externalized text and unsupported comparisons use a scan. Candidate rows still pass through the equality check. The one-million-pair guard counts candidates visited by the chosen path.

## Isolation and access

| Operation | Visibility and conflicts |
| --- | --- |
| Autocommit read | One published snapshot with current permissions. |
| Explicit transaction | BEGIN captures a snapshot. Later reads see private writes. Other sessions cannot see them before commit. |
| Concurrent autocommit mutation | Revalidated in queue order against preceding accepted changes. |
| Explicit updates on existing rows | After an intervening commit, reapply patches under the log lock only if every target still has its original row identity and the accounts have not changed. Recompute the net events at the new sequence. The transaction keeps its original read snapshot until commit. |
| Other explicit writes and catalog changes | Inserting, deleting, changing a primary, unique or foreign key, or modifying metadata retains the whole-database sequence check. A conflict requires retrying the entire transaction. |
| Disconnect or rollback | Private state is discarded. On any statement failure issue ROLLBACK and start over. An execution error can abort the transaction. |
| Unknown client outcome | Reconnect and verify. For a structured single mutation, keep the same operation ID and original operation sequence on every retry. |

Resident rows use sorted, exactly sized arrays of shared cells. A field update reuses untouched cells across row versions. A retained change uses a typed record with its event ID, key, operation, sequence and table. Both formats serialize with the original field names. Recent row and index keys and historical records use structurally shared collections. Updating one row copies changed tree paths. Indexes on unaffected columns are skipped. The sparse directory, catalog and uncheckpointed keys remain resident. Long readers can pin old versions and temporary files. Distributed consensus and replication remain open.

An [optional history policy](operations.md#history-limits-and-safe-retries) limits events, receipts, audit, plans and completed deliveries. Activation and pruning use a logged timestamp. The receipt window starts at the activation sequence. On eviction its lower bound advances to the evicted receipt's commit sequence. A valid original request was issued before its commit, so its original sequence cannot pass the check after eviction. A matching retained receipt is checked first. This protection assumes clients preserve their operation ID and original sequence. Pending deliveries and valid approvals survive retention.

Explicit transactions count encoded changes as they are staged, including array delimiters. Exceeding the 16 MiB WAL body limit aborts the transaction before another change is applied. Event and outbox creation can also push a commit over the limit. The limit measures serialized change bytes. Index entries, old versions, requests and referenced payload files have separate costs.

The snapshot registry holds weak handles to explicit transactions and in-flight checkpoints. Its oldest sequence is a diagnostic for long-lived readers. Autocommit requests and backups can still have short-term references. Durable manifests, retained changes, pending deliveries and shared payloads have separate lifetimes. No storage is reclaimed on the strength of the registry alone.

The engine does not detect every read/write dependency. Transactions making decisions from the same snapshot and updating different rows can exhibit write skew. Cross-row invariants need explicit constraints. A stale patch cannot overwrite a row that was updated and then restored, because its last-write sequence changed. The rebase path relies on immutable table definitions. Adding schema alterations will require catalog version checks.

The bootstrap administrator can manage users, policies, plans and delivery rules. Other identities start with no grants. Direct and nested role grants are combined across database and object scopes. Any applicable DENY masks corresponding rights. Roles cannot log in. Cycles are rejected. Password changes and account disabling invalidate existing sessions. Changed grants are checked on subsequent requests and can invalidate an open transaction. Sessions expire after an hour. Password verifiers use salted Argon2id. Audit capture is partial.

The [webhook dispatcher](webhooks.md) reads committed outbox entries only. Each managed delivery includes its original route and credential reference. Server policy lives outside the serialized catalog. At dispatch, the worker verifies the active owner and the approved table, URL, method, credential and parameter names. It checks the full DNS result and pins validated addresses for the new connection. Only the explicit test receiver permits loopback. A response acknowledgment is a separate commit. On conflict the worker retries that local commit without sending another request. A crash before acknowledgment can cause a repeat. Manual replay returns one failed record to pending with its original ID and removes its dead-letter retention entry in the same commit.

A foreign key points to a single compatible primary key. Reverse indexes drive a breadth-first traversal with a visited set. CASCADE adds dependent rows, RESTRICT blocks a surviving reference and SET NULL requires a nullable field and update access. Surviving references are checked after computing the full deletion set. Denial or a budget violation aborts the operation. Ordinary deletes require read and delete rights on every affected table. A tree is limited to 100 rows by default. A delete defaults to 50,000 rows with a hard maximum of 100,000 and a 500,000 pending-edge guard.

AI identities cannot directly delete records. An authorized requester submits a five-minute plan. A different administrator must approve it outside MCP. Execution rechecks requester, expiration, schema, current rights and content hashes of the affected records, and consumes the plan in the same commit. A changed footprint invalidates approval. This binds the current content, without tracking intervening changes that returned it to the same value.

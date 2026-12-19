# Tenant access and auditing

Use these controls for a shared table whose records carry one tenant label each. The server obtains the label from the authenticated account. A query parameter, HTTP header, MCP tool argument or extra JSON property cannot select another tenant. A human server administrator is trusted across all tenants. Keep that credential separate from application processes.

## Restricted monitoring

Create a dedicated ordinary user without table grants. As a human administrator, open **Users**, choose **Manage monitoring access**, select the user and grant access. Alternatively submit `{"op":"set_monitor","user":"observer","enabled":true}` with an optional current policy revision. Set enabled to false to revoke. Either change invalidates existing sessions for that account. Reconnect and open **Monitor** or request `{"op":"monitor"}`.

This grant exposes store-wide totals across tenants. Use it only for trusted operators. Tenant-bound accounts, agents and service keys are ineligible. Other grants remain effective. Monitoring alone grants no table access, administrative commands, audit entries, destinations, delivery payloads or credentials. Polls are audited under active policy and can add load to a saturated audit queue. Watch queue depth, halt state, rotation errors, export backlog and failures, delivery age, capacity and dead letters.

Back up the store and upgrade all readers before granting access. The checkpoint version stays unchanged. Older policy readers reject the optional monitor field in saved policies, including WAL history. Revoking the grant alone does not remove older records.

## Before enabling policies

Back up the store and upgrade all readers, including the recovery and backup tools. The first policy change is a new `Policy` record in the write-ahead log. Policy catalogs require at least PC09. New stores, stores with an audit budget and stores with tenant webhooks require at least PC10. Continuous audit export requires PC11. Older readers reject the corresponding WAL changes and checkpoints. Keep a copy made before enrollment for rollback. Reverting a binary cannot undo policy changes.

Tenant binding is permanent in this version. Enroll the table before distributing application credentials. Enrolling a populated table scans its labels and checks foreign keys to and from other protected tables. An intervening commit requires retrying the change. Earlier events have no authenticated tenant label and are withheld from scoped streams. Resynchronize consumers from a fresh snapshot.

Use a required text, varchar or UUID column outside the primary key, unique constraints and foreign keys. A collection can instead use a top-level field. Labels are case sensitive and contain 1–100 ASCII letters, digits, hyphens or underscores. Primary keys and unique values remain global to a table. Allocate distinct keys across tenants. Timing, global positions and uniqueness failures can reveal shared activity. For independent key spaces or stronger isolation, use separate stores and OS permissions.

## Set up a tenant

In the console, **Users → Access and tenant policies** lets an administrator review table protection, account assignment, column restrictions, exact table access, audit access and session termination. Choose **Review change** and inspect the impact before **Confirm change**. The access preview shows database and table grants, inherited denials, the proposed effective verbs and explicit denials. A read-only change explicitly denies all three write verbs. Inherited denials and other restrictions can block an upgrade. A stale access preview returns `CONFLICT`.

The console's exact access action sets direct table rights. **No access** explicitly denies all four verbs, which also blocks inherited grants. Use the ordinary grant controls when editing a role. To inspect the current account and table policies without making changes, send `{"op":"security_policy"}` as a human administrator. Include the returned `revision` with a policy edit to detect stale state.

The same commands work through an administrator session using the [command API](operations.md). The following example assumes a database named `shop` and an existing unprivileged user named `north_reader`. Send one JSON object per request. Use the actual revision returned by `security_policy` when guarding a change.

```sql
CREATE TABLE shop.orders (
  id INT PRIMARY KEY,
  org TEXT NOT NULL,
  title TEXT,
  internal_notes JSON
)
```

```json
{"op":"protect_table","table":"shop.orders","column":"org"}
{"op":"set_tenant","user":"north_reader","tenant":"north"}
{"op":"set_columns","user":"north_reader","table":"shop.orders","read":["id","title"],"write":[]}
{"op":"grant","user":"north_reader","scope":"shop.orders","level":"R"}
{"op":"grants","user":"north_reader"}
```

The account can query orders for `north`. A wildcard returns only visible columns. The `R` grant alone cannot open a protected table. The user must also have a tenant assignment. Conversely, an assigned user cannot open unprotected objects, even through a database-wide grant on a future table. Changes to assignment invalidate existing sessions. Reassigning an account grants it the new tenant's scope under its existing rights. Prefer separate accounts per tenant. Tenant bindings and column lists cannot be cleared in this release. A list can be replaced.

- **Read paths.** Hidden columns are denied in projections, JSON paths, predicates, sorting, grouping, aggregate inputs, joins and EXPLAIN. Descriptions omit their metadata. SQL, point reads, structured queries, procedures and MCP use the same checks. A foreign point lookup returns null. A foreign row contributes nothing to counts or joins. Scoped secondary probes load the row to check its label.
- **Write paths.** On insert the engine supplies a missing tenant label. A supplied label must match. Label updates are forbidden. A column policy requires the primary key in the read list and every writable field in that list. Include the key in the write list to submit explicit IDs. A column-limited account cannot inspect or execute a cascade plan. Such plans could disclose hidden fields through fingerprints. Cross-tenant references between protected tables are rejected. A tenant writer also needs read access to a referenced parent.
- **Streams.** Events carry the label at commit, including for deleted rows. The stream returns the usual keys and operations. Saved positions are separate for each account, table, tenant and consumer. Lag counts visible events only. An evicted boundary that cannot prove ownership can yield `CURSOR_EXPIRED`. Follow the [resynchronization instructions](operations.md).
- **Outbound delivery.** Retire hook routes before enrolling their table. Then use a [tenant-bound destination](webhooks.md#tenant-bound-destinations) and a dedicated service identity. Ordinary destinations and legacy hooks cannot export protected rows. Ordinary application accounts cannot administer destinations or inspect deliveries.

## Time limits and service keys

`grant` with an `expires` field accepts an absolute Unix time in seconds for one direct table or collection grant per account and object. Supply a future time. A timed grant adds verbs to existing rights. Applicable denials still win. A normal `revoke` removes the specified direct verbs from both permanent and timed grants. It leaves inherited grants in place. Timed grants on roles or database wildcards are unsupported. Use `set_expiry` with an absolute timestamp or null for a whole ordinary account. This invalidates old sessions. Account expiry and timed grants rely on the host clock.

For a temporary grant, use a separate user without permanent rights to that table. Here the account `north_cover` already has a tenant assignment. The second request ends access early. Choose an appropriate future Unix timestamp before sending the first request.

```json
{"op":"grant","user":"north_cover","scope":"shop.orders","level":"R","expires":1893456000}
{"op":"revoke","user":"north_cover","scope":"shop.orders","level":"R"}
```

Open transactions stop when the actor's earliest active timed grant expires or a policy revision changes. This can require a retry even for unrelated edits. A stored mutation receipt is bound to the policy revision and the next grant expiry. After an uncertain response followed by a policy change, verify the original effect before retrying.

A service key belongs to a dedicated account. Use a new account name. Each key has a fixed table, maximum verbs, optional tenant for a protected table, and mandatory expiry. A broader grant or role cannot expand the key's scope. Use a separate key identity for another table. Choose the smallest needed level and add a column restriction before sharing the key. The server stores an Argon2id verifier. The clear key is returned once after the commit succeeds. Do not send that response to application logs or store it with source code.

The timestamps below are examples. Replace them with the intended absolute expirations.

```json
{"op":"issue_service_key","user":"north_feed","table":"shop.orders","level":"R","tenant":"north","expires":1893456000}
{"op":"set_columns","user":"north_feed","table":"shop.orders","read":["id","title"],"write":[]}
```

Use the returned `user` and the one-time `api_key` in the existing user and password slots of `Database::login`, the native TLS client's `Client::connect` or the loopback HTTP login. The HTTP session bearer is distinct from the service credential. Keep HTTP on loopback. A website backend can retrieve the credential from its secret store. Never embed it in browser JavaScript.

```json
{"op":"rotate_service_key","user":"north_feed","expires":1896134400}
{"op":"revoke_service_key","user":"north_feed"}
```

Rotation immediately retires the previous key and its sessions. Revocation clears the active verifier and disables the account. A normal password change or enable cannot reactivate it. An administrator can issue a replacement through rotation. If the original response is lost, inspect account state and rotate. Restoring an old backup can restore earlier permissions, active verifiers and earlier expiry times. Reconcile revocations and rotate secrets before reconnecting clients.

## Audit review

Only a human administrator can delegate audit reading to an ordinary, unassigned human account. This permission spans the entire store. It confers no table or account management rights. Reviewers cannot use agent mode to read audit records. Never assign this privilege to a tenant account.

```json
{"op":"set_auditor","user":"reviewer","enabled":true}
{"op":"audit","user":"north_reader","tenant":"north","outcome":"denied"}
{"op":"audit","action":"update","outcome":"committed"}
{"op":"set_auditor","user":"reviewer","enabled":false}
```

**Activity** can filter by principal, tenant, action and outcome. The API also supports `correlation_id` and an exclusive `before` sequence. Queries return the most recent 100 matching entries, newest first. Several records may share a commit sequence. Use [offline export](#retained-history) to cover a large commit that crosses a page boundary.

New entries record principal, agent mode, tenant where known, action, outcome, sequence, time and a server-generated correlation ID. Changes in one transaction share that ID. Grant records include the subject, scope and permission mask. Read, insert, update and delete use bits 1, 2, 4 and 8. Data summaries count net row changes by table, tenant and operation. The audit trail omits row payloads, query text, primary key values, bound arguments and error strings. Delegated readers also omit index recovery hints.

Administrative changes and protected row summaries commit with their mutations. Authenticated denials use a separate durable frame. The first table protection, tenant or column assignment, auditor setting, account expiry, timed grant or service key enables the policy catalog for the whole store. On a policy-enabled store the engine also records checked login attempts, rejected commands and sensitive reads, including reads inside a transaction that rolls back. Each such frame advances the store sequence. Concurrent decisions and ordinary grouped writes can share one WAL sync. The result waits for sync and publication. A revocation while a protected result waits can withhold the result and produce an additional revocation record. Failed read auditing prevents the result from being returned. Read-only inspection is offline and cannot append records. Pre-authentication transport failures, throttling before verification, some malformed input, cancellation and OS-level file access fall outside this trail. A mixed write pipeline reports a denial once for the envelope and records committed effects separately.

## Audit storage

New databases retain the newest **100,000 entries or 32 MiB**, whichever limit is reached first. Existing stores keep their original history rules. Open **Writes → History retention → Change audit limits** or request `history_stats` as a human administrator. Review `audit_storage` for current usage, the oldest and newest sequence, the effective count limit and evictions since the audit budget was enabled.

Export records you need and take a verified backup before lowering a limit. Upgrade every reader to at least PC10. The next example sets a 10,000-entry, 8 MiB budget on a new store with revision 1. Use the actual `audit_storage.limits.revision`, or 0 if `limits` is null.

```json
{"op":"retain_audit","revision":1,"max_entries":10000,"max_bytes":8388608,"accept_expiry":true}
```

This autocommit operation changes only audit retention. A stale revision returns `CONFLICT`. Counts range from 1 to 1,000,000 and bytes from 4,096 to 134,217,728. A smaller [history limit](operations.md#history-limits-and-safe-retries) still applies. The engine includes the change itself in the trail. It evicts oldest entries immediately, including individual records in a multi-record transaction if the boundary falls there. A single new record too large for the budget fails its operation. Raising a limit cannot restore expired entries.

Bytes count the compact JSON array, including brackets and separators. Heap allocations, open snapshots, unrotated WAL files, previous generations and backups consume additional space. Schedule [checkpoints and reclamation](operations.md) separately. Retention does not securely erase copies. Keep an independent archive when required and restrict host file access.

**Writes → Durable auditing** shows successful standalone decision frames since open. In `write_stats.writes`, `audit_groups` counts syncs containing these decisions, `groups` counts syncs containing grouped mutations and `flushes` counts each shared sync once. Audit records inside mutation frames stay in the mutation totals. Explicit transactions and checkpoints have separate commit paths. See the [concurrent measurements](../benchmarks/audit.md) and [verification](verification.md#security-checks).

## External audit export

Use a **dedicated, private directory outside the database** on a filesystem that supports the [publication guarantees](architecture.md#publication-and-directory-durability). Pre-create it with access limited to the service account and trusted archive operators. Keep untrusted users from modifying the directory, its ancestors, or its files. The destination is a host setting. SQL, HTTP, MCP and webhook clients cannot set it. No directory path or credentials are stored in the database.

### Retained history

Stop the server and use the admin password through `PULSE_PASSWORD`. Run `pulsedb export-audit STORE ARCHIVE_DIRECTORY`. This opens the store for read-only inspection and writes a uniquely named `snapshot-<id>.jsonl` file with every retained decision in order. The command prints the filename, record count and store sequence. This avoids the 100-row audit view's pagination limit and leaves the continuous cursor unchanged. Expired entries cannot be recovered this way. For an existing store, export retained history immediately before starting continuous capture.

### Continuous capture

**Upgrade all readers and keep a pre-activation backup.** Enabling capture persists a new WAL change and requires PC11 for checkpoints, backup, restore and compaction. There is no in-place downgrade or silent disable. The following PowerShell example uses an existing private directory and the default 16 MiB pending budget.

```powershell
$env:PULSE_AUDIT_EXPORT_DIR = $env:ARCHIVE_DIRECTORY
$env:PULSE_AUDIT_EXPORT_BYTES = '16777216'
pulsedb serve $env:STORE
```

The first record is the operator activation. Capture applies to future audit events, including decisions for protected reads and rejected access. Ordinary actions without an audit event do not create an archive entry. The stream and byte limit persist. On every subsequent `serve`, supply the directory and either omit the byte setting or match the stored value. The archive worker drains independently of webhook workers and checkpoint scheduling. A graceful stop closes admission, waits for admitted work, then drains remaining records. An export failure returns an error and leaves unacknowledged decisions recoverable.

Each compact JSON line has `version` 1, a `stream` identifier, a one-based `position` and a `record` containing selected scalar metadata. The projection includes action, principal, time, sequence, correlation, outcome and relevant object or tenant identifiers when present. Row data, request bodies, secrets, nested policy objects and index recovery details are excluded. Identifiers remain sensitive. The files are plaintext. Protect and retain them independently. No remote collector, encryption, immutable storage or tamper evidence is built in.

Files are named `audit-<stream>-<20-digit-first-position>.jsonl`. Read complete published files in position order. Deduplicate by **stream and position** since several events can share a commit sequence. The worker publishes up to 256 records or 1 MiB per file, flushes the file and directory, then acknowledges the prefix in a separate synced WAL frame. A retry accepts only a complete, byte-identical prefix. A mismatched file blocks export. Preserve it for investigation. Keep published files in place at least until `write_stats.audit_export.through` covers their last position. Allow only one live producer for a stream. Backups preserve the stream and queued prefix. After restoring to a prior point, isolate the restored archive, reconcile any later files and track the recovery boundary separately before resuming consumption. Never merge divergent writers by position alone.

### Backpressure and recovery

The persistent pending limit is 4,096 to 67,108,864 encoded bytes including newlines, plus a hard ceiling of 65,536 records. It is independent of local retention. Open snapshots and the serialized catalog can consume additional memory and space. Admission fails with `AUDIT_FULL` when the required entry cannot fit. Protected logins or reads can consequently be unavailable. A mutation rejected with `AUDIT_FULL` never publishes its rows. Restore the archive, check permissions and free space, and wait for the queue to drain before retrying. Do not delete WAL files or weaken audit limits. The worker retries after 1 to 60 seconds. A full queue can drain without a successful login.

**Writes → External audit export** and `write_stats.audit_export` report the stored cursor, pending bytes, records, budget and worker errors. Worker counters reset on restart. The external directory has no automatic retention policy. Monitor free space and arrange a trusted downstream collector if needed.

Embedded hosts use `with_audit_export(directory, max_bytes)` before sharing a writable handle, then poll `export_step()` on a blocking thread and call `shutdown()` before exit. A writable handle without an attached worker, including a standalone CLI command, continues to enqueue until full. Use `Database::inspect` and an admin session's `export_audit_snapshot` for offline snapshots.

# PostgreSQL snapshot transfer

The Node.js 22+ client reads a PostgreSQL source and can populate a **new** database on a local PulseDB server. It works independently of the Rust engine build. The test-only PostgreSQL runtime is excluded from a production install.

## Inspect and scan

From the repository root, install the locked client dependencies with `npm ci --prefix tools/postgresql --omit=dev --ignore-scripts`. Supply these environment variables from your secret manager. Keep connection strings and passwords out of command history and version control.

| Variable | Purpose |
|---|---|
| PULSE_PG_URL | PostgreSQL URI for a read-only source account, with a URL-encoded password |
| PULSE_PG_HOST | Independently verified source hostname |
| PULSE_PG_DATABASE | Expected source database name |

The client requires a trusted TLS certificate and checks the host and database. It enables channel binding and checks for SCRAM-SHA-256-PLUS when the URI requires it. Other URI options are ignored. Use a server that supports read-only repeatable-read transactions and cursors.

```sh
node tools/postgresql/check.mjs inspect
node tools/postgresql/check.mjs scan
```

Inspect summarizes the catalog without fetching table data. Scan reads all visible ordinary user-table rows in one read-only snapshot and reports aggregate counts only. Unreadable tables and active row-level filters are counted. The scan uses PostgreSQL text projections with generated field aliases. Its byte counts describe those encoded projections, not disk usage or final target size. A scan and a subsequent import use separate snapshots.

## Import

Start a dedicated local PulseDB server with no other writers or application readers. The destination contains source data without the source access rules. Restrict its accounts and storage accordingly.

| Variable | Purpose |
|---|---|
| PULSE_TARGET_PORT | PulseDB native TLS loopback port |
| PULSE_TARGET_CERT | Path to the pinned public server.der |
| PULSE_TARGET_USER | Account allowed to create the database and tables, write and verify rows |
| PULSE_TARGET_PASSWORD | PulseDB password |

```sh
node tools/postgresql/import.mjs imported_snapshot
```

The importer refuses an existing database or a source with inaccessible tables or active row filtering. It streams ordinary tables through a cursor, using ONLY for each physical table to avoid double counting inheritance or partition descendants. Each target batch has at most 128 rows and 3 MiB of encoded row content. A larger row stops the import. Source fetch size adapts between 1 and 128 rows. Large values can still require substantial memory. The read-only transaction stays open throughout the transfer. Plan for source snapshot retention, statement timeouts and target disk space.

Every batch is read back in key order and compared field by field. Each table count is checked separately. Inspect `SELECT id,metadata FROM imported_snapshot.pulse_manifest WHERE id='complete'` before using the database. Per-table manifest entries record original names, type names, key positions, mapped column names and counts. A missing completion entry means **incomplete**. After a lost reply check for that entry before retrying. Partial target writes persist and there is no automatic deletion or resume. Use another fresh database for a retry.

## Mapping and limits

- Ordinary tables become lower-case schema_table names. Names outside the supported alphabet receive generated identifiers and collisions receive suffixes.
- A single integer or UUID primary key retains its role. Other key shapes use a synthetic BIGINT pulse_row_id. Original key columns remain present. Synthetic IDs are local to this snapshot.
- Integers including signed BIGINT, booleans, UUIDs, dates, timestamps, bytea, SQL NULL and required columns have native mappings. Timestamp output uses UTC for timestamptz. Binary data uses base64.
- Other values use PostgreSQL text output. This preserves decimal digits, JSON text, arrays and enum labels without passing them through floating-point conversion. Target sorting and operations on text may differ from the original types.
- This is a data snapshot. It does not reproduce secondary indexes, foreign key enforcement, unique constraints beyond the mapped primary key, defaults, generated expressions, sequence state, views, materialized views, foreign tables, large-object catalogs, triggers, functions, roles, RLS or ongoing changes. Review the manifest and rebuild required behavior before cutover.

## Synthetic verification

Install dev dependencies with `npm ci --prefix tools/postgresql --ignore-scripts`, then run the test with the release executable.

```sh
node tools/postgresql/test.mjs target/release/pulsedb --scale
```

The test uses disposable local PGlite and PulseDB instances. It exercises empty tables, duplicate rows, composite keys, quoted names, numeric precision, binary and large fields, failed verification and refusal to overwrite. The optional scale workload adds 250,000 synthetic rows with an 800-character body each. On one Windows x64 release run, five tables and 250,274 rows transferred in 1,959 verified batches in 29.238 seconds. Timing includes target schema creation, transfer and readback, and excludes source generation. Networked PostgreSQL performance will vary.

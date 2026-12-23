# PostgreSQL snapshot transfer

The Node.js 22+ client reads a PostgreSQL source and can populate a **new** database or add tables to an existing database on a local PulseDB server. It works independently of the Rust engine build. The test-only PostgreSQL runtime is excluded from a production install.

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

After restarting the target, rerun the catalog and count checks with only the target credentials configured.

```sh
node tools/postgresql/import.mjs imported_snapshot --verify
```

Use an idle target. This checks format 2 manifests, mapped fields and sizes, required columns, defaults, translated checks, generators, enum labels, primary, unique and foreign keys, secondary index coverage and row counts. It reads up to 10,000 manifest records and rejects incomplete totals. It does not reconnect to PostgreSQL, compare individual values again, or detect edits that leave counts and schema unchanged.

By default the importer refuses an existing database. To add new tables only, use `node tools/postgresql/import.mjs existing_name --existing`. All mapped table names and pulse_manifest must be unused. Existing grants may make imported records visible. Back up before starting. Neither mode merges rows or overwrites tables. Both refuse a source with inaccessible tables or active row filtering. It streams ordinary tables through a cursor, using ONLY for each physical table to avoid double counting inheritance or partition descendants. The target must support compact bulk inserts. Each write batch has at most 1,024 rows and 3 MiB of encoded row content. Ordered verification reads remain capped at 128 keys. A larger row stops the import. Source fetch size adapts between 1 and 128 rows. Large values can still require substantial memory. The read-only transaction stays open throughout the transfer. Plan for source snapshot retention, statement timeouts and target disk space.

Every batch is read back in key order and compared field by field. Each table count is checked separately. Inspect `SELECT id,metadata FROM imported_snapshot.pulse_manifest WHERE id='complete'` before using the database. Per-table manifest entries record original names, type names, key positions, mapped column names and counts. A missing completion entry means **incomplete**. After a lost reply check for that entry before retrying. Partial target writes persist and there is no automatic deletion or resume. Use another fresh database for a retry.

## Mapping and limits

- Ordinary tables become lower-case schema_table names. Names outside the supported alphabet receive generated identifiers and collisions receive suffixes.
- Integer, UUID and text primary keys retain their declared order, including composite keys. A table without a primary key receives a local BIGINT pulse_row_id. Keys are limited to 32 components and 1,024 encoded bytes. Unsupported primary or unique key shapes stop the import.
- PostgreSQL numeric maps to native decimal. The importer sends exact number tokens. Use the Node pool option `losslessNumbers: true` to read fractions and integers beyond the driver bigint range as JSON.rawJSON values. The original token is in `.rawJSON`. Fixed decimal precision and scale are checked when representable. SUM and AVG still have a smaller arithmetic range than storage. Nonfinite numeric values fail the copy.
- JSON and JSONB map to native JSON. This preserves parsed values, without whitespace, duplicate object keys or original key order. A companion boolean distinguishes top-level JSON null from SQL NULL on nullable columns. Required columns containing top-level JSON null currently fail validation. Reserved PulseDB fields and oversized rows can also stop the transfer.
- Finite floats, integers including signed BIGINT, booleans, UUIDs, dates, timestamps, bytea, SQL NULL and required columns have native mappings. Timestamp output uses UTC for timestamptz. Binary data uses base64. Arrays and enum labels use PostgreSQL text output.
- Plain unique keys, supported partial unique predicates (boolean fields or equality to a boolean or simple enum literal) and column indexes are rebuilt. PulseDB can share one physical index for multiple uses. Original names, access methods, collation, sort direction, INCLUDE columns and expressions are catalog metadata. PulseDB equality and ordering apply. Nonunique expression indexes are recorded only.
- After copying rows the administrator operation `bind_foreign_keys` validates existing references and builds any missing child indexes before publishing the constraints for one table. This supports cycles and references to ordinary unique keys. MATCH SIMPLE skips tuples with a null component. DELETE CASCADE, SET NULL and RESTRICT are supported. NO ACTION maps to RESTRICT. Deferred, SET DEFAULT and non-simple references stop the import. ON UPDATE CASCADE uses [PC14 key moves](../../docs/migrations.md#row-rules-and-generated-values). ON UPDATE SET NULL and SET DEFAULT stop the import.
- The manifest keeps constraint and index definitions, trigger definitions and bodies, defaults, enum labels, sequence information and view definitions. Treat these records as confidential source code. Trigger programs, generated column expressions and views remain inert. The importer does not reproduce roles, RLS, general routines, materialized view contents, foreign tables, large-object catalogs or ongoing changes. Review the manifest and port application behavior before enabling writes.
- New imports activate enum label restrictions, supported literal defaults, UTC date and timestamp generators and UUID generation. Integer serial and identity defaults use a local by-default counter seeded by the highest positive imported value. Review sequence ownership before allowing writes. Shared sequences, source positions, custom increments, deleted high values and GENERATED ALWAYS semantics are not preserved. Multiple identities on one table stop the import.
- The [translator](rules.mjs) recognizes a subset of CHECK expressions including comparisons, null tests, membership, length, selected JSON array predicates and bounded regular expressions. PulseDB comparison, regex and Unicode semantics apply. Compare `activeChecks` with `checks` and inspect `otherDefaults` for unmapped expressions. Unsupported syntax stays in metadata. Invalid translated rules or violating rows stop the copy. Existing snapshots retain their previous rules.
- Set `PULSE_PROGRESS=1` for aggregate phase and table counters. A completion record certifies the mapped snapshot and successful binding. It does not certify PostgreSQL application compatibility.

## Synthetic verification

Install dev dependencies with `npm ci --prefix tools/postgresql --ignore-scripts`, then run the test with the release executable.

```sh
node tools/postgresql/test.mjs target/release/pulsedb --scale
```

The test uses disposable local PGlite and PulseDB instances. It exercises empty tables, duplicate rows, composite keys, alternate-key cascades, partial uniqueness, quoted names, numeric precision, binary and large fields, failed verification and refusal to overwrite. The optional scale workload adds 250,000 synthetic rows with an 800-character body each. Before compact writes, two Windows x64 PC14 release runs transferred seven tables and 250,277 rows in 1,961 verified batches in 23.868 and 23.902 seconds (about 10,480 rows/s). See [compact migration measurements](../../benchmarks/ingest.md) for the updated write path. The small relational fixture included two active checks, an enum, a generated timestamp and a cascading update. Timing includes target schema creation, transfer, readback and constraint binding. It excludes source generation and offline checkpoint checks. The volume table is keyless, so this measures bulk transfer with a small relational fixture. Networked sources and heavily indexed tables will have different costs.

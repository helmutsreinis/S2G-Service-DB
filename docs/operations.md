# Operations and API reference

See the [checkpoint compatibility and recovery guide](pc17.md) for the PC18 view catalog, interrupted checkpoint cleanup and power-loss test limits.

See [tenant access and auditing](security.md) for tenant and column rules, scoped service keys, timed grants, session invalidation, permission previews and audit queries. Upgrade all readers and keep a verified backup before enabling these controls.

## Listeners and login

`pulsedb serve PATH [native-port] [http-port]` binds both listeners to 127.0.0.1. Zero requests an available port. Use the printed addresses. Native TLS clients trust only the current `PATH/server.der` and check the localhost server name. Protect the file against substitution. The server accepts at most 128 native sockets. Authentication has four concurrent worker permits. A native frame has a four-byte big-endian size followed by at most 4 MiB of JSON. The first frame supplies version 1, user and password. Later frames pair a request number with a command. Use the [Rust client](../src/net.rs) for framing, timeout handling and typed `get`.

By default the native server generates a fresh localhost identity on each launch. For stable pinning, provision a self-signed localhost server certificate with a localhost DNS subject alternative name and a matching unencrypted PKCS#8 private key. Set `PULSE_TLS_CERT_DER` and `PULSE_TLS_KEY_DER` to **paths** to those two DER files. Keep the key outside the store and source tree with access limited to the service account. Configure a fixed native port when reusing an existing pool. The server requires both files together and publishes its public certificate by atomic replacement. To rotate, stop the server, replace the pair, restart and distribute the new trusted pin. Recreate clients with the new pin. HTTP tokens still expire on restart. On Windows, if normal replacement fails with access denied, the server tries POSIX replacement semantics on the open temporary certificate. Existing readers keep their previous snapshot. Filesystems or exclusive handles that block both methods still prevent startup. The server never truncates an active pin in place.

Local HTTP accepts Host localhost or 127.0.0.1. Browser Origin must match. GET /health returns ready. POST /login accepts a JSON object with user and password. Send the returned token as an Authorization Bearer header on POST /api and /mcp. POST /api returns an object with ok or error. Log out with the logout operation. Credentials should be provided by a private client, never embedded in URLs, scripts, transcripts or connection profiles. The management console stores its token in memory. HTTP is for a trusted local machine only.

### Login limits and revocation

The native and HTTP login messages have a 4 KiB limit. The embedded engine tracks failures and in-flight verification attempts in a shared 30-second window for each open store. Five reservations for a normalized account or 64 across the store block another verification until a slot is free. A successful login releases only its own slot. Timeouts use the local monotonic clock. The counters clear when the store closes. The network layer runs four password checks concurrently and allows up to 64 waiters for three seconds. Saturation returns `LOGIN_BUSY` on native TLS or HTTP 503 with the same error code. Back off with jitter before another login. Treat `DENIED` as a refusal, never a request to retry. Unknown and inactive accounts use the bootstrap verifier for a dummy check and receive the same denial as a wrong password.

Administrators can invalidate an account’s existing sessions without changing its password.

```sql
ALTER USER editor REVOKE SESSIONS
```

The equivalent command is `{"op":"revoke_sessions","user":"editor"}`. It must run outside a transaction. The new account generation is durable. Existing sessions fail subsequent commands, including commits of staged transactions. Reconnect with the current credentials to start a new session. This does not cancel already running commands or forcibly close sockets. A revoked HTTP token can still occupy a slot until logout or expiry. Use disable or password rotation if credentials might have been disclosed. The rate window can also temporarily block legitimate users. Keep the listeners local.

## Integer adjustments

Use `UPDATE telemetry.counters SET samples=samples+@amount WHERE id=@id` or send `{"op":"increment","table":"telemetry.counters","id":4,"column":"samples","amount":3}`. The indexed form accepts a complete `by` key. A positive signed integer is required. The target must be a readable, writable non-key INT or BIGINT. A missing, invisible or null counter affects zero rows. Overflow rejects the entire write. Include a stable operation ID when retrying an adjustment.

For a conditional state transition, put a guard on the expected state before the update in the same [atomic batch](#atomic-batches). For example, guard a job on `{"state":"ready"}` and update it to `{"state":"running"}`. Only one claimant can succeed while the state remains running.

## Guarded stock updates

```sql
UPDATE market.stock SET available = available - @qty
WHERE id = @key AND available >= @qty
```

This form supports one non-key INT or BIGINT column, a primary key or complete composite index equality and a positive integer amount equal to the threshold. Both read and update rights are required. The JSON command is `{"op":"decrement","table":"market.stock","id":4,"column":"available","amount":1}`. Autocommit evaluates under the writer and returns `{"affected":1}` on success or `{"affected":0}` for missing, hidden, null or insufficient stock. It accepts a native operation_id for replay subject to normal receipt retention.

See the [stock benchmark](../benchmarks/stock.md) for a direct comparison. Keep stock, lines, order and payment intent in one explicit transaction for checkout. Abort the transaction on zero affected rows. A concurrent change can still return CONFLICT at commit. Reconcile UNKNOWN through the order key. For a fixed set of writes, use an [atomic batch](#atomic-batches). General expressions and arbitrary predicates remain unsupported.

Row inserts now distinguish DUPLICATE_KEY (primary or unique), FOREIGN_KEY (missing parent) and NOT_NULL (missing or null required field). Missing primary keys and malformed requests remain INVALID. Restrictions that hide key conflicts still return DENIED.

## Connecting a website

For a .NET 10 backend, use the [typed client or ADO.NET provider](../drivers/dotnet/README.md). Both use the native TLS listener and a trusted DER certificate. Keep database credentials on the server. The optional C# webhook example runs separately.

Keep the database on the development host. The browser calls the website's own backend. Have the backend authorize the visitor and execute a specific operation such as fetching one product by ID. Keep database credentials, tokens and arbitrary SQL out of the browser. The console and database listeners are local development tools.

* **Rust** uses [`pulsedb::net::Client`](../src/net.rs) with the default `network` feature. Connect with the native socket address, trusted `server.der` bytes, user and password. Use `client.sql(...)` with bound parameters or `client.get(...)` by primary key. See the [complete TLS example](../examples/pipeline_tls.rs) for connection setup. A Rust application can also own the store directly with the [embedded API](../examples/embedded.rs) when no server has it open.
* **Node.js and Next.js** backends can use the [native TLS driver](../drivers/node/README.md) with a pinned server certificate, bound SQL parameters and exclusive transaction sessions. The separate HTTP example below uses unencrypted loopback HTTP for trusted local development. PulseDB has no Prisma connector, PostgreSQL or MySQL wire interface.

The [Node.js example](../examples/website.mjs) needs Node 22 and no extra packages. Create a separate `catalog_reader` account with only `GRANT R ON Retail.Products TO catalog_reader` using the account instructions below. Supply its password privately and use the HTTP port printed by the server.

```js
import {connectCatalog} from "./examples/website.mjs";

const catalog = await connectCatalog({
  port: Number(process.env.PULSE_HTTP_PORT),
  user: "catalog_reader",
  password: process.env.PULSE_CATALOG_PASSWORD,
});
try {
  console.log(await catalog.product(42));
} finally {
  await catalog.close();
}
```

The example binds an integer ID and returns only the product ID and name, or `null` if missing. The account's read grant covers the whole table. Column selection limits this example's response only. Scope any session reuse to the same trusted identity and close it on shutdown. Sessions expire after an hour. This example has no pool or automatic renewal.

To use `await catalog.productViaProcedure(42)`, an administrator must also run these commands on the seeded example store.

```sql
CREATE PROCEDURE retail.find_product(@key) AS BEGIN SELECT id,name FROM retail.products WHERE id=@key; END
GRANT EXECUTE ON PROCEDURE retail.find_product TO catalog_reader
```

The call still requires read access on the products table. It also writes an audit entry. The example verifies the returned ID and projects the two public fields again before handing them to the application.

Run `node tests/website.mjs target/release/pulsedb` (append `.exe` on Windows) to start an isolated test server, set up the reader and check access before and after the grants. The test also checks revocation, sign-out and invalid input.

## Statement cancellation

In **Query**, start a statement and use **Cancel statement** while it is running. Cancellation discards the entire active transaction, including earlier private statements. Wait for the original result. A successful statement may already have crossed the commit boundary. Start a new transaction after `CANCELLED`.

For CLI, native and HTTP commands, supply an optional `statement_timeout_ms` from 1 to 86,400,000, an optional fresh `statement_id`, or both. The deadline starts when the engine begins the command, including time in the writer queue. Transport, session-lock wait and response time have separate limits. Use a random ID of 16–96 ASCII letters, digits, hyphens or underscores for each attempt. The server tracks at most 512 simultaneous named statements per store and rejects a duplicate active ID in the same scope.

```json
{"op":"sql","sql":"SELECT COUNT(*) AS n FROM retail.orders","statement_timeout_ms":5000,"statement_id":"aafce482-0865-4211-84ac-2cb1b8c5f893"}
```

To interrupt the example, send the command below while it runs. A short query may finish first. HTTP clients can use the same bearer token. Native clients use another authenticated connection because a connection processes one request at a time. The Rust client also provides `control.cancel_statement(id).await?`.

```json
{"op":"cancel","statement_id":"aafce482-0865-4211-84ac-2cb1b8c5f893"}
```

A cancellation can target only the same store, account, credential generation and agent mode. The server returns `{"cancelled":false}` for missing, foreign, already cancelled or sealed statements. A true result means the cancellation request won the race. Wait for the executing connection to report the final result and release its snapshot. The registration ends with the command. Keep the durable `operation_id` and original `operation_seq` stable when retrying a mutation. Give the retry a fresh statement ID. Statement options are excluded from receipt matching.

For embedded Rust, pass a single-use [Statement](../src/statement.rs) to `Session::run_cancellable`. A second thread may call `cancel()` on a clone or the caller can set a deadline.

```rust
use pulsedb::{Result, Session, Statement};
use std::time::Duration;

fn count(session: &mut Session) -> Result<serde_json::Value> {
    let statement = Statement::with_timeout(Duration::from_secs(5))?;
    let request = serde_json::json!({"op":"sql","sql":"select count(*) as n from retail.orders"});
    session.run_cancellable(request, &statement)
}
```

Cancellation is cooperative. It is checked during query scans, joins, index builds, change reads, cascades, staging and event generation. A lock wait, blocking I/O, password hash or individual sort can delay the response. A queued write retains its FIFO position until the coordinator checks it. A pipeline contains independent commits. Pipelines, checkpoints and reclamation reject statement controls. Disconnecting alone cannot establish rollback. If the reply is lost, follow [safe retries](#history-limits-and-safe-retries).

## Graceful shutdown

Finish or roll back open transactions, then use Ctrl+C or send SIGTERM on Unix. A process supervisor may set `PULSE_SHUTDOWN_STDIN=1` before launch and send the nine bytes `shutdown\n` on a private stdin pipe. This option is off by default. EOF alone does nothing. Wait for process exit before reopening the directory.

1. The server closes command admission. New engine commands receive `SHUTTING_DOWN` or the transport closes. Idle native clients, including unfinished handshakes, release their connections.
2. Admitted commands finish. Active webhook attempts finish under their request deadlines and persist their acknowledgments. Unclaimed work and retry schedules remain in the durable queue for restart. Uncommitted private transactions disappear with their sessions.
3. HTTP allows up to 30 seconds for connections to drain. The server separately waits for admitted engine work even if the HTTP caller has disconnected. Existing native response writes have a 30-second deadline. There is no forced storage cutoff.
4. The final WAL flush must succeed. A halted log or failed final flush reports an error and the process exits unsuccessfully. After an interrupted exit reconcile unknown operations on reopen.

Embedded hosts can call `Database::stop_admission()` from a coordinator, then `Database::shutdown()` on a blocking thread. Shutdown is irreversible for this handle and its clones. Keep an async runtime driving any dispatcher until it finishes. Drop all sessions and handles to release the file lock.

## Query and command surface

Use qualified database.table names or select a database with USE. Identifiers are case-insensitive ASCII letters, digits and underscore, up to 100 characters. Text literals use single quotes with doubled quotes inside. Bind values with @name and a JSON parameters object. Send one statement per request.

| Area | Supported subset |
| --- | --- |
| Catalog | CREATE DATABASE, USE, CREATE TABLE, CREATE COLLECTION, CREATE INDEX, SHOW TABLES |
| [Views](#native-sql-views) | CREATE VIEW, SHOW VIEWS, DESCRIBE VIEW, DROP VIEW and read-only views in FROM or JOIN |
| Columns | INT, BIGINT, BOOL, BOOLEAN, DECIMAL up to 28 declared digits, DOUBLE, VARCHAR, TEXT, JSON, base64 BINARY and BLOB. DATE, DATETIME, TIMESTAMP and UUID are strings without semantic validation. |
| Constraints | Single and composite primary, unique and foreign keys, NOT NULL, CHECK, enums, generators and [cascading key updates](migrations.md). |
| Reads | SELECT, dotted JSON fields, AS aliases, up to seven INNER or LEFT joins with [compound conditions](optimizer.md#compound-joins-and-predicate-pushdown), WHERE comparisons with AND and OR, IN lists, IS NULL, IS NOT NULL, GROUP BY, COUNT, SUM, AVG, MIN, MAX, [ORDER BY and computed columns](#computed-columns-and-sorting), LIMIT, OFFSET, HAS_ROWS(*), SUM_ZERO and EXPLAIN SELECT. Qualify both sides of a join and project explicit fields. |
| Writes | Single-row and multirow INSERT, [UPSERT, ON CONFLICT and BULK INSERT](ingest.md), INSERT DEFAULT VALUES, UPDATE and DELETE using primary-key or complete composite index equality, [bounded set writes](#bounded-set-writes), EXPLAIN DELETE, BEGIN, [savepoints](#savepoints), COMMIT and ROLLBACK. |
| Access | CREATE USER, ALTER USER, CREATE ROLE, GRANT, REVOKE, DENY, REVOKE DENY, SHOW USERS, SHOW GRANTS and SHOW EFFECTIVE PERMISSIONS. |
| Delivery | CREATE WEBHOOK for the local destination, SHOW WEBHOOKS and structured pause and resume. |

The default ordinary read limit is 1,000 rows and the maximum is 10,000. The join budget is one million candidate pairs. The planner costs equality probes, composite membership, integer ranges and scans. It estimates one row per fully bound unique key. [Prepared SELECTs](ingest.md#prepared-statements) can reuse an access path within a session. See [compound filters and indexed EXISTS](optimizer.md) for supported disjunctions and correlation. MySQL protocol compatibility remains unavailable.

### Computed columns and sorting

An ordinary SELECT can order by a readable source column without returning it. Output aliases take precedence. An unknown or restricted sort column fails even on an empty result. For DISTINCT and grouped results, order by an output column or alias.

```sql
CREATE TABLE shop.categories (id INT PRIMARY KEY, title TEXT);
CREATE TABLE shop.items (
    id INT PRIMARY KEY,
    cat INT REFERENCES shop.categories(id) ON DELETE CASCADE,
    price DECIMAL(10,2), stock INT, label TEXT
);

SELECT id, price * stock AS inventory_value,
       COALESCE(label, 'Untitled') AS display_name,
       CASE WHEN stock IS NULL THEN 'unknown'
            WHEN stock = 0 THEN 'empty'
            ELSE 'available' END AS status
FROM shop.items ORDER BY price DESC, id;

SELECT cat FROM shop.items GROUP BY cat HAVING COUNT(*) > 1;
SELECT cat, SUM(price * stock) AS inventory_value
FROM shop.items WHERE price * stock > 5 GROUP BY cat;
UPDATE shop.items SET price = price * 2 WHERE cat = 1 AND stock = 0;
```

Inline REFERENCES in CREATE TABLE uses the same foreign-key validation and delete and update rules as a table-level definition. Specify the parent column explicitly. For a composite foreign key, use a table-level constraint.

Ungrouped projections, SET assignments, the left side of WHERE comparisons and the arguments of SUM, SUM_ZERO, AVG, MIN and MAX support parentheses, unary minus, addition, subtraction, multiplication, division and remainder. Arithmetic uses checked decimal operations. NULL propagates, division by zero fails, and numbers must fit the engine's decimal arithmetic range. Use AS to name expressions. Otherwise Studio receives names such as `expr1` based on position. Both searched CASE and simple CASE (`CASE cat WHEN 1 THEN 'tools' ELSE 'other' END`) evaluate only the chosen result. A missing ELSE yields NULL. COALESCE stops at the first non-null argument. The engine checks read permission on every referenced column before scanning.

### Database-generated versions

```sql
CREATE TABLE inv.lines(site int, code text, qty int, v bigint GENERATED ALWAYS AS ROWVERSION, PRIMARY KEY(site,code));
INSERT INTO inv.lines(site,code,qty) VALUES(1,'A',5) RETURNING v;
UPDATE inv.lines AS l SET qty=4 WHERE site=1 AND code='A' AND v=@expected RETURNING v;
```

Declare one dedicated non-null version at table creation or add it to an existing table with `ALTER TABLE inv.lines ADD COLUMN v BIGINT GENERATED ALWAYS AS ROWVERSION`. Use `ADD COLUMN IF NOT EXISTS` for an idempotent retry with the same definition. A plain BIGINT is a different definition. The migration assigns 1 through N in lexical primary-key order and publishes the rows and schema together. This rewrites the table once, needs space for a private overlay and repeats on WAL replay until a checkpoint. Concurrent changes to the target may force a retry. The table counter survives checkpoints and WAL recovery. Each inserted or updated row reserves a positive token, even on an unchanged assignment. Gaps and out-of-order commits are expected. Recovery resumes above the highest committed token. Discard tokens from aborted transactions. Dropping and recreating the table resets the counter. Never supply the generated value as an assignment. Upgrade every reader and writer before using this schema.

Single inserts and aliased updates can return the generated column with read permission. The response includes `version` and an insert also returns `id`. An update matching no rows returns only `affected: 0`. Multiple matches with RETURNING abort the statement. Use every key column and the original token to guard an update or delete. A versioned transaction can revalidate across unrelated table writes. Updates of separate existing rows can also merge on versioned tables. A stale row, conflicting identity, key or relationship changes, or a schema or permission change can still cause CONFLICT. Upgrade all readers and writers before allowing out-of-order version reservations. Older servers expect sequential WAL tokens.

### Online version backfills

An administrator can run the following native command outside a transaction.

```json
{"op":"start_alter","sql":"ALTER TABLE inv.lines ADD COLUMN IF NOT EXISTS v BIGINT GENERATED ALWAYS AS ROWVERSION","online":true,"batch_size":128}
```

Admission installs the column and the job together. Each batch of 1–512 keys commits its versions and cursor together. Existing rows initially read as zero. A foreground writer assigns a positive version, which the worker preserves. Backfill itself does not emit business change events. The default batch size is 128. Add `max_batches` to stop after a positive number of batches. The job reports `interrupted` while paused or awaiting a worker. Continuous jobs qualify for [automatic startup recovery](migrations.md#resuming-a-job-after-restart). Explicit batch limits disable recovery until an unbounded resume. Read `schema_job` with its numeric `job` ID, then send `resume_job` with the same ID to continue. The `catch_up_rounds` field counts committed batches, including any final empty batch.

The original owner must still have administrative access with the same account generation, schema epoch and policy revision. A worker failure leaves durable progress available for retry. Cancellation through `cancel_schema` ends the job and retains the column and any stamped rows. If the job is cancelled or its epoch becomes stale, cancel the stale request if necessary and submit a fresh online request with IF NOT EXISTS. It rescans the keys and skips positive tokens. Complete the job before other column edits or indexing the version column. Ordinary ALTER and EF migrations retain their atomic behavior.

### Bounded set writes

A single non-key equality, range or OR predicate can select multiple rows without a table alias. For example, `UPDATE shop.items SET stock=0 WHERE cat=1` and `DELETE FROM shop.items WHERE cat=1` affect each matching item. Primary-key equality keeps the point-write path. A conjunction such as `WHERE cat=1 AND stock=0` uses the set executor when no index covers that exact column set. An exact compound index lookup still rejects ambiguous matches. Use an AS alias to request set semantics regardless of the index, or to opt into ALL. This example assumes a stock table with a single primary key, a bin column, a quantity and an application-managed version number.

```sql
UPDATE inv.stock AS s SET qty=@new_qty, version=s.version+1
WHERE s.id=@id AND s.version=@expected;
DELETE FROM inv.stock AS s WHERE s.binid=@retired_bin AND s.qty=0;
```

Supply a WHERE predicate or explicitly append ALL to affect all visible rows. The engine selects up to 1,025 qualifying keys on one snapshot before writing. It refuses more than 1,024 matches and limits repeated assignment data to 16 MiB. The result field `affected` counts matching roots, including unchanged values. A zero count can indicate a missing row or a stale version. SET expressions read the same original values for all assignments. The existing integer increment and guarded decrement commands retain their special checks. Division by zero, overflow, key edits and incompatible result types fail. Subqueries and joins in mutations remain unsupported. Table read and mutation grants, column rights, tenant restrictions and normal delete protections still apply. Failed statements abort the transaction. Existing single-key SQL retains its previous semantics.

For larger writes, opt into one batch at a time with LIMIT 1–1024 on tables with a single INT or BIGINT primary key. PulseDB processes keys in ascending order. Each call returns `affected` and `last_key`. The latter is null on an empty batch. Without LIMIT the original all-or-error bound applies.

```sql
UPDATE shop.items SET price=price*2 WHERE cat=@cat LIMIT 500;
UPDATE shop.items SET price=price*2 WHERE cat=@cat AND id>@last_key LIMIT 500;
```

Run the first statement once. Repeat the second with the previous successful response's key until a batch affects fewer than 500 rows. Use the same approach for DELETE. Keep other writers paused for a stable population. Separate autocommits can leave earlier batches applied. Use a single transaction within the transaction budget for atomic changes. If a response is lost, check what committed before repeating a non-idempotent update.

Eligible positive OFFSET queries ordered by a projected INT or BIGINT primary key use `persistent_rank` when available. Tables with such keys can also use `secondary_rank` for single-column indexes on required INT or BIGINT fields. Conjunctions of equality or range comparisons to integer values on the same ordering column support rank bounds in either direction. A range boundary requires reading at most one group of keys per endpoint. Disjunctions, joins, scoped access and cursors use the general planner. Starting at 4,096 rows, the engine maintains signed digit counts by lexical key range. A range splits above 512 keys. Inserts and deletes update the counts in the same snapshot as the rows. Checkpoints persist the directory and upgrade eligible older tables. The directory scan scales with the number of ranges. Matching ranges read up to 512 keys each and only page rows are materialized. Both sort directions work. The directory is dropped below 2,048 rows or when another split would exceed 32,768 ranges per directory. Fresh builds cover up to 8,388,608 rows. Without it, `integer_page` partitions up to 65,536 keys and `integer_rank_page` uses up to two scans above that threshold. Other shapes use the general planner. SUM_ZERO returns zero for empty or all-null inputs, preserving LINQ Sum semantics without changing SQL SUM.

For eligible composite primary keys or secondary indexes on two to four required INT or BIGINT columns, `composite_rank` maintains a second ordering of signed tuple keys. Secondary indexes require a single integer primary key, which breaks ties. Use positive OFFSET and projected ordering columns in index order. Each column can be ascending or descending. At each direction change the engine reverses traversal within matching prefixes. It counts qualifying entries to discard earlier groups while retaining blocks that could share the destination prefix. Equality-bound leading terms can be omitted. Conjoined integer equalities and ranges may filter multiple components. The directory skips whole matching or excluded blocks when possible and reads keys for ambiguous blocks. A filter on a trailing component alone may scan most keys. Other query shapes can fall back to ordinary sorting.

New composite directories use a signed length and variable-width digits per integer, with 1 to 12 bytes per component. The next checkpoint that creates a generation converts existing fixed-width composite ranks automatically. A checkpoint that finds the same active sequence is a no-op. The writer streams converted keys into new pages, translates the sparse fences and carries concurrent writes across the switch. Readers pinned to older generations keep the old pages. Even incremental checkpoints rewrite each legacy directory once, so allow temporary disk space and extra I/O. Inspect `write_stats.pages.legacy_composite_ranks` for the remaining count and `write_stats.checkpoint.pages.compacted_ranks` for the last checkpoint. Reclamation releases older files after retention and reader pins allow it. Mixed ordering shares the same directory. Allow extra disk, checkpoint space and write memory for the ordered keys alongside equality postings. Upgrade all binaries together and use the pre-upgrade backup for downgrade. Eligible tables start at 4,096 rows. Existing large tables can build missing directories on checkpoint. Back up before upgrading. Older binaries may be unable to read checkpoints with companion pages or WAL entries that change job recovery mode.

When concurrent transactions update different existing rows, commit checks the entire affected unique tuple against current data and earlier writes in the transaction. A competing claim can cause CONFLICT. Primary-key, relationship and generation dependencies still limit which changes can merge.

### Studio value search, SQL impact and data generation

The following authenticated reads require autocommit and a non-agent session. All accept the standard cancellation and timeout options. Protected stores audit reads and recheck permissions before returning results.

```json
{"op":"search_values","table":"retail.orders","term":"Rīga","case_sensitive":false,"exact":false,"limit":100}
{"op":"sql_impact","sql":"UPDATE retail.orders SET status=@status WHERE id=@id","params":{"status":"Shipped","id":11}}
{"op":"generate_rows","table":"retail.orders","count":5,"seed":42,"rules":{"status":{"mode":"fixed","value":"Pending"},"attachment":{"mode":"null"}}}
```

`search_values` scans one readable table or collection. Studio enumerates visible tables and combines the replies. The literal term must be 1–512 UTF-8 bytes. The result includes `pk`, `hits` and `truncated`. Each hit contains the path, a highlighted excerpt split into `prefix`, `match` and `suffix`, and the JSON-encoded key when readable. The default and maximum limit is 100 scalar matches. The hit payload is bounded to 1 MiB per table.

`sql_impact` accepts one supported UPDATE or DELETE. The engine binds the SQL normally and evaluates the mutation on a private snapshot. It skips publication, event delivery and shared version reservations. The reply includes the snapshot sequence, direct match count and rows with key, table, direct or related status, effect and field changes. Keys and field values use JSON text to preserve numeric precision. A missing field is encoded as JSON null while a stored null is the string `"null"`. Generated versions are flagged. The command fails if the complete review would exceed 500 rows or 2 MiB. This read supplies no execution token or guarantee about a later commit.

`generate_rows` requires full read and insert access to a typed table, a count of 1–64 and an unsigned 32-bit seed. It returns `table`, snapshot `sequence` and the validated insert inputs in `rows`. The inputs are limited to 1 MiB. The server validates the rows in order on a private snapshot, including checks and uniqueness within the batch. It leaves generated values and scoped tenant labels to the actual insert. Automatic references require read access to the referenced columns and sample up to 64 visible parent tuples per foreign key.

Omit a column for automatic generation. Supported rules include `{"mode":"fixed","value":12}`, `{"mode":"sequence","start":100}` for integers, `{"mode":"pattern","text":"sku-{n}"}` for text (1-based counter, 512-byte pattern limit), `{"mode":"default"}` for declared defaults and `{"mode":"null"}`. Use a separate versioned `atomic` request to commit reviewed rows. Preview does not reserve keys.

### Filters and execution measurements

```sql
SELECT id FROM demo.events WHERE n BETWEEN 10 AND 20 AND label LIKE 'LV%';
SELECT id FROM demo.events WHERE id IN (SELECT event_id FROM demo.flags WHERE active=true);
EXPLAIN ANALYZE SELECT id FROM demo.events WHERE n BETWEEN 10 AND 20;
```

BETWEEN includes both bounds. LIKE and NOT LIKE match the entire string case-sensitively. A percent matches any sequence and an underscore matches one Unicode scalar. A backslash escapes the next character. Null values match neither form. Use equality for an exact country code. Up to eight patterns of 1,024 bytes each are accepted subject to the regex compilation budget.

ILIKE and NOT ILIKE use Unicode case-insensitive regex matching. Both pattern operators accept an explicit `ESCAPE '\'`. Database-specific collations and other escape characters are unsupported.

### Automation SQL subset

The [automation tests](../tests/automation_sql.rs) cover simple lowercase quoted identifiers in SELECT and basic INSERT, UPDATE and DELETE. The following forms have narrower semantics than PostgreSQL.

* One nonrecursive WITH query can project named columns from one table with a filter. The outer query can reference only projected columns. Specify columns explicitly.
* One ungrouped COUNT accepts FILTER (WHERE ...). The filter is combined with the statement predicate and applies only to that single aggregate.
* ROW_NUMBER() OVER (ORDER BY column) supports one sort column with optional ASC or DESC and one window per buffered statement. Use an unambiguous key for reproducible numbering. Output follows rank order. An explicit outer ORDER BY must use the rank alias ascending.
* `configuration::jsonb ? 'example'` parses up to 1 MiB of JSON text per value. It tests a top-level object key, string array member or scalar string. Malformed JSON raises an error. This operator does not add a JSONB storage type or JSON indexes.

A SELECT can use one single-column IN subquery per level, nested up to three levels. Every level uses the same snapshot with independent access checks. Each inner result must fit 65,536 rows within 8 MiB and the configured result ceiling. Overflow fails the statement. Subqueries and set operations are excluded from read_batch.

EXPLAIN ANALYZE executes a SELECT within its normal result budget and returns the plan with actual_rows. Human administrators also see elapsed_us, outer records visited and join_candidates. Plain EXPLAIN skips execution, using an empty membership set for subquery planning. Mutation analysis is rejected.

[Restricted stored procedures](#restricted-stored-procedures) support explicit grants, one atomic call and an optional final point read. User-defined functions, procedural triggers, `EXEC` and persistent prepared statements are unavailable. The internal `execute` operation consumes an approved deletion plan.

Use `SELECT id FROM telemetry.samples WHERE sensor IN (7, @second, 19) ORDER BY id` with 1–128 literals or scalar parameters per list. Bind integer, boolean or text values matching the column type, with strings up to 32 KiB. Duplicate keys produce no duplicate rows. Null never matches. Without ORDER BY the result order is unspecified.

An indexed IN plan opens one probe at a time for distinct non-null keys. It can use the primary key, a single secondary index or one IN column plus equality on every other column of a composite index. The list column can be anywhere in the key. Additional predicates still run after lookup. No Cartesian expansion of lists is attempted.

### Paging and streaming exports

For pull-based reads beyond the ordinary SQL row limit, use [snapshot streaming](streaming.md) in the Rust or Node.js driver.

Opening a table requests up to 10,000 rows, 250 at a time with a 1 MiB page budget. Change Rows per page or Result budget and rerun SQL. Next uses the automatically fetched page. Previous rereads an earlier cursor. Click a truncated cell for its full value. The grid mounts up to 32 data rows per window. Browser numbers use JavaScript precision. Use the export for exact numeric text.

```json
{"op":"sql","sql":"SELECT * FROM sample.parts LIMIT 10000","page":{"size":250},"result_bytes":1048576}
```

For SQL or structured SELECT, pass the returned next object as page.cursor on the next request. Keep the query and parameters fixed and use fresh statement IDs. Stop when next is null. The cursor includes the last encoded primary key. Treat it as data. Each page rechecks permissions. Independent requests see current commits. For stable pagination use an explicit transaction on a dedicated session.

- Page sizes range from 1 to 1,000. Pages end early at the byte ceiling. A single oversized row needs a larger budget or fewer columns.
- Paged single-table reads walk primary keys in storage order, including for filtered queries. Omit page to use ordinary indexed plans. Joins, sorting, grouped results and aggregates retain their ordinary array response and must fit the result budget. Ordered and grouped queries apply the result byte budget to emitted rows. Intermediate runs consume temporary space.
- The default SELECT ceiling is 16 MiB. Configure PULSE_RESULT_BYTES from 1,024 to 67,108,864 bytes. Request result_bytes can lower the ceiling within that range. The budget counts serialized row arrays excluding response envelope and cursor. Native frame limits still apply.

**Export table · NDJSON** streams the explorer table to a file in browsers with the File System Access API such as desktop Chrome or Edge. It exports every readable row and column regardless of SQL filters or LIMIT. Each line is a JSON object. Cancellation and failed downloads abort the file writer.

Clients can POST `{"table":"sample.parts"}` as JSON to `/export` with the normal bearer token. Optional result_bytes sets the batch budget (default 4 MiB subject to the server ceiling). Write to a temporary file until successful EOF. Failures after headers interrupt the stream. Each export holds a private snapshot, rechecks access per batch and queues one batch ahead. Four exports can run concurrently. Reads and stalled queue writes time out after 30 seconds per batch.

See [paging measurements](../benchmarks/paging.md).

### Access path selection

The planner compares table scans, point and covering lookups, membership probes and ranges on INT and BIGINT primary or single-column secondary keys. For example, try `EXPLAIN SELECT id FROM telemetry.samples WHERE reading >= @start AND reading < @end`. Numeric comparisons retain signed SQL semantics. The PC12 byte ordering can include extra candidates across decimal widths. The engine merges overlapping intervals and checks the original predicates. ORDER BY is still required for sorted results.

EXPLAIN reports `method`, `access`, `covering` and, where applicable, `probes` or `spans`. Human administrators also see `estimated_rows` (candidate count before residual filtering) and `estimated_cost` (relative work units, not milliseconds). Estimates use row counts, sparse page boundaries, bounded overlay probes and at most two single-page samples. The model charges for seeks and secondary row fetches and discounts covering lookups. A primary-key equality wins directly. Tenant-scoped queries use fixed estimates to avoid exposing population statistics. Costs are approximate, especially for skewed or newly updated data. [Join planning and indexed ordering](optimizer.md#join-planning) can change the outer input or avoid sorting row bodies. [ANALYZE](optimizer.md) collects persisted frequency counts and integer samples. Exhaustive join enumeration, LIMIT-aware costing and numeric ordering of the storage layout remain future work.

Use `EXPLAIN SELECT` to see the outer `access` path. A true `covering` flag means an index can supply all required fields. Multi-table plans also show [join steps and partitioning](optimizer.md#multi-table-plans). `join_access` gives the inner lookup column, `scan` or null for a query without a join. An index probe can still fall back to a scan for a large externalized string. For example, on a fresh retail fixture try the following as an administrator.

```sql
EXPLAIN SELECT Id FROM Retail.Orders WHERE CustomerId = 1
EXPLAIN SELECT c.Id, o.Id AS OrderId FROM Retail.Customers c LEFT JOIN Retail.Orders o ON c.Id = o.CustomerId
```

These JSON lines work in a signed-in CLI. The first three create and update a sample document once. Each collection has an id, generated when omitted. Patches replace an existing value at a top-level column followed by a JSON pointer. Operation IDs apply to single structured autocommit mutations. A retry must supply the same command and effective identity. Conflicting reuse of a retained ID is rejected. These examples assume default retention. With [history limits](#history-limits-and-safe-retries), include the original `operation_seq` whenever you send an ID.

```json
{"op":"insert","table":"retail.documents","row":{"id":"example","items":[{"value":3}]}}
{"op":"patch","table":"retail.documents","id":"example","path":"items/0/value","value":4,"operation_id":"patch-001"}
{"op":"get","table":"retail.documents","id":"example","select":["items.0.value"]}
{"op":"changes","table":"retail.documents","after":0}
{"op":"tree","table":"retail.customers","id":1}
{"op":"preview","table":"retail.customers","id":1}
```

Changes returns up to 1,000 committed key events with operation, table, key, seq and eventId. To continue, send the last eventId in the cursor field. Use after only for a complete sequence boundary. Multiple rows can share a sequence. Access is checked on every call. Manual cursors and durable consumers are supported.

### Atomic multirow inserts

The following statements work against a new disposable store. In the console set the parameters field to `{"a":"red","b":"blue"}` before the insert.

```sql
CREATE DATABASE sample
CREATE TABLE sample.parts (id INT PRIMARY KEY, label TEXT UNIQUE)
INSERT INTO sample.parts (id,label) VALUES (1,@a),(2,@b)
```

In the CLI pass a structured command on one line to bind the parameters.

```json
{"op":"sql","sql":"INSERT INTO sample.parts (id,label) VALUES (1,@a),(2,@b)","params":{"a":"red","b":"blue"}}
```

An autocommit multirow insert returns `{"ids":[1,2]}` and commits once. A single VALUES tuple keeps the original `{"id":1}` response. The structured equivalent is `{"op":"insert_many","table":"sample.parts","rows":[{"id":1,"label":"red"},{"id":2,"label":"blue"}]}`. The structured operation accepts one operation ID for the entire mutation. Rows are checked in order and can refer to parents inserted earlier in the statement. A failed constraint cancels the whole statement. An execution error inside an explicit transaction discards the transaction. A parse error occurs before execution. Limits include 1,024 tuples, 16 MiB for expanded SQL column/value pairs, the existing SQL token and frame limits and the transaction's encoded WAL limit. Multirow inserts require a non-agent session.

### Native SQL views

**Upgrade all readers and make a verified backup before creating the first view.** Creating or dropping a view commits a schema edit to the WAL. Checkpoints with saved views use [PC18](pc17.md#pc18-view-catalog). An older build needs the pre-upgrade backup for rollback.

Run each statement separately. The following example uses the retail sample.

```sql
CREATE VIEW retail.customer_orders AS
  SELECT o.id AS order_id, c.name AS customer, o.status, o.total
  FROM retail.orders o
  JOIN retail.customers c ON o.customerid = c.id;

SHOW VIEWS;
DESCRIBE VIEW retail.customer_orders;
SELECT * FROM retail.customer_orders WHERE status = 'Completed' ORDER BY order_id;
SELECT customer, COUNT(*) AS orders FROM retail.customer_orders GROUP BY customer;
```

The database stores the SELECT and its column definitions. Each query reads the caller’s current transaction snapshot, including that transaction’s pending changes. Updates to either source appear on the next read that can see them. Each reader needs the source grants for every referenced column, including join and filter keys. Tenant and column restrictions still apply. The result is read-only. Source tables and views share a namespace.

Only administrators can create or drop views. `CREATE VIEW IF NOT EXISTS` leaves an existing view unchanged. `DROP VIEW IF EXISTS retail.customer_orders` removes the definition and leaves source rows intact. Use fully qualified view names in migrations. Outside migrations, `USE retail` permits a short view name. Unqualified **source** names always resolve relative to the view’s database. Drop a dependent view before a schema change that would break its definition, then recreate it with the updated SELECT.

Use one SELECT over typed base tables. Filters, explicit joins, grouping, aggregate aliases, ordering and limits are supported. Give columns unique names with AS. For a single table, `SELECT *` captures the column set at creation. Later columns stay outside the view. List columns explicitly for joins. Saved definitions exclude other views, collections, subqueries, set operations and window functions. A scalar parameter supplied at creation becomes a fixed literal. For variable lookups, put the parameter on the outer SELECT. Keep secrets out of definitions.

The catalog holds up to 128 views per store, 256 output columns per view and 64 KiB of SQL per definition. The executor builds temporary results for the current statement. The limit is 65,536 rows per view and 32 MiB of encoded intermediate data across views in one SELECT. A larger result returns an error. Narrow the saved query at its source. Client result and paging limits still apply to the outer query.

Applications can send these statements via `op: "sql"`. The JSON commands `views` and `describe_view` (with `name`) expose readable names and columns. Only administrators receive the definition SQL. `{"op":"list","include_views":true}` returns separate `tables` and `views` arrays plus `can_create_view`. Plain `list` and `SHOW TABLES` keep their table-only response.

### Restricted stored procedures

A procedure is a named sequence of parameterized operations in one database. All steps run under the caller’s rights and commit together. Successful calls record an audit entry, including calls that only read a row. A failed step discards the entire call. Use an ordinary query for inspection without writes.

On a seeded store, an administrator can create this example in **Query**. The CLI reads one command per line, so put the complete definition on one line.

```sql
CREATE PROCEDURE retail.rename_product(@item,@title) AS BEGIN UPDATE retail.products SET name=@title WHERE id=@item; SELECT id,name FROM retail.products WHERE id=@item; END
SHOW PROCEDURES
DESCRIBE PROCEDURE retail.rename_product
```

With a separate existing user named `editor`, the administrator can issue these two grants. A read-only catalog account should stay read-only.

```sql
GRANT SELECT,UPDATE ON retail.products TO editor
GRANT EXECUTE ON PROCEDURE retail.rename_product TO editor
```

The editor can now use a bound call. Either of the following single-line commands performs a real update on product 42.

```json
{"op":"sql","sql":"CALL retail.rename_product(@id,@label)","params":{"id":42,"label":"Atlas blue"}}
{"op":"call","name":"retail.rename_product","args":[42,"Atlas blue"]}
```

Arguments match declared parameters by position. Responses are ordered by step. This example returns `[{"id":42},{"id":42,"name":"Atlas blue"}]`. A projection of a missing key yields `null`. Inserts and updates return an ID. Calls do not accept operation IDs. After an uncertain response, reconcile the committed state before resubmitting.

Administrators can inspect the **Procedures** tab, see the stored columns and keys, and use **Prepare call** to fill the SQL editor. Replace the null placeholders before running. Only administrators can view the catalog or create, drop and grant procedures. To withdraw access and remove this example, run

```sql
REVOKE EXECUTE ON PROCEDURE retail.rename_product FROM editor
DROP PROCEDURE retail.rename_product
```

A grant is specific to one ordinary account. It does not confer any table privileges. Every call checks the grant and effective rights for every step before starting. An update requires SELECT and UPDATE, a projection requires SELECT and an insert requires INSERT. Inherited table denials still apply. Administrators may call directly. Agent and MCP sessions cannot call procedures. Dropping and recreating a procedure removes its old grants. Revoking execution leaves independent table rights intact.

| Restriction | Limit |
| --- | --- |
| Names and schema | Fully qualified `database.name` for the procedure and every table. Relational tables in one database only. Use lowercase identifiers in structured requests. |
| Definition | 1–16 distinct `@parameters`, all used. 1–8 statements, each ending in a semicolon. Up to 16 distinct fields per statement. 16 KiB serialized definition. |
| Steps | One-row INSERT with explicit columns and key, UPDATE by primary key, optional final SELECT of explicit fields by primary key. Use parameters for every value and key. |
| Calls | 1–16 scalar values, up to 64 KiB encoded arguments. Table types and constraints apply. Results limited to 1 MiB encoded. The existing transaction and frame limits also apply. |
| Catalog | 128 procedures per store, 64 explicit grantees per procedure. Catalog, calls and grants share the WAL and checkpoint path. |
| Excluded operations | Dynamic SQL, arbitrary code, expressions, loops, nested calls, DDL inside a body, deletes, collection access, user-defined functions and definer privileges. Calls and changes require autocommit. |

Procedure definitions store validated operations and parameter references. The audit entry records actor, name, action, sequence and time, plus the grantee for a grant change. Argument values can appear in the data, WAL and delivery payloads. Do not pass credentials as procedure arguments. See [procedure tests](../tests/procedures.rs) and [upgrade notes](../README.md#checkpoints-and-memory).

### Same-table read batches

One `read_batch` can combine 1–16 native get, get_many and select commands against the same snapshot. Provide the table once on the envelope. Each step retains its own predicates, projection and result shape.

```json
{"op":"read_batch","table":"telemetry.samples","commands":[
  {"op":"get","id":7,"select":["reading"]},
  {"op":"select","cols":[{"col":"id","as":"id","fn":""}],"where":[["reading",">=",50]],"limit":10}
]}
```

On an active policy store this is one audited table access. A denial or failure returns no partial results. The reply waits for durable publication and rechecks authorization. The command list and encoded response are each limited to 4 MiB, with additional space reserved for response framing. The operation excludes agents, joins, nested batches, SQL text, writes, table overrides and per-step session controls. Use get_many for a list of IDs with identical projections.

Under saturation a waiting mandatory audit decision reserves the next free queue slot ahead of new mutation admissions. Existing FIFO order stays intact. The admin write_stats report includes waiting_decisions plus cumulative writes.mixed_groups, shared_audit_frames and audit_queue_ns. A mixed group contains both a mutation and an audit decision. A shared decision can also share a flush with another decision.

### Set operations and statistics

```sql
SELECT DISTINCT site, code FROM inv.lines ORDER BY site;
SELECT site AS k FROM inv.lines UNION SELECT site FROM inv.archive ORDER BY k LIMIT 50;
SELECT COUNT(*) AS n FROM (SELECT DISTINCT site FROM inv.lines) AS sites;
SELECT site, VAR_POP(qty) AS variance, STDDEV_POP(qty) AS spread FROM inv.lines GROUP BY site;
```

DISTINCT groups explicit columns and can spill to disk. UNION, INTERSECT and EXCEPT combine two simple SELECTs with matching declared column types in projection order. Each distinct operation compares entire projected rows, treating matching NULLs as equal. UNION ALL preserves duplicates. Order and paginate the combined result using the first projection's aliases. Both branches use the same snapshot and separate access checks. Each branch accepts up to 256 columns. The external sorter handles intermediate results under the temporary disk quota. The normal response limits still apply. An outer COUNT(*) counts the entire unpaged set. Joins, grouped branches, nested sets, cursor streaming and EXPLAIN remain unsupported for set operations.

COUNT(DISTINCT column) excludes NULL, including for all-NULL groups. Select a single distinct count with optional group keys. Counting a SELECT DISTINCT result with an outer COUNT(*) includes its NULL row.

BOOL_AND and BOOL_OR aggregate boolean fields. VAR_POP and STDDEV_POP compute population statistics in floating point using a running mean and second moment. These functions skip nulls and return null for an empty input.

### Filtering groups

Use COUNT(*) directly in HAVING even when it is absent from the projection. Projected aliases also work, for example `SELECT site AS k, COUNT(*) AS n FROM inv.lines GROUP BY site HAVING n >= @minimum ORDER BY k LIMIT 20`. PulseDB evaluates the comparisons after merging groups and before sorting and pagination. Up to 16 scalar comparisons may be joined with AND. The structured equivalent uses `"having":[["n",">=",2]]`. An aggregate query without GROUP BY treats the full result as a single group.

### Savepoints

```sql
BEGIN;
SAVEPOINT before_edit;
UPDATE inv.stock SET qty=2 WHERE id=1;
ROLLBACK TO SAVEPOINT before_edit;
RELEASE SAVEPOINT before_edit;
COMMIT;
```

Within an explicit transaction, use up to 16 nested savepoints. Native commands use `op` values `savepoint`, `rollback_to` and `release_savepoint` with a `name` field (1–100 ASCII letters, digits or underscores, case-insensitive). The newest matching name wins. Rollback restores the private data snapshot and staged byte budget, clears cached cursors and removes newer savepoints. The target stays available for reuse. Release removes the target and all newer points. Only COMMIT publishes changes. Read dependencies remain conservative and version reservations can leave gaps. Session settings and client objects are outside the saved state.

After a recoverable mutation error such as a duplicate key or stale guard, the native reply includes `rollback_required: true` if a savepoint remains. Roll back to a point or abort the transaction before continuing. Cancellation, revoked access, lost connections and commit failures can invalidate the whole transaction.

### Atomic batches

For tracked saves, `{"op":"atomic","versions":true,"commands":[...]}` selects a restricted form of the same single-frame operation. Provide 1–64 single-row inserts, updates or deletes. Updates and deletes specify the primary key columns in schema order, the scalar or composite ID, and original values to match in `equals`. An empty object checks existence only. A stale or missing row fails the entire batch with `GUARD_FAILED` and a zero-based step. For inserts and updates the optional `returning` field names a readable generated version column. The response includes `applied` and an ordered `versions` array with nulls for steps without a requested version. For example, given a table with a composite key and generated version column, a guarded update can use the following command.

```json
{
  "op": "atomic",
  "versions": true,
  "commands": [
    {"op":"update","table":"inv.lines","key_columns":"site,code","id":[1,"x"],"equals":{"version":7},"row":{"qty":3},"returning":"version"}
  ]
}
```

To insert related rows, set `identity` to an omitted integer identity primary key. The optional `identity_type` asserts its database type. A subsequent insert or update can bind an omitted foreign key using `references`. Each number is the zero-based position of an earlier insert in this command. A single-column reference requires a requested identity. For a composite foreign key, map every dependent column to the same earlier insert, for example `"references":{"owner":1,"sectionno":1}`. The server matches the declared relationship in column order. The earlier insert must have supplied every referenced primary key field, directly or through another reference. Incomplete and ambiguous references fail. The engine verifies the declared relationship and applies normal column, tenant and constraint checks. A literal row value never acts as a reference. If at least one key is requested, the response includes `identities` in command order, with null for each step without a requested key.

```json
{
  "op": "atomic",
  "versions": true,
  "commands": [
    {"op":"insert","table":"inv.bins","identity":"id","identity_type":"bigint","row":{}},
    {"op":"insert","table":"inv.stock","identity":"id","identity_type":"int","references":{"binid":0},"row":{"qty":2,"version":0,"price":1.25}}
  ]
}
```

A guarded delete uses `op` set to `delete`, `table`, `key_columns`, `id` and `equals`. Put dependent deletes before their parents. Deletes follow the usual cascade and authorization rules. A failed step rolls back all earlier mutations.

Inside BEGIN, only the restricted `versions:true` form is allowed. Omit operation IDs and sequences. Multiple commands may share one transaction within its normal resource limits. Reference positions restart at zero per command. Use returned values for dependencies across commands. Results are provisional until COMMIT. Without a savepoint a failed mutation discards the transaction, including earlier groups.

The standard form also supports guards and other operations.

Submit a single command outside BEGIN. The writer evaluates steps in order, including earlier changes in this batch. A successful response here is `{"applied":3}`. The count includes guards.

```json
{
  "op": "atomic",
  "operation_id": "reserve-7001",
  "commands": [
    {"op":"guard","table":"market.products","id":2,"equals":{"price":19.95}},
    {"op":"decrement","table":"market.stock","by":{"warehouseid":1,"productid":2},"column":"available","amount":1},
    {"op":"insert","table":"market.orders","row":{"id":7001,"productid":2}}
  ]
}
```

A guard requires a visible row and equality on all 1–32 readable fields. A failed guard or a mutation reporting zero affected rows returns `GUARD_FAILED`. The reply includes the zero-based `step` of the failed condition. For equality guards and indexed adjustments, `missing:true` means no visible row, including a tenant-hidden row. A visible mismatch yields `missing:false`. A primary-key arithmetic refusal can omit this field. Clients should tolerate absent details on earlier servers. Permission errors do not include a step or values. Any failure rolls back the batch and its outgoing events. Refusals can still be audited. A successful batch commits once, including any optional receipt. Use [receipt retention](#history-limits-and-safe-retries) and durable business IDs for lost responses. A timeout after submission can mean an unknown outcome.

Send 1–64 steps with at least one mutation, up to 1,024 input rows and 4 MiB total, subject to transport and normal transaction limits. Supported mutations are `insert`, `insert_many`, single-row `upsert`, `update`, `decrement`, `increment` and `delete`. Normal row, column, cascade and webhook checks apply. No agents, nested transactions, SQL strings, per-step operation IDs or generated-ID substitution.

### Indexed mutations

Use either `id` or `by` for guards, updates, increments, decrements and deletes. Supply every indexed field in any order. Indexed mutations run in autocommit or an atomic batch. Explicit snapshot transactions cannot safely exclude a new matching row and reject this form with INVALID.

```sql
CREATE INDEX stock_location ON market.stock(productid,warehouseid)
UPDATE market.stock SET available=available-@q WHERE warehouseid=@hub AND productid=@product AND available>=@q
DELETE FROM market.stock WHERE productid=@product AND warehouseid=@hub
```

Run these separately. SQL uses a primary key for a single equality. JSON also supports a single secondary key. Indexed lookups require read access to the primary key and key columns. Bind exact integer, boolean or text keys up to 32 KiB per string. Nulls, floating point and partial keys are unsupported. Missing indexes return `INDEX_NOT_FOUND`. More than one visible match returns `AMBIGUOUS_KEY`. Probes stop with an error above 1,024 candidates. There is no scan fallback. A standalone indexed mutation returns an affected count of zero or one for the target row.

### Independent writes in one request

For applications with several independent commands ready, pass `write_pipeline` to `Session::run`, the native client or the CLI. This example updates the preceding rows.

```json
{"op":"write_pipeline","commands":[{"op":"update","table":"sample.parts","id":1,"row":{"label":"green"},"operation_id":"change-1"},{"op":"update","table":"sample.parts","id":2,"row":{"label":"orange"},"operation_id":"change-2"}]}
```

Check **each reply** in order. A result such as `[{"ok":{"id":1}},{"error":"DENIED"}]` means only the first succeeded. The CLI exit status covers delivery of the response. It can be zero when an item failed. Pipeline members are independent autocommits. A later valid member can commit after an earlier rejection. Use an atomic batch or an explicit transaction for atomicity across commands.

Submit 1–32 independent writes. Besides structured `insert`, `update`, `patch` and `increment`, updated servers accept these members.

- `{"op":"sql","sql":"update sample.parts set qty=qty-1 where id=@id and qty>=1","params":{"id":7}}` uses normal SQL parameter binding and target resolution. INSERT (including multiple rows), UPSERT and UPDATE are allowed without RETURNING. Check the affected count on guarded updates. SQL parse errors and unsupported statements reject the whole envelope before admission.
- An `atomic` member may contain guards, inserts, updates, decrements and increments without version reporting. Put a stock decrement and its order insert **inside one atomic member**. A failed guard or duplicate key rolls back that order. Other members remain independent. Per-member errors report codes only.

Both the submitted and bound command arrays must fit the JSON budget. The command array has a 4 MiB JSON budget and the complete native request must fit its 4 MiB frame. The outer object accepts only `op` and `commands`. Nested pipelines, session changes, reads, DDL, maintenance and deletes are excluded. Explicit transactions, read-only handles and agent sessions cannot submit pipelines. Invalid envelopes or insufficient queue capacity reject the entire submission before admission.

Use distinct operation IDs per member, plus `operation_seq` when required by history limits. After a disconnect, timeout or `UNKNOWN`, reconcile each outcome before retrying with unchanged IDs and inputs. A receipt covers a committed mutation. A previously rejected command can have a different result on retry. One pipeline contributes one foreground latency sample and each member occupies a separate queue slot.

### Automatic pipeline sizing

Use one `pulsedb::WritePipeline` per producer with either `Session::write_ready` or `net::Client::write_ready`. The client sends a single prefix of the supplied ready commands. It never waits for more arrivals or retries on its own. An application can add newly arrived work to the remaining queue after each reply.

```rust
use pulsedb::{Result, WritePipeline, net::Client};
use serde_json::Value;

async fn submit(client: &mut Client, sizing: &mut WritePipeline, ready: &[Value])
    -> Result<Vec<Value>>
{
    client.write_ready(sizing, ready).await
}
```

Start with `WritePipeline::default()` for a 20 ms target, initial limit 4 and cap 32. For a different policy use `WritePipeline::adaptive(16, 10)?` or `WritePipeline::fixed(16)?`. Caps range from 1 to 32. Targets range from 1 to 1,000 ms. The controller measures preparation through the complete response, excluding prior time in the application queue. At most 4 MiB minus 256 bytes of serialized member data is selected. If the first command cannot fit, no command is sent.

* Inspect each item and advance by the **reply length**. An item containing `error` also consumed a position. A later member can succeed.
* `sizing.limit()` reports the next maximum. `sizing.attempted()` reports the selected prefix for the last attempted call. Keep that input until the outcome is known. After a lost reply or cancelled in-flight call, discard the connection and reconcile each possibly submitted operation before retrying. The unselected suffix remains unsent.
* Pass the ready queue or at least one extra ready command beyond `sizing.limit()` when available. If a batch reaches that limit and more work is waiting, a successful reply doubles the next limit up to the cap, even after a slow sync. The extra command stays queued.
* Without that backlog signal, a full batch at or below 75% of the target doubles the limit up to the cap. Two consecutive over-target replies halve it, rounded up. Rejections and uncertain replies halve it immediately, even with a backlog. These rules apply to adaptive sizing. The target cannot bound a disk stall.

See [the scheduled Rust driver](../examples/sustained.rs) and [the measured comparison](../benchmarks/auto.md).

### Consumer positions

A consumer is scoped to the signed-in user and qualified table. Fetch a page, process it, then acknowledge its last event ID. The following requests show the shape. Replace the sample cursor with an eventId actually returned for this table.

```json
{"op":"changes","table":"retail.orders","consumer":"billing","limit":100}
{"op":"ack_changes","table":"retail.orders","consumer":"billing","cursor":"2-8"}
{"op":"consumer_status","table":"retail.orders","consumer":"billing"}
```

A repeated acknowledgement is idempotent. Moving backwards is rejected. Each account can persist up to 256 positions across tables, consumers and tenant bindings. Polling does not advance the position. Repeated polls can redeliver records, so process effects idempotently. Status counts remaining retained events for this table. It scans the remaining history. Acknowledgements require read permission and autocommit. Acknowledgements and retention use WAL changes introduced alongside PC02. New checkpoints use PC04 through PC15.

By default events are kept indefinitely. To set a store-wide count limit, an administrator must explicitly accept cursor expiration. The limit applies across all tables and can split a transaction's retained events. It does not remove pending deliveries or shrink old WAL files. A valid limit is between 1 and 10,000,000.

```json
{"op":"retain_changes","max_events":100000,"expire_slow":true}
```

If retained history no longer covers the requested position, the API reports CURSOR_EXPIRED. Restore the consumer's downstream state from a consistent source snapshot before continuing. Use changes with from_oldest set to true and no consumer, cursor or after field to inspect what remains. Only after reconciling the gap, acknowledge a valid retained event with reset set to true. A resume immediately after the last evicted event is still safe. This policy bounds logical event count only. There is no automatic resynchronization.

### History limits and safe retries

New stores have an independent [audit budget](security.md#audit-storage). Use `retain_audit` to change it without affecting receipts or deliveries. The lower of its count and `max_audit` applies. Other historical metadata can accumulate until you set limits. The narrower `retain_changes` command above can cap events on its own. To bound more categories, first upgrade retry clients, export any history you need and take a verified backup. A human administrator can then apply the following policy outside a transaction. The three acknowledgements are required. Changing the limits again cannot restore evicted entries.

```json
{"op":"retain_history","max_audit":10000,"max_receipts":50000,"max_events":100000,"max_plans":500,"max_delivered":1000,"max_dead_letters":500,"max_terminal_bytes":8388608,"accept_expiry":true,"expire_dead_letters":true,"expire_slow":true}
{"op":"history_stats"}
```

All counts except `max_events` range from 1 to 1,000,000. The event limit uses the same range and cursor rules as `retain_changes`. The policy and its eviction counters survive restart and backup. A human administrator can inspect `history_stats` outside a transaction or open **Writes**. The report includes limits, retained counts, the retry window and removal counts for receipts, audit, plans and completed deliveries.

| Category | Behavior |
| --- | --- |
| Audit and receipts | Evict the oldest entries first. Pre-policy receipts share the activation sequence and use key order to break ties. |
| Delivered and dead-letter records | Each class has its own count cap and independently applies `max_terminal_bytes` (1,024 to 134,217,728 bytes of serialized delivery values per class). Older completions go first. Pre-policy entries use key order. Even the newest entry can expire immediately if too large. Pending deliveries are protected. |
| Approval plans | Remove used or expired plans when setting limits or submitting at capacity. Reject limits or new submissions that would displace live plans. |

#### Retrying a mutation

1. Before issuing a new structured mutation with an `operation_id`, a signed-in non-agent client reads `{"op":"operation_window"}`. Keep the returned `seq` as `operation_seq` and use a new unique ID. For example, if the response contains `"seq":42`, the request could be `{"op":"update","table":"retail.documents","id":"example","row":{"v":1},"operation_id":"change-42-a","operation_seq":42}`.
2. Save both values with the request before sending. On a timeout, retry the identical request with the same identity. A matching retained receipt returns the original response even if the window advanced. Ordinary mutations without an ID still work and provide no receipt.
3. On a receipt miss under this policy, an absent sequence or one below `earliest` returns `RECEIPT_EXPIRED`. A future sequence is invalid. The rejection can also occur if the request was delayed before its first submission. **Reconcile the outcome before issuing a new operation.** Replacing the sequence on an old request can apply it twice.

Retention removes records from the current view. Existing snapshots, older checkpoints, backups and WAL files may still contain them. Count limits do not bound overall process memory or disk space. Plan for pending deliveries and large responses separately. Only [continuous audit export](security.md#external-audit-export) archives new audit entries automatically. Retention does not securely erase data.

### Row memory and temporary space

Set these optional process variables before starting the server or an offline command. Use nonnegative integer byte counts. Limits are shared by all sessions of the same open database.

| Setting | Default | Scope | Effect of zero |
| --- | ---: | --- | --- |
| `PULSE_CACHE_BYTES` | 8388608 | Immutable row and index pages and offset arrays cached for point reads and equality probes | Bypass cache admission |
| `PULSE_DIRTY_BYTES` | 33554432 | Encoded size of recent row versions held in memory across tables and snapshots | Spill every new body |
| `PULSE_TEMP_BYTES` | Unlimited | Combined live row spills, query sort and group runs, hash partitions and intermediate matches, intermediate index files and final runs, including recovered caches | Refuse scratch growth and nonempty run reuse |
| `PULSE_METADATA_BYTES` | Unlimited | Accounted row and index overlay versions, tombstones and sparse page directories | Refuse new keys and directory entries |

Set byte counts as unsigned decimal integers before opening a store. These limits are per open database, shared by its sessions and independent across stores. They are not persisted. An invalid value fails startup. Embedded Rust callers can supply `StorageLimits { temp_bytes: Some(8 << 20), metadata_bytes: Some(2 << 20) }` after `PageOptions` in `Database::create_with_limits`, `open_with_limits` or `inspect_with_limits`. Use `None` for no ceiling. See [a working example](../examples/storage_limits.rs).

**Writes → Storage limits** and `write_stats.pages` show `temp` and `metadata`. Each reports `limit_bytes` (null if unlimited), `used_bytes`, `peak_bytes` and `rejected` since open. A rejected reservation returns `TEMP_LIMIT` or `METADATA_LIMIT` on the native protocol. No mutation is published for a failed statement. Recheck transaction state before retrying. These errors during recovery stop the open. Increase the budget and reopen the same directory. Allow space for log replay and an index rebuild if a cache is lost.

Temporary accounting uses file lengths. Row spill chunks can retain discarded versions until their last reader exits. Failed writes can conservatively keep a reservation until close. The budget excludes orphan files, filesystem overhead, WAL, durable payloads, checkpoints including staging files, and backup destinations. Check both volumes for free space.

Metadata accounting charges a retained key and version header per overlay entry and the stored boundary key and directory descriptor per page. Repetitive long keys may be compressed in RAM. The per-layout set of shared generation names is outside the charge. Shared versions keep their charge until their last reference is gone. Checkpoint construction needs space for both directories at once. Allow headroom before importing and checkpointing. Catalog decoding, sort buffers, tree nodes, allocator overhead, cached rows, events, pending work, requests and results have separate costs. Monitor RSS as well. If a checkpoint exceeds the limit, release old transactions or reopen with more headroom.

Embedded Rust callers can pass `PageOptions { cache_bytes, dirty_bytes }` to `Database::create_with_pages`, `open_with_pages` or `inspect_with_pages`. These settings do not change WAL sync or the on-disk format. To exercise a small budget, run the [embedded example](../examples/paged.rs) using the [Linux limit command](../benchmarks/paging.md).

### Adaptive row pages and shared memory

Set `PULSE_ROW_LAYOUT=adaptive` on the process that writes checkpoints, or configure the embedded profile below. The default `standard` targets 64 KiB row pages. The fixed `small` policy targets 8 KiB. Records remain whole, so a page can exceed its target. Secondary index targets and the existing large-value cutoff are independent.

**Upgrade all readers and writers before using adaptive mode.** Keep a verified pre-upgrade backup. Checkpoints using or retaining split fields now write PC17. This includes incremental rewrites of PC16 stores even when they retain only older split references. Earlier releases reject its manifest. Switching the policy back does not downgrade a directory. Offline compaction or backup into a new directory materializes the medium fields inline. Other catalog features can still require a newer reader.

For a rewritten row, the adaptive policy compares individual string, array and object values with the previous checkpoint. A stable value from 4,096 through 32,768 serialized bytes can move to a content-addressed file. A changed value in this range stays inline. Each checkpoint stages at most 128 new placements. Repeated references to an already split field can be carried forward. The policy samples committed states and cannot see churn between samples. Full reads, SQL scans, index construction and writes can fetch the separate values. Unscoped native `get` and `get_many` requests with a column selection skip unrequested values. Use the fixed modes when extra file syncs or full-row reads dominate.

Adaptive stores sample about one in four native point projections and ordinary single-table SQL projections. Each table uses 16 logical partitions based on a hash of the primary key. Within a partition, six or more samples can keep a frequently requested field inline. A field already split needs at least 75% projected use to return inline. An inline field needs at most 25% use to split. A second cost check uses table change density and projection samples to estimate whether avoided copies outweigh migration and read costs. With sparse updates and little evidence of skipped reads, the value stays inline. A placement change requires a rewritten row. Reopening clears the hints. The sampler excludes joins, aggregates and some compact index plans. It tracks projections, so predicate-only use can be missed.

Check `field_sample_entries` in page stats and `sampled_inline` and `staged_payloads` in checkpoint page counters. These count occupied hint slots, field decisions favoring inline storage and distinct digests submitted for staging. A digest already on disk is verified. Check `cost_deferred` for rejected migrations. Within a table, multiple distinct values share immutable files up to 256 KiB. `packed_fields` counts unique members in multi-value files. `staged_bytes` includes framing and counts each staged file once, including existing files that are verified. Point reads verify the requested range. Integrity checks also verify each entire file. A single live member can keep its pack on disk after others change. See [longer mixed workloads](../benchmarks/packed-storage.md).

Adaptive placement starts at 64 KiB. It measures each table separately at checkpoint time, counting distinct inserted, updated and removed keys in the overlay relative to current live rows. After two checkpoints with changes at the same target, at most one eighth changed selects 8 KiB and at least half changed selects 64 KiB. Intermediate densities retain the current target. Idle checkpoints do not advance the count. The optional target and residence counters travel with the published directory across restarts. A standard checkpoint drops these hints. A different target applies to rewritten pages only. Incremental checkpoints reuse clean pages. When all old pages need rewriting, a switch back to standard can coalesce small pages. Full consolidation also repacks rows.

When a nonzero cache ceiling is below 64 KiB, adaptive placement requests small pages immediately. The lower of the local and group ceilings applies. An estimate of available directory headroom can veto small pages. This estimate uses previous page count, pending keys and a nominal key width. Actual byte quotas still govern admission. Check `cache_adjustments` and `metadata_vetoes` in the last checkpoint's page counters.

Inspect `checkpoint.pages.sync_cost_bytes` for the migration allowance in effect at the cut. The next estimate uses `payload_stage_us` and `staged_payloads` after publication. `file_sync_us` measures the private segment and manifest sync window. These are elapsed times and can include scheduling delays. The `stage_us` clock starts before taking the cut and includes file sync. `continuation_sync_us` includes the first directory barrier and any tail syncs. `publish_us` measures manifest installation, including the final directory barrier. The first WAL and directory syncs overlap on Windows and run sequentially on Linux. They are recorded as `initial_wal_us` and `initial_dir_us`. The online tail sync runs outside the writer lock and reports `tail_sync_us`. The previous `locked_sync_us` field remains zero. Publication reports `manifest_move_us`, `manifest_flush_us` (Windows only) and `manifest_dir_us`. Do not sum overlapping durations. See the [endurance measurements](../benchmarks/checkpoint-endurance.md).

For slow checkpoints, compare `checkpoint.lock_ns` (time holding the writer lock) with the time spent waiting for that lock. The checkpoint reports `cut_wait_us` at the initial snapshot, `copy_wait_us` across log copies, `catchup_wait_us` across checks for outstanding writes and `handoff_wait_us` after publication. The cut wait is included in `stage_us`. See the [concurrent checkpoint measurements](../benchmarks/pc17-stability.md).

When a nonzero shared dirty, transient, decoded or query budget reaches 87.5% occupancy, page loads skip admission and try to evict at most two local cached blocks per load. Automatic pack scans defer while pressure is active. Admission resumes below the threshold. Inspect `pressure` and cumulative `pressure_evictions` in memory group stats. Pinned readers can delay release. This signal describes configured budgets and does not measure OS memory availability.

For a service embedding several stores, clone the same group into each profile. This example allows 64 MiB of retained page data and offsets, 128 MiB of recent row bodies measured as JSON, 32 MiB of charged metadata, 64 MiB of query reservations, 64 MiB of transient buffers, 128 MiB of decoded objects and 1 GiB of live scratch files across the group. Per-store limits still apply independently.

```rust
use pulsedb::{Database, MemoryGroup, RowLayout, StorageProfile};
let memory = MemoryGroup::new(64 << 20, 128 << 20, 32 << 20)
    .with_query_bytes(64 << 20)
    .with_transient_bytes(64 << 20)
    .with_decoded_bytes(128 << 20)
    .with_temp_bytes(1 << 30);
let profile = StorageProfile {
    memory: Some(memory.clone()),
    layout: RowLayout::Adaptive,
    ..Default::default()
};
let a = Database::open_with_profile("store-a", profile.clone())?;
let b = Database::open_with_profile("store-b", profile)?;
println!("{}", memory.stats());
```

Use `create_with_profile` for initialization and `inspect_with_profile` for offline inspection. Group quotas apply within one process and only to participating stores. Cache admission can evict pages from other participating stores, starting with the least recently probed. A neighbour accessed within eight group probes keeps its pages if local eviction suffices. Busy caches are skipped without waiting. Evicting a pinned block releases its charge only when the last reference drops. A miss can still bypass caching. The group counter `redistributed_bytes` records peer evictions, including blocks temporarily pinned. Dirty rows spill to scratch under pressure and metadata exhaustion rejects the operation. Allow space for both old and staged directories. Pins can keep charges alive after a checkpoint. Configure `with_query_bytes` before cloning the memory group. For the CLI server set `PULSE_QUERY_BYTES` to a nonnegative byte count. The default has no query ceiling.

The query quota covers active SELECT and point-read reservations, retained output and batch rows, IN lists, hash join keys, grouped states, sort blocks and 64 KiB spill buffers. The minimum reservation is 1 KiB per SELECT level or point request. Accounting uses serialized sizes plus estimated slot costs. A suspended sorted stream can hold memory until consumption, rollback or close. Sorters try to spill on pressure. If a reservation still fails, the operation returns `QUERY_LIMIT`. Use smaller projections or pages, release pinned streams or reduce concurrency. Inspect `memory_group.query` in page stats for the limit, current charge, peak and failed reservations, including attempts recovered by spilling. Zero prevents queries requiring reservations.

Use `with_decoded_bytes` before cloning a shared group, or set `PULSE_DECODED_BYTES` for a server. The default is unlimited. Check `memory_group.decoded` for current and peak reservations and failures. Disk and scratch row decoding, point and batch responses, and retained SQL result rows charge estimates for cells, keys, strings, array capacities and nested objects. Shared patches can retain the original row's charge until their last reference drops. New writes also have separate dirty-body accounting. The decoded limit returns `DECODED_LIMIT` when a reservation fails. A low limit may prevent reads, replay or checkpoints.

Reservations occur after decoding and before retaining the object. These estimates do not cap peak RSS during parsing or cover all intermediate expressions, caller-owned results, or transport buffers. Query and decoded quotas are independent and may both constrain the same query.

Configure `with_transient_bytes` and `with_temp_bytes` before cloning the group. The corresponding server settings are `PULSE_TRANSIENT_BYTES` and `PULSE_SHARED_TEMP_BYTES`. Both accept nonnegative byte counts and default to unlimited. A single-store server still applies the tighter of the shared disk ceiling and `PULSE_TEMP_BYTES`. Check `memory_group.transient` and `memory_group.temp` for current usage, peaks and rejections.

Transient reservations cover page loads and offsets until cache admission or release, decompression input, selected payload and scratch I/O, serialized merge frames, checkpoint buffers, field staging and index builder workspaces. A failed reservation returns `TRANSIENT_LIMIT`. Allow at least 192 KiB for the two normal checkpoint buffers plus room for pages, staging and concurrent operations. Index builds reserve 2 MiB per active batch plus run buffers. Low ceilings can prevent checkpoints or recovery. Raise the limit before retrying. Monitor process RSS separately. Oversized buffer capacity, allocator overhead, client buffers, some maintenance paths and planner state remain outside these estimates.

The shared temporary disk ceiling applies to live row spills, external query runs and index scratch reservations. Overlapping readers can keep files charged. `TEMP_LIMIT` applies to either ceiling. Durable payload, WAL, checkpoint publication, archived data and filesystem allocation overhead need separate free space.

Inspect `pages.memory_group` for usage, peaks and reservation failures and `pages.small_page_tables` for the number of tables targeting 8 KiB. The last checkpoint reports `checkpoint.pages.changed_keys`, `layout_switches` and `row_bytes`. These count overlay entries, target transitions and new row frames across all tables. Compare with `checkpoint.segment_bytes` for total segment cost including directory and catalog. The counters `split_fields` and `split_bytes` measure new placements and their serialized payload before file deduplication. `carried_fields` counts prior references retained on updated rows. See [field and cache measurements](../benchmarks/field-storage.md) and the [original layout experiment](../benchmarks/adaptive-storage.md).

Open **Writes** to inspect page counts, recent keys, cache hits, misses and scratch space. The `pages` object in `write_stats`, `memory_stats` and the embedded `Database::page_stats()` output also reports evictions and cumulative page and temporary I/O. The embedded method returns this object directly. Scan reads count toward `page_read_bytes`. The startup digest pass and catalog are excluded. Cache and scratch gauges cover all live views, including pinned readers. Directory and overlay counts refer to the current view. An overlay key may be a deletion. `index_pages`, `index_memberships`, `index_overlay_keys` and `incremental_depth` describe the disk index directory, live count, pending membership changes and generation depth.

PulseDB can cache numeric and Boolean columns and dictionary-encoded text and UUID keys for repeated analytical scans. Eligible queries include filtered `COUNT(*)`, `COUNT(column)`, numeric `SUM`, `AVG`, `MIN` and `MAX`, including products of two numeric fields. A projection can contain up to 16 outputs. Up to eight `GROUP BY` keys may combine integers, Booleans, text, varchar and UUID fields. The fast path supports up to 4,096 distinct groups including NULL. Each string dictionary holds up to 4,096 distinct values, with at most 1,024 UTF-8 bytes per value. Codes are internal to one field and never appear in SQL results. Exact spelling and case are preserved.

When at least two keys are all text, varchar, UUID or Boolean, PulseDB can address groups directly. It counts the combinations of dictionary values, including one NULL slot per field. For up to 65,536 possible combinations, a query takes one snapshot of each dictionary and uses an array of 16-bit group identifiers. Only observed groups receive aggregate state. Larger or mixed numeric domains use hash grouping. The limit of 4,096 observed groups applies to both paths. For a bounded, fully key-ordered result without HAVING, PulseDB ranks each dictionary in the requested direction and builds output rows only for the required prefix. Every qualifying row still contributes to aggregation. No group states or ranks are written to disk.

Updates can add dictionary entries until the cache is discarded. Larger group sets, decoded keys over a combined 2 MiB, overflow of an integer intermediate or unavailable cache memory cause a retry using the ordinary executor. When ORDER BY covers every grouping key in grouping order with no HAVING clause, PulseDB can select the required groups before building the full output rows for a bounded LIMIT and OFFSET. The same finalization code applies SQL null handling, `HAVING`, ordering and limits to both paths.

For example, the following query can reuse cached inputs while recomputing each total.

```sql
SELECT category, SUM(price * quantity) AS total, AVG(price) AS mean_price,
       MIN(quantity) AS lowest, MAX(quantity) AS highest
FROM shop.products
GROUP BY category
ORDER BY category;
```

The cache stores column values only. The first eligible scan reads the requested fields, checking scratch checksums and skipping unrelated JSON values. On a clean checkpoint with at least 16 pages and at most eight schema fields, an unrestricted first reader can also populate up to two additional integer or Boolean columns. This requires headroom for the estimated columns and keys. If the estimate is too low, the scan retries without the extra columns. Column-limited readers never request extra fields. Spilled records are read in file order with up to 256 KiB of read-ahead, then placed in primary-key order. Later scans evaluate predicates again against those values. Changing a filter threshold can reuse the same columns. The batch directory is a persistent tree. A point update shares all untouched batches and copies one directory path, the affected batch’s column references and the changed column values. Inserts and deletes update the block's keys and aligned columns. Blocks start at 256 rows and split above 512. Rollback and older readers keep their own view. If a change cannot fit the cache allowance, the new snapshot drops its cached columns and the write proceeds.

This optimization applies to tables with at least 512 rows, including ordinary checkpoint pages with newer inserts, edits and deletes. It supports up to eight AND comparisons on simple fields and products of two numeric fields. Joins, tenant-scoped reads, version backfills, shared memory groups, explicit metadata or transient limits and unsupported expressions use the ordinary executor. Column permissions are checked before either path. Every cached checkpoint scan requires verification of the underlying pages. Concurrent scans of the same immutable base with at least 16 ordinary uncompressed pages of at most 512 KiB each can share a verification pass. Only a pass started after the reader requested verification can satisfy it. Arrivals during a read wait for a later pass. A failed or cancelled pass cannot satisfy a waiting reader. Page read statistics count physical requests to the file, so overlapping scans can report fewer bytes in total. Starting at 131,072 rows, overlapping unrestricted readers can share an in-progress integer reduction on the same immutable column snapshot. The mapped predicates, operands, aggregates and group key must match. This covers at most one key and excludes ordered prefix selection. Each request must pass verification and cancellation checks. Finished results are never retained for future requests. A write creates a separate snapshot with no inherited in-flight reductions. Eligible integer aggregates with no predicate or a single equality condition process one input column at a time within each block. With at least 1,024 blocks, up to three reductions per process can each use four ordered ranges. Negative summands, overflow and sparse or NULL group keys retry on the serial path to preserve the original arithmetic semantics. For a warm scan, PulseDB groups contiguous uncompressed pages from the same segment into reads of up to 512 KiB. It checks each page’s CRC, frame boundaries, key ordering, sequence bounds and directory entry without rebuilding row offsets. Packed and oversized pages still use the standard loader. For the first projection on a clean checkpoint with at least 16 pages and 2,048 rows, PulseDB divides pages into four ordered ranges, increasing to eight ranges at 16,384 rows. It can use one thread per range, sharing the same process-wide helper slot as warm verification. The results are assembled in key order and published only after all ranges succeed. Scans with overlay changes retain the ordered row merge.

For scans of at least 128 pages and 8 MiB, one scan per process can use verification helpers. Windows uses up to seven helpers with independent read cursors on the same segment when available. Other platforms use up to one helper. Each participant reuses its own read buffer. Other scans continue on their calling thread without waiting for helper slots. This can reduce single-query latency at the cost of extra CPU and up to 4 MiB of temporary read buffers on Windows for ordinary pages. Tables with split-field catalogs use the ordinary executor. A checkpoint switch can require rebuilding the columns.

The default additional per-store allowance for these columns is the smaller of 8 MiB and `PULSE_CACHE_BYTES`, shared across tables and snapshots. The server option `PULSE_SCAN_CACHE_BYTES` sets an independent cap in bytes. For example, `268435456` permits up to 256 MiB of charged column data in addition to the page cache. Embedded users can call `Database::with_scan_cache_bytes` once immediately after opening the database, before sharing it. This is a runtime setting. It does not reserve the memory up front or limit total process memory. A zero scan allowance or zero page cache disables the column path. Explicit shared memory limits still take precedence. If the columns cannot fit, PulseDB falls back to the row scan. Look for `column_scan` in EXPLAIN ANALYZE and `scan_columns` in page statistics for the allocation limit, usage, peak and rejections. Column data is never written to the WAL or checkpoint.

The `row_cache` and `index_cache` sections report separate hits, misses, evictions, block counts and cached bytes. Both classes use the same `PULSE_CACHE_BYTES` ceiling. Recently probed index pages receive temporary priority. Idle pages can be reclaimed. An index-only query can show zero row reads.

The `index_build` counters distinguish completed sorted runs and merges from `reused` and `rebuilt` definitions on replay. The `active`, `max_active`, `peak_active`, `waiting` and cumulative `waits` fields show sorter contention. Each store admits two sorters at once. Queued work holds its original snapshot and can still conflict at commit. A slot returns when the build ends, even inside a transaction.

`logical_bytes` totals the uncompressed frames of completed sort files. `written_bytes` includes partial output, merge passes and the optional recovery directory. `trimmed_bytes` counts consumed file suffixes released during a merge. `scratch_bytes` and `peak_scratch_bytes` measure live run lengths, including partial output, reopened runs and pinned files. These figures exclude filesystem overhead and spilled row bodies. `page_read_bytes` counts decoded page bytes. Digest reads and directory reads are separate. A rollback can leave cumulative counters above zero after all private files have closed.

Keep the OS temporary directory private and on a volume with enough space for spilled row bodies. Use a disk-backed temporary volume when the dataset exceeds RAM. Scratch files can contain plaintext. An old reader can keep entire files alive. Budget for WAL growth, the next full checkpoint and all retained generations separately. Checkpoint regularly during large imports to reduce the number of uncheckpointed keys. Use small transactions and consider event retention only if consumers can handle gaps.

An index can be created before or after a bulk import. Checkpoint periodically while importing to bound pending keys. Keep room on both the temporary volume for intermediate merges and the database volume for the final run and next checkpoint. Compressibility varies. Several input and output files can coexist. Each committed large index can keep one plaintext-equivalent `pulse-index-*.pidx` cache in the store. Reserve that naming pattern for the engine. A writable restart cleans abandoned files in that namespace. Keep the whole directory private.

On restart, PulseDB verifies a matching cache and reuses its sorted pages. A cache miss or failed digest check causes an automatic rebuild from the logged definition. The fallback needs temporary space and can recur on the next restart. Run a checkpoint after bulk builds to persist the index in PC04 through PC15 and retire the cache. If disk space runs out, restore free space and retry with the original WAL and generations intact. Never edit or remove files while a store is open. See [measurements for both repetitive and varied keys](../benchmarks/runs.md).

The server still needs memory for sparse directories, recent row and membership keys, sort batches, catalog data, retained history, request and result buffers, and in-flight reads. See [measurements and reproduction commands](../benchmarks/lookups.md). A row is limited to 32 MiB encoded and a WAL transaction to 16 MiB. The checkpoint catalog including the page directory is limited to 256 MiB. A store with too much metadata can exhaust memory or fail to checkpoint. Old PC01 and PC02 files require eager legacy row decoding. PC01 through PC03 load legacy indexes into memory. To migrate while preserving the original, stop the old server, retain its verified backup and use the new `compact` command with a fresh destination. Check the destination before switching over. Executables predating PC04 reject that format. Creating a procedure requires its WAL change and PC05. Baseline managed hooks require PC06. Advanced [worker, batch and authentication settings](webhooks.md) require at least PC07 and its WorkerHook log variant. A delivery policy or ordered hook introduces a DeliveryPolicy change and requires PC08. A [security policy](security.md) requires at least PC09. New stores, configured audit budgets and tenant webhooks use at least PC10. Continuous audit capture uses PC11.

### Write timing and tuning

The admin `write_stats.writes` object includes four timing histograms. `append_histogram` measures grouped WAL writes before synchronization. `sync_histogram` measures grouped WAL syncs and `prepare_histogram` measures the sum of preparation time for frames in each successful flush. All three group histograms include audit groups. `direct_sync_histogram` covers direct WAL commits. Each array has eight disjoint buckets with inclusive upper bounds of 1, 2, 4, 8, 16, 32 and 64 ms, then an overflow bucket. Subtract two snapshots from the same open store to measure an interval. Sum the last four buckets for counts over 8 ms. Separate distributions cannot identify whether a slow flush and slow preparation occurred together.

Open **Writes** in the administrator console or send `{"op":"write_stats"}` through the CLI. Group counters under `writes` cover successful grouped writes and standalone audit decisions since open. The separate `direct_commits`, `direct_append_ns` and `direct_sync_ns` totals measure successful ungrouped WAL commits including catalog changes and explicit transactions. Differences across an isolated migration show how much of its elapsed time went to WAL writes and synchronization. Concurrent direct commits also contribute. These timings exclude blob directory synchronization and network response time. The separate `blob_directory` counters include both explicit and grouped barrier calls. Divide queue time by `frames + audit_frames` for the mean per committed frame. Divide group timings by `flushes`. Row and index application, event generation and encoding are included in preparation time. When `halted` is true, stop submitting writes, close the store and reopen it for recovery. A failed view switch can leave a synced frame ahead of the visible snapshot. Reconcile an `UNKNOWN` result using the operation receipt or the recovered business state before retrying. Avoid editing or truncating the WAL. A panic holding the view and log locks leaves the halt flag visible through write diagnostics.

The CLI response includes `queue_depth` and `peak_queue` for current and maximum requests queued since open. Counts include queued validation failures, retries and standalone audit decisions. They exclude work already dequeued. A rejected request can put a denial record on the queue without admitting any mutation. See [decision counters](security.md#audit-storage) for how mixed groups are counted. The write counters include `waits`, `wait_ns` and `max_overshoot_ns` for deliberate waits in groups that published frames. Overshoot measures elapsed wait beyond the oldest request's remaining budget, including time to reacquire the queue lock. Fixed waits contribute to queue delay. Adaptive waits can happen after dequeue and are counted separately. A group can wait several times against one deadline.

| Server variable | Default | Range |
| --- | ---: | --- |
| PULSE_GROUP_MAX | 32, or 64 for Windows servers with adaptive grouping enabled and zero fixed wait | 1–128 requests |
| PULSE_GROUP_BYTES | 4194304 | 1024–16777216 bytes |
| PULSE_GROUP_WAIT_US | 0 | 0–5000 microseconds |
| PULSE_GROUP_ADAPTIVE | 0 | Set to 1 to batch overlapping writes after a slow sync |

With adaptive grouping enabled and a zero fixed wait, a sync taking at least 500 µs with multiple writers sets the next group target to the observed number of requests, capped by `PULSE_GROUP_MAX`. The leader prepares queued requests immediately. It waits only when the queue is empty, the target has yet to be met and at least one frame needs a sync. Each new arrival wakes the leader to resume preparation. All replies still wait for successful sync and publication of the group.

The time budget is one third of the sync duration, capped at 1 ms. Linux raises the cap to 2 ms when the previous publication observed at least three requests. This gives a late writer a chance to share a slow flush and can add delay if the other writers stop. The budget starts at publication. On Linux, if the queue was empty, the timer starts at the first enqueue instead, allowing up to twice the budget or 2 ms, whichever is smaller, for the previous reply and the next request. The Linux deadline is therefore at most 4 ms after publication. Other platforms keep the original deadline. Preparation consumes the budget and later arrivals cannot extend it. The operating system may wake the leader late. A single writer in isolation incurs no deliberate wait. A nonzero fixed wait takes precedence. Embedded callers can enable this with `Database::with_adaptive_groups(true)`. Inspect `adaptive_groups`, `writes.frames`, `writes.flushes` and `writes.wait_ns` in `write_stats` to check the tradeoff between latency and throughput.

Embedded callers can use Database::with_commit_options before sharing the handle. Changing the settings never disables sync. The optional wait ends when the requested number of writers has arrived or the oldest queued request has spent its requested time waiting. OS scheduling can extend the actual wait. A single oversize frame can exceed the group byte target. Use [the write experiments](../benchmarks/writes.md) to choose settings.

## Accounts and MCP

Create an account from an authenticated administrator session with `CREATE USER analyst IDENTIFIED BY @password` and bind a unique password from the calling application. SQL rejects password literals. Then run

```sql
CREATE ROLE reporting
GRANT R ON Retail.* TO reporting
GRANT reporting TO analyst
GRANT RW ON Retail.Inventory TO analyst
DENY ALL ON Retail.Payments TO analyst
SHOW EFFECTIVE PERMISSIONS FOR analyst
```

R grants read access. RW grants read, insert, update and delete. WRITE covers only mutations. SQL primary-key predicates and cascade planning also require read access. The same scopes apply to collections. Use the structured user operation with user, password and ai set to true for a separate AI principal. Grant only the rights needed on affected tables. Do not share the administrator's credentials.

* **Stdio** uses an MCP client configured to run the absolute path to pulsedb with arguments `stdio` and the absolute database directory. Inject PULSE_USER and PULSE_PASSWORD through its private environment. Stop any existing owner first. Stdio protocol output uses stdout.
* **Streamable HTTP** uses the running server's HTTP address with path /mcp. Supply the short-lived bearer from /login. Send fully qualified table names. The transport is stateless and has no OAuth discovery.
* **Verification** runs real rmcp clients with `cargo test --locked --test protocol -- --nocapture`. The client examples are in [protocol.rs](../tests/protocol.rs).

| MCP tool | Input and behavior |
| --- | --- |
| list_tables | No arguments. Returns visible objects. |
| describe_table | table. Returns columns and visible relationships. |
| get_record | table and id. Returns a record or null. |
| get_record_tree | table and id. Lists reachable keys by cascade edges. |
| execute_readonly_sql | sql and optional params. Accepts SELECT or EXPLAIN SELECT. |
| preview_delete | table and id. Computes counts, sample and fingerprint with permission checks. |
| submit_delete | table and id. Creates a pending exact plan for an authorized AI identity. |
| execute_approved_delete | plan. Revalidates, consumes approval and deletes atomically. |

Tool responses are JSON text limited to 64 KiB. Only a separate administrator in the console or the native API can approve a pending plan. Normal MCP identities are read-only. There is no unrestricted SQL or webhook configuration tool. Resources, prompts and delegated authorization are pending.

### Follow an MCP login in Orbit

On the server handling the MCP requests, a human administrator can open [MCP Orbit](studio.md#watch-mcp-calls-in-orbit) from **Live sessions**. For a Studio workspace, connect the MCP client over Streamable HTTP and reuse the same bearer for the calls you want to follow. A new login creates a separate history. A standalone stdio process owns its own store and does not send its events to another server.

The administrative request `{"op":"sessions","orbit":true}` lists logins with MCP activity. Add the numeric `session` from that list to request its most recent 64 events, newest first. Subsequent requests can include the last `revision`. An unchanged revision omits `events`. If the selected login disappears, clear its history. Ordinary accounts and AI identities cannot read this report.

The history lives in memory. It shows operation, timing, outcome, masked SQL, source tables and join conditions. Match counts come from explicit count projections in the query. Orbit does not issue extra SQL to infer them. Parameter values and result records stay out of the report. Use the audit log for durable history. Monitoring grants no write or approval permissions.

## Webhook capacity

Open **Webhooks → Delivery limits** to inspect queue usage and the selected destination. **Refresh metrics** reads current values. Follow the [policy example](webhooks.md#destination-traffic-and-queue-storage) to set a shared request rate, burst allowance, failure threshold, cooldown and store capacity. Take a verified backup and upgrade every reader to at least PC08 before saving a policy or enabling [ordered delivery](webhooks.md#delivery-order).

When a client receives `OUTBOX_FULL`, its write has been rejected. Check **Deliveries** for disabled destinations, paused hooks and delayed retries. Restore the approved route or wait for the receiver to recover. A blocked oldest member can hold up later changes in its ordered group. Review retained successes and dead letters under [history limits](#history-limits-and-safe-retries) before explicitly expiring them. Retry the rejected transaction after capacity returns. Reserve disk headroom for the WAL and checkpoints separately. Reducing the policy limits below existing usage keeps all queued events.

## Local signed webhook

See the [full editor and HTTPS approval workflow](webhooks.md) for managed subscriptions and [worker settings and batch signatures](webhooks.md#parallel-delivery-and-batching) for `PULSE_HOOK_WORKERS` and `PULSE_HOOK_PER_HOST`. This section covers the legacy SQL fixture. Select a saved subscription at the top of **Webhooks** to inspect or pause it. An enabled hook can collect events even when the server has no sender. Check the startup JSON for `"fixture":true`. With `false`, the fixture queue remains pending on disk and appears suspended in **Deliveries** until dispatch is enabled.

| Setting | Legacy fixture behavior |
| --- | --- |
| Trigger | New committed inserts only. Existing rows are skipped. The optional filters require columns named `name` and `purchaseprice`. Leave both blank on `market.receipts`. |
| URL | Legacy fixture hooks share the server’s loopback receiver. For `PULSE_FIXTURE_ADDR=127.0.0.1:9000`, the target is `http://127.0.0.1:9000/events`. The console port belongs to PulseDB. Use a separate port for the receiver. |
| Method and query | Fixed `POST /events` with no query string. Filters select rows and do not become URL parameters. |
| Headers | PulseDB sends `Content-Type: application/json`, `Idempotency-Key`, `X-PulseDB-Timestamp`, `X-PulseDB-Signature`, `X-PulseDB-Delivery-Attempt`, `X-PulseDB-Event-Id` and `X-PulseDB-Webhook-Id`. Managed hooks support additional approved X- headers. |
| API integration | A separate local receiver can verify the signature, select allowed fields and make its own request using a configured URL, method, headers and query parameters. Keep API credentials in the receiver. PulseDB only observes the receiver's response. |

For example, after configuring your receiver to use the same private signing key, start a separate initialized test store from PowerShell 7. Supply the key through the process environment. Check where the receiver sends data before enabling it, since this can also dispatch previously queued payloads.

```powershell
if ([string]::IsNullOrEmpty($env:PULSE_HOOK_KEY) -or [Text.Encoding]::UTF8.GetByteCount($env:PULSE_HOOK_KEY) -lt 32) {
    throw "Set PULSE_HOOK_KEY to the receiver's private signing key first"
}
$env:PULSE_FIXTURE_ADDR = '127.0.0.1:9000'
.\target\release\pulsedb.exe serve .\data\hook-demo
```

In a fresh store populated by the market example, create a hook on `market.receipts` and submit a new receipt through the application. Open **Deliveries** and refresh. A successful response changes the status to `delivered`. No receiver is started by the console. To test the complete flow with a disposable receiver instead, run the protocol test below.

The complete receiver and retry simulation run with `cargo test --locked --test protocol retry_survives_restart -- --nocapture`. For manual operation start your own isolated listener on a free loopback port accepting POST /events. Pass its numeric host and port in PULSE_FIXTURE_ADDR and a randomly generated secret of at least 32 bytes in PULSE_HOOK_KEY to both server and receiver as needed. Leave these variables unset to prevent outbound requests. No user-supplied URLs, redirects or proxies are used. Register the example once as administrator.

```sql
CREATE WEBHOOK AffordableSamsung ON Retail.Products AFTER INSERT WHEN CONTAINS(NEW.Name, 'Samsung', 'ignore_case') AND NEW.PurchasePrice < 200 DESTINATION fixture
INSERT INTO Retail.Products (Id,Name,PurchasePrice) VALUES (82,'Samsung Monitor',149.99)
SHOW WEBHOOKS
```

A matching committed insert queues one delivery. Rollback, non-matching rows and updates do not queue it. A structured hook can restrict its payload using an array of lowercase fields. With no projection it includes the whole row. The filter uses lowercase substring matching and strict numeric less-than. NULL fails a configured predicate. In the console inspect Webhooks and Deliveries. Pausing a hook stops new queue entries and defers future dispatch. It does not recall an in-flight request.

The UTF-8 JSON body contains eventId, deliveryId, webhookId, seq, operation, table, key and current. Read the raw body before decoding. Verify X-PulseDB-Signature as hex HMAC-SHA256 of the bytes `v1.<timestamp>.<delivery-id>.` followed immediately by the original body. Use the X-PulseDB-Timestamp and Idempotency-Key headers. The [Rust verifier](../src/webhooks/sender.rs) accepts timestamps within 300 seconds. Deduplicate by delivery ID in persistent receiver storage before applying effects. X-PulseDB-Delivery-Attempt counts requests. The body and delivery ID survive retries.

The worker expects 2xx. Transport errors, 408, 429 and 5xx retry after 5, 30, 120, 600, 1,800, 7,200 and 43,200 seconds, up to eight attempts. Other responses enter dead_letter. A crash after remote acceptance can cause a repeat. The editor can replay dead letters using their original target. A valid Retry-After can extend a delay to 12 hours. Legacy subscriptions use one in-flight request per hook. The worker pool can send different hooks concurrently. Receivers must tolerate duplicates.

See [schema migrations](migrations.md) for machine-readable errors and [background validation](migrations.md#background-validation) for online changes, polling, cancellation and retry limits. After a restart, inspect [interrupted jobs](migrations.md#resuming-a-job-after-restart) before issuing new DDL.

## Automatic maintenance

The server runs no scheduled cleanup or rotation by default. Configure these options on the host before starting `serve`. Start with conservative thresholds, verify free space for a full generation and **take a verified backup before enabling deletion**.

| Variable | What it controls |
| --- | --- |
| `PULSE_AUTO_CHECKPOINT_BYTES` | Rotate once the active WAL body reaches this many bytes, minimum 4,096. |
| `PULSE_AUTO_CHECKPOINT_SECS` | Rotate after 1 to 31,536,000 seconds with a nonempty WAL. Time starts when the worker first observes work after startup or a rotation. |
| `PULSE_AUTO_RECLAIM` | Omit for manual cleanup. `generations` retires superseded generations. `blobs` also removes verified, unreferenced external values. |
| `PULSE_AUTO_RECLAIM_MIB_PER_SEC` | Optional verification rate from 1 to 4,096 MiB/s. Requires automatic reclamation. |

When a configured shared dirty budget reaches 87.5% occupancy, the byte trigger can fire at half the configured size. If eight or more writes are queued, or a queued write follows a sync of at least 20 ms, an otherwise due rotation may wait up to one second plus the polling interval. Dirty pressure and a WAL at twice the configured threshold bypass this delay. Explicit checkpoints are unaffected. Check `automatic.stall_deferrals` for deferred polls and `automatic.pressure_attempts` for rotations attempted with the early trigger active. Retry backoff and alternation with pending cleanup still apply.

For background pack compaction, enable adaptive layout, a rotation threshold and `PULSE_AUTO_RECLAIM=blobs`. Embedded hosts use automatic rotation with both `reclaim` and `blobs` enabled. The first eligible rotation and every eighth thereafter consider one table in rotation. One partition per turn covers up to 128 consecutive pages, 8,192 base rows and 8 MiB of base pages. A single oversized page is skipped. Table size has no fixed cutoff. Check `pack_partition` (zero-based), `pack_partitions` and `pack_scan_pages`. Incremental checkpoints report affected pages in `repack_pages` and reuse unaffected clean pages. The scan considers up to 32 pack roots and rewrites at most two with at most half the file referenced within the partition and enough transient headroom. It can miss roots beyond the sample. Manual checkpoints skip this work. Expect additional read and rewrite I/O on compaction turns. `compacted_packs` counts selected roots. `pack_local_unused_bytes` estimates bytes unused within the window. Only single-partition scans estimate `pack_dead_bytes`. References elsewhere can keep the old pack live and increase disk use until other partitions migrate. Recovery generations and readers can delay physical deletion.

For example, the following PowerShell settings rotate at 64 MiB or ten minutes and permit generation cleanup only. Use `export NAME=value` for the same variables in a POSIX shell.

```powershell
$env:PULSE_AUTO_CHECKPOINT_BYTES = '67108864'
$env:PULSE_AUTO_CHECKPOINT_SECS = '600'
$env:PULSE_AUTO_RECLAIM = 'generations'
$env:PULSE_AUTO_RECLAIM_MIB_PER_SEC = '128'
pulsedb serve $env:STORE
```

The first threshold reached wins. WAL bytes exclude the header and include audit decisions and export acknowledgements. Empty continuations stay idle. A blocking worker polls every 250 ms after completing a turn, so the thresholds are triggers and can be exceeded. Cleanup runs after detecting a new checkpoint, including manual checkpoints and the latest root on startup. It keeps two recovery points, their dependencies and pinned files. Older stores may need two supported checkpoints before any retirement. Deletion is irreversible. Preview [manual cleanup](#online-checkpoint-cleanup) first if uncertain.

Each turn runs one operation. When both are due the scheduler alternates rotation and reclamation. Cleanup handles up to eight older roots per turn and uses adaptive blob pages starting at eight names with a 25 ms target and a 128-name ceiling. Verification, shared-disk admission, write pacing and reader protections also apply to automatic work. An older reader or concurrent blob writer can defer a sweep. Errors back off independently from one to sixty seconds. No job can make progress after a write halt. Leave enough free space for checkpoints, continuation WALs, backups and archive files. The scheduler cannot guarantee a disk quota.

Use **Writes → Automatic maintenance** or inspect `write_stats.automatic` for the current cut, WAL size, retirement counts, deferred work and retry state. Counters start at open. To stop scheduling, restart without these variables. In embedded use call `with_automatic_maintenance(AutomaticMaintenance { .. })` on an exclusively owned writable handle, then call `maintenance_step()` from a host blocking worker. No timer is created by the library.

See [external audit export](security.md#external-audit-export) for the separate archive worker and [measurements](../benchmarks/rotation.md) for foreground latency and disk usage.

## Checkpoint while serving

Sign in with a human administrator account outside an explicit transaction. Use **Writes → Create checkpoint** or send `{"op":"checkpoint"}` in the CLI. The response gives the snapshot sequence. Repeating at the same sequence reuses the active generation. Another checkpoint or cleanup in progress returns a busy error. Earlier generation files remain on disk until manual or scheduled reclamation. Check free space first. **Never delete or copy individual generations.** An incremental checkpoint can depend on several earlier segments. Use backup or compact for a self-contained copy.

Foreground writes can commit while the snapshot is serialized. They are copied into the new generation before publication. During the last tail sync and manifest switch, writes are mirrored to both logs and may incur extra flush latency. Watch `publishing`, `writes.mirrored_flushes`, `checkpoint.mirrored_commits` (sequence delta) and `checkpoint.handoff_wait_us` (waiting to reacquire the writer lock). The mirror flush count is additional to the usual group and direct counters. An unknown outcome requires recovery and reconciliation. Use `{"op":"write_stats"}` to see the last successful rotation since open. The checkpoint fields include snapshot and publication sequences, elapsed and cumulative writer-lock nanoseconds, segment bytes, copied continuation bytes excluding mirrored writes and bytes copied in the last tail. Before the first rotation these fields are zero. Within `checkpoint.pages`, `written_pages` counts newly emitted pages and `index_bytes` counts their index data. The `reused_pages`, `reused_bytes` and `source_files` fields measure direct references to prior files. A depth of zero indicates a full generation. At depth seven the following rotation consolidates everything, so reserve space and time for a full copy. Every generation writes the entire directory and catalog. See the [incremental results](../benchmarks/indexes.md).

### Checkpoint timing and memory

In Studio open **Operations → Writes → Checkpoint timings**, or read `write_stats.checkpoint.pages`. The timing fields ending in `_us` use microseconds. Page output (`encode_pages_us`) can overlap catalog encoding. `encode_catalog_us` measures work remaining after page output. `file_sync_us` measures the final segment and manifest sync. Early Windows flushes are part of staging. Compare `checkpoint.lock_ns` with `checkpoint.elapsed_ns` to see how much of the rotation held the writer lock.

At 100,000 retained change events, a store without a shared memory group or metadata cap can encode pages and catalog concurrently. Allow up to 100 MiB of queued data per active checkpoint, plus working buffers and pinned snapshots. Stores with a shared memory group or metadata cap keep the serial encoder. An unpaced Windows checkpoint at that event count can start flushing the segment during encoding. It still requires the final sync before publication.

For segments at least 8 MiB, stores without a shared memory group can use a 1 MiB buffer to copy committed WAL between lock acquisitions. The final locked tail is still limited to 128 KiB. With no shared memory group or metadata cap, releasing old in-memory snapshots can continue after durable publication. The next checkpoint, reclamation or shutdown waits for that job. Budget for one retiring generation per store and watch peak memory during dense writes. Event retention and catalog size limits are unchanged.

### Coordinate maintenance across stores

Stores run maintenance independently by default. To allow only one checkpoint or cleanup at a time across cooperating stores, point each process at **the same existing, private directory** on a local filesystem. Use a separate directory for each group. Keep it outside the database directories. The owner needs permission to create and open a zero-byte `pulse-maintenance.lock`. Do not replace or unlink this file while any participant is running. The operating system releases the lock on close or process exit. Network filesystems and untrusted directories are unsupported.

PulseDB also creates a private `pulse-maintenance.queue` subdirectory. Reserve it for the engine. Its registration lock and up to 128 empty ticket files need create, read, write and delete access. A queued job waits for all earlier registered jobs. An interrupted or timed-out job releases its ticket, and subsequent registrations remove unlocked tickets. Every cleanup page and checkpoint must join separately. Already admitted jobs run to completion. The initial registration lock has no guaranteed arrival order. Earlier versions still honor the disk lock but can bypass the queue, so upgrade all cooperating processes for fairness.

`write_stats.maintenance.queued` indicates registration. `ahead` counts earlier tickets that this request has yet to clear, excluding the disk holder. `peak_ahead` and `max_wait_us` record local peaks. The queue and admission wait are bounded. Timeouts and a full queue return `MAINTENANCE_BUSY`. See [turn order and overhead](../benchmarks/fair.md#maintenance-order).

On Windows Command Prompt, set these before launching each server. Choose a directory you control.

```bat
set "PULSE_MAINTENANCE_DIR=D:\PulseShared"
set "PULSE_MAINTENANCE_WAIT_MS=5000"
```

In a Linux shell use the corresponding private directory.

```sh
export PULSE_MAINTENANCE_DIR="$HOME/pulse-shared"
export PULSE_MAINTENANCE_WAIT_MS=5000
```

The settings apply to `serve`, `checkpoint` and `stdio`. Embedded applications can call `db.with_maintenance_dir(path, 5000)?` before sharing the handle. The wait limit is 0–20,000 ms and defaults to 5,000 ms. Zero fails immediately on contention. A native `MAINTENANCE_BUSY` response means the request did no maintenance work. Retry later with backoff. The limit covers waiting for the shared lock. Once admitted, a large job can run longer than the client's request deadline. Inspect the store before retrying an interrupted operation.

**Writes → Shared disk maintenance** and `write_stats.maintenance` show local attempts, waits, timeouts, cumulative wait in microseconds and the current waiting and active flags. Elapsed times reported for checkpoint work and cleanup exclude admission delay. A waiting job reserves the store's checkpoint slot. Foreground commits do not acquire this lock. Previews and paced sweeps also use the slot. Normal reads, index builds, backups, offline compaction and other processes can still compete for disk bandwidth. Expect longer maintenance windows. See the [three-store measurements](../benchmarks/refs.md#shared-disk-contention).

#### Adapt maintenance to local writes

Set `PULSE_MAINTENANCE_TARGET_MS=5` for `serve`, `stdio` or `checkpoint`, or call `db.with_adaptive_maintenance(5)?` before sharing a handle. Choose an integer from 1 to 1,000 ms. Omit the setting to disable it. Either order of the embedded configuration calls works. A standalone checkpoint generally has no local writers to react to.

The target controls how quickly checkpoint staging and verification back off when a write slows down. It cannot guarantee a latency bound. The controller checks local write pressure after 256 KiB to 2 MiB of work. With a writer in flight and four or more slow writes among the last eight, it checks every 1 MiB and requests a 1 ms pause. Each job budgets at most 1 ms of requested sleep for every 4 ms outside adaptive sleep. A late wakeup can exceed this budget and reduces the next allowance. It leaves durability, final publication and the configured verification rate limit intact. The optional shared lock stays held during these pauses.

Check **Writes → Shared disk maintenance** or `write_stats.maintenance.adaptive`. A null value means pacing is off. `samples` counts finished write attempts, including failed attempts. `slow` counts attempts at or above the target. `inflight` counts ongoing writes, `burst_bytes` gives the latest check interval and `pauses` and `paused_us` accumulate actual pauses since startup. `recent_slow` counts slow attempts in the latest eight completions. `overload_checks` counts intervals under sustained pressure and `limited_pauses` counts requests shortened or skipped by the budget. Cleanup's `io.throttle_us` counts only the separate rate limiter. Compare write latency and time to finish maintenance on your workload before enabling pacing permanently. See the [sustained load comparison](../benchmarks/flow.md#sustained-overload) and [earlier measurements at two offered rates](../benchmarks/delta.md#adaptive-maintenance).

#### Directory synchronization and blob commits

Each new external file is synced before installation. Transactions and commit groups that use external values share one directory barrier per commit or group before writing any referencing WAL frames. Reusing an existing file also requires this barrier. Failed transactions and interruptions before WAL append can leave orphans for a later sweep. Backups keep their own per-file publication path.

Inspect `write_stats.blob_directory` or **Writes → Blob commits**. `barriers`, `sync_us` and `max_sync_us` count successful barrier calls and their total and maximum wait since startup. A conflict after a successful barrier can still abort a transaction. These counters exclude file flushes, WAL synchronization and backup copies. Both Unix and Windows request a directory flush. On Windows the service identity needs write access to the store directory as well as the files. A refused or unsupported directory flush fails the operation. Blob commits stop before the referencing WAL append. Once a manifest switch has started, a failure halts writes and requires recovery. Windows also requests write-through moves and a file flush after publication. This additional time falls outside the directory counters. See [the platform limits](architecture.md#publication-and-directory-durability).

### Online checkpoint cleanup

1. Keep a verified independent backup. Run `{"op":"reclaim"}` in the native client or choose **Writes → Preview reclamation**. Inspection allows preview only. Both operations require a human administrator outside a transaction.
2. Review `retiring`, `eligible_files` and `eligible_bytes`. The two latest published checkpoints stay active. `dependency_bytes` covers older generations those checkpoints still use. `pinned_bytes` covers other files held by live views. A pass can retire manifests and free zero bytes.
3. Use `{"op":"reclaim","apply":true}` or the explicit delete button to run a fresh check and remove eligible files. The preview does not lock the selection. Check `removed_bytes`, then repeat the preview if `more` is true or after readers close. Up to 64 additional active manifests retire per pass. Cleanup can also finish previous retirements.

Ordinary reads and writes can continue. Checkpoint rotation and a second cleanup are excluded during verification and deletion. Full segment hashes and WAL checks can cause substantial I/O. Both retained roots must be PC04 through PC15 when there are two or more checkpoints. Older stores may need two new checkpoints at distinct sequences. A failed or interrupted pass can leave retired markers for a later pass. Investigate checksum errors and verify a backup before retrying. There is no automatic fallback to an earlier log.

The initial `pulse.wal` and unmatched generation files stay in place. The normal cleanup command leaves external values untouched. Cleanup provides no secure erasure or power-loss guarantee. See [the recovery rules](architecture.md#online-reclamation).

#### Limit I/O during cleanup

Use **Writes → Pace checks** for a target of 128 MiB/s and at most eight new retirements. The native client accepts one JSON object per line. Preview and apply use the same options.

```json
{"op":"reclaim","max_generations":8,"io_mib_per_sec":128}
{"op":"reclaim","max_generations":8,"io_mib_per_sec":128,"apply":true}
```

`max_generations` accepts 1–64 and defaults to 64. `io_mib_per_sec` accepts 1–4096 and defaults to unpaced. The rate applies to cumulative verified bytes per pass. It can extend the time before another checkpoint can start. It does not cap filesystem read-ahead, metadata operations, sync time, CPU or the total bytes in one pass. Smaller batches can repeat verification work.

The response reports `io.verified_bytes`, `io.segment_checks`, `io.shared_checks_skipped`, `io.directory_barriers` and `io.throttle_us`. Use `io.directory_sync_us` and `io.directory_max_sync_us` to distinguish the total and longest directory wait. A payload-only pass with no pending generation work performs one barrier after deleting files. A preview or empty pass needs none. Larger `max_blobs` values can spread that cost across more names. Windows retirement requests a no-replace write-through move and checks the directory flush before unlinking the corresponding files. See [scheduled load measurements](../benchmarks/sweep.md).

#### Remove unused external values

Choose **Include unused blobs** before previewing. The equivalent native requests are

```json
{"op":"reclaim","blobs":true,"max_blobs":128}
{"op":"reclaim","blobs":true,"max_blobs":128,"apply":true}
```

This is an explicit request to clean both generations and payloads. Embedded callers can pass `ReclaimOptions` to `Session::reclaim_with_options`. The previous `Session::reclaim(apply)` remains generation-only. Keep unrelated files out of the store. A 64-character lowercase hex name is reserved for a content-addressed payload.

The nested `blobs` report lists names examined, references found, eligible files, eligible bytes and bytes removed. The top-level byte and file totals already include them. The default batch covers 128 names and `max_blobs` accepts 1–1024. If `blobs.next_after` contains a string, pass it as `after_blob` for the next preview and corresponding apply, or use **Preview next blob batch**. This cursor is a filename boundary, not a snapshot. Later runs should start again at the beginning to pick up additions and released references.

When `blobs.protected_writes` is positive, cleanup skipped files touched by overlapping writers. Other files can still be removed and the cursor can advance. Run a fresh sweep after the writers finish to revisit skipped names. If `blobs.deferred` is set, finish the outstanding generations, wait for an old reader or staged blob write to end, or retry after competing payload writes stop. At least two valid PC04 through PC15 recovery points are required. A value present only in an old page of a retained parent or an overwritten log entry can stay until later rotations. `historical_blobs` in the integrity report means absent from current rows. That count can include protected files. For an independent copy containing only live payloads use offline compaction.

#### Adaptive blob batches

Set **Include unused blobs → Adapt blob batches** for a 25 ms target. The optional JSON field `blob_target_ms` accepts 1–1,000 ms with `blobs:true`. A Rust caller can use `ReclaimOptions { blobs: true, blob_target_ms: Some(25), ..Default::default() }`. For an exhaustive struct literal add `blob_target_ms: None` to retain fixed sizing.

```json
{"op":"reclaim","blobs":true,"max_blobs":128,"blob_target_ms":25}
{"op":"reclaim","blobs":true,"max_blobs":128,"blob_target_ms":25,"apply":true}
```

The first page examines up to eight names. `max_blobs` remains a hard cap. Pass the applied page's `blobs.next_after` as `after_blob` and keep the target and verification rate unchanged. `blobs.batch_limit` reports the current limit. A successful apply with more names recommends `blobs.next_batch_limit` for that cursor. Previews never train the controller. A new sweep, invalidated continuation, restart or different target can reset the size. Between calls another maintenance operation can replace the hint. File selection is always rechecked.

The target includes verification, pacing, removal and directory synchronization. It excludes shared admission and client overhead. A single scan, large file or flush can overrun it. Sizing does not control generation retirement. Fixed sizes remain available and can finish a sweep sooner. See [cleanup trials](../benchmarks/fair.md#cleanup).

#### Reuse verified blob references

A first batch with more names to process builds exact, sorted sets of external IDs for both checkpoint generations, all retained parent segments and both WALs. A request using `after_blob` can reuse these sets in the same open database. Every continuation still checks both manifests, retained files' metadata and WAL boundaries, verifies new frames and hashes deletion candidates. Restart, rotation, an interrupted generation retirement or missing segment summaries require full checks. An unusable log summary triggers a scan of that log. The active log also falls back after 30 seconds between captures or if it changes outside an observed append.

Omit `after_blob` to start a fresh sweep. Keep the directory private to this process. File metadata cannot detect every kind of damage or outside modification. Run an independent integrity check if storage health is in doubt.

Segment and WAL summaries share the smaller of 1 MiB and one eighth of `PULSE_CACHE_BYTES`. A separate window of sorted filenames can use up to the same allowance again. Both are additional to the page cache. At the default cache size this allows 32,768 binary digests. A separate rolling journal records the latest 1,024 writer touches or fewer when the window holds fewer names. Its payload is at most 32 KiB. Zero disables reuse and forces conservative deferral across blob writes. The full scanner handles overflows. Temporary allocations, a short list of retired manifests and allocator overhead are separate. A completed final apply releases the cache.

Use the exact `next_after` from the last successful page. A continuation preview and its matching apply can share the window. Tracked additions can be merged into the window even if the writer rolled back. An unexplained directory change, overwritten journal, insufficient lookahead or different cursor triggers another directory walk. A restarted sweep always enumerates names. New filenames that sort before the cursor wait for the next sweep.

Look at `io.summary_builds` and `io.summary_hits` for the number of segments summarized and reused. `summary_bytes` is the accounted size of the reference sets including a per-file allowance. `summary_skipped_bytes` counts segment bytes excluded from this pass's checksum reads. `summary_fallbacks` counts abandoned or disabled builds. Raw verification volume is logical byte traffic and can be served by the OS cache.

| Cleanup counters under `io` | Interpretation |
| --- | --- |
| `wal_hits`, `wal_frames` | Reused prefixes and fully checked frames in this call |
| `wal_verified_bytes`, `wal_skipped_bytes` | Log bytes checked and avoided, including boundary checks in the former |
| `wal_summary_bytes`, `wal_fallbacks` | Charge for new WAL summaries and rejected or incomplete summaries |
| `directory_scans`, `directory_entries`, `directory_hits` | Full walks, entries visited across those walks and pages served from memory |
| `directory_bytes` | Bytes of cached names and retired sequence numbers used for selection |
| `directory_merged`, `directory_overflows` | New names added to a window and rescans caused by incomplete writer history |

### Inspect snapshot memory

Use **Writes → Inspect memory** or send `{"op":"memory_stats"}` as a human administrator outside a transaction. The scan counts changed or removed rows retained by the oldest registered view compared with the current one. Bytes are the logical JSON sizes of those old rows. Shared cells are included and external values count only their references. This figure excludes the allocator, indexes, transient operations and changes pinned only by other transactions. The scan briefly retains the views it measures and can take time on large tables.

The inexpensive `snapshots` section of `write_stats` reports open explicit transactions, active checkpoints, oldest sequence and age in milliseconds, and staged WAL bytes. Finish idle transactions to release old versions. A staged change that would cross the 16 MiB transaction body limit aborts the transaction. Split larger imports into smaller transactions if separate commits are acceptable.

## Offline maintenance

Stop the owner first. Supply PULSE_PASSWORD for the bootstrap administrator. Use fresh destination paths on private local storage. The following commands assume the package directory is on PATH.

```sh
pulsedb check retail.db
pulsedb checkpoint retail.db
pulsedb backup retail.db snapshot.db
pulsedb restore snapshot.db recovered.db
pulsedb compact recovered.db compacted.db
pulsedb check compacted.db
pulsedb check recovered.db
pulsedb serve recovered.db
```

Check replays without repairing and verifies primary keys, foreign keys, index contents and referenced payload hashes. Backup and restore copy referenced payloads and publish a fresh snapshot, preserving password verifiers, grants and outstanding deliveries. Never run two copies with the same external receiver without accounting for duplicate deliveries. Verify the restored copy before retiring any prior directory. For offline compaction, open the source for inspection and choose a fresh sibling destination. The command copies each distinct live blob once, writes a new checkpoint, reopens it and verifies its contents. It reports elapsed time and storage counts before and after. Store bytes include generation files, the initial WAL and blob files. Historical blobs are files outside the current row set, potentially needed by earlier recovery points. Never delete them individually. The source remains intact and requires separate space until intentionally retired. Compaction retains receipts, pending deliveries, user state and retained change events.

| Symptom | Action |
| --- | --- |
| Directory locked | Close the other server, stdio process or inspection tool. Do not remove any WAL. |
| TLS failure on reconnect | Read the newly generated server.der from the intended private directory. |
| DENIED | Check the account, scopes, denials, session expiry and child-table permissions. |
| CONFLICT | Restart the entire transaction and recompute decisions. |
| UNKNOWN or connection loss | Inspect the outcome before replaying. Reuse an existing operation ID when supported. |
| Corrupt data | Preserve an offline copy and inspect it. Restore to a new directory from a known valid backup. |
| Missing browser bundle | Run npm ci and npm run build in ui/management, then rebuild the server with the ui feature. |

## Container recipe

The Dockerfile and Compose example are unverified. They deliberately isolate the database inside its own network namespace. The non-root process uses UID/GID 10001, data in /var/lib/pulsedb/store on a named volume, native port 7580 and HTTP health on 8080. Supply PULSE_PASSWORD only for initialization, seeding and the CLI. Use the native package for browser access.

```sh
docker compose build
docker compose run --rm -e PULSE_PASSWORD database init store
docker compose run --rm -e PULSE_PASSWORD database seed store
docker compose up -d
docker compose exec -e PULSE_USER=admin -e PULSE_PASSWORD database pulsedb-cli 127.0.0.1:7580 store/server.der "SHOW TABLES"
docker compose stop
```

For later starts use only docker compose up. The volume persists after stop. Do not publish these HTTP endpoints to a network.

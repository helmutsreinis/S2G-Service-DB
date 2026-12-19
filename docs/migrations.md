# Schema migrations

Run migrations with a dedicated human administrator session at deployment. Forma uses separate catalogue and checkout accounts, both without migration privileges. Take a verified backup before upgrading. The first ledger entry, named index, column default or schema edit introduces a new WAL change and PC12 checkpoints. Upgrade all readers first. Downgrade requires the earlier backup.

## Composite keys and post-load binding

PC13 protects stores that use the extended key definitions or post-load binding. Readers must support PC13 before enabling these features.

```sql
CREATE TABLE demo.parent (tenant text, code int, slug text, PRIMARY KEY (tenant,code), UNIQUE (tenant,slug));
CREATE TABLE demo.child (id int PRIMARY KEY, tenant text, slug text, FOREIGN KEY (tenant,slug) REFERENCES demo.parent(tenant,slug) ON DELETE CASCADE);
```

Pass a composite ID as an array in primary key order for native reads and mutations. SQL mutations bind all components with equality and AND. Unique constraints allow multiple nulls. References skip validation if any component is null. A referenced unique tuple and primary keys cannot be edited in place. Transactions touching extended constraints may conservatively return CONFLICT after concurrent writes. Retry the whole transaction.

For cyclic imports, load tables with their primary and unique keys first. In a separate administrator command, bind all outgoing keys for each previously unbound child. The operation validates existing rows, builds supporting indexes and publishes that table's bindings together. Use a private, unscoped staging database until every table succeeds.

```json
{"op":"bind_foreign_keys","table":"demo.child","foreign":[{"col":"tenant,slug","parent":"demo.parent","target":"tenant,slug","action":"cascade"}]}
```

The example command applies to a child created without the inline foreign key above. Use fully qualified parent names. See the [PostgreSQL mapping limits](../tools/postgresql/README.md) before migrating a live application.

Send the following command using `Session::run`, the native client or authenticated HTTP.

```json
{
  "op": "migrate",
  "version": 1,
  "name": "initial_shop",
  "statements": [
    "CREATE DATABASE IF NOT EXISTS shop",
    "CREATE TABLE IF NOT EXISTS shop.products (id BIGINT PRIMARY KEY, title TEXT)",
    "ALTER TABLE shop.products ADD COLUMN IF NOT EXISTS pickup_days INT NOT NULL DEFAULT 2",
    "CREATE INDEX IF NOT EXISTS by_title ON shop.products(title)"
  ]
}
```

Versions are consecutive and store-wide, starting at 1 and ending at 4,096. Use an identifier for the name and fully qualify table names. Supply 1 to 128 complete SQL strings, at most 1 MiB of JSON. Migrations accept schema statements only and run outside user transactions. Concurrent migration submissions serialize. Unrelated commits can produce `CONFLICT`. Retry the entire command with identical input. For an unknown outcome, reconnect and check `SHOW MIGRATIONS` before retrying.

The ledger and changes commit together. The response includes `applied` and a migration record containing version, normalized name, SHA-256 checksum of the serialized SQL array, administrator, time, preparation duration in milliseconds and commit sequence. Resubmission returns `applied: false` for the same version, name and checksum. Even whitespace edits change the checksum. Never edit an applied migration. Add the next version instead. A matching ledger entry does not detect later manual changes.

## Schema inspection and changes

Use `SHOW DATABASES`, `SHOW TABLES`, `DESCRIBE TABLE shop.products` and `{"op":"indexes","table":"shop.products"}`. Read permissions filter table and column visibility. Administrators can inspect the ledger and index names. Guarded creation returns false without another change for a matching definition. A different table definition raises `SCHEMA_MISMATCH`. The table check compares the entire stored definition, including added columns. Use the ledger to avoid rerunning earlier definitions after evolution.

```sql
ALTER TABLE shop.products ADD COLUMN IF NOT EXISTS summary TEXT
ALTER TABLE shop.products RENAME COLUMN summary TO description
ALTER TABLE shop.products DROP COLUMN IF EXISTS description
DROP INDEX IF EXISTS by_title ON shop.products
ALTER TABLE shop.products RENAME TO inventory
```

Send one statement per command. Use `CREATE COLLECTION IF NOT EXISTS` for document collections. Index names are table-local. Earlier stores identified indexes by column sequence, so an existing index covering the same ordered columns can satisfy a guarded create. Inspect the index list for the actual name. For unnamed indexes, the structured drop operation also accepts the column sequence.

Adding a required column to populated tables needs a non-null scalar default. Defaults are limited to 1,024 encoded bytes. The engine rewrites existing rows for backfills, renames and column removal. Budget enough memory and disk and schedule large changes during quiet periods. A concurrent checkpoint can return a retryable conflict. The engine rejects key or indexed column changes and incompatible dependencies. Type conversion, online background rewrites and general constraint editing are outside this implementation.

**Destructive operations** include `TRUNCATE TABLE shop.inventory` and `DROP TABLE IF EXISTS shop.inventory`. These clear retained change events for the table without generating individual delete events. Outstanding consumer cursors and several other dependencies block the operation. Remove dependencies intentionally. Use regular deletes when row events are required.

## Stable errors

Use the response error code or Rust `Error::code()`. The Forma adapter exposes `error.code`. Never classify errors by matching text.

| Codes | Meaning |
| --- | --- |
| `NO_DATABASE_SELECTED`, `DATABASE_NOT_FOUND` | Missing selection or unknown database during creation or USE |
| `DATABASE_EXISTS`, `TABLE_EXISTS`, `COLUMN_EXISTS`, `INDEX_EXISTS` | Duplicate object |
| `TABLE_NOT_FOUND`, `COLUMN_NOT_FOUND`, `INDEX_NOT_FOUND` | Missing schema object |
| `SCHEMA_MISMATCH` | Incompatible guarded definition |
| `DEPENDENCY_EXISTS` | A dependent constraint, policy or object blocks the change |
| `MIGRATION_MISMATCH` | Version gap or changed migration |
| `INVALID` | Syntax, unsupported operation or other validation failure |

See the [Forma migration](../examples/storefront/demo.mjs) and [engine tests](../tests/migrations.rs).

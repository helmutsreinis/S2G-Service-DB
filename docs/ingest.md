# Conflict handling, prepared commands and bulk loading

These operations use the existing transaction log. They require a server that recognizes the new commands. They do not change the checkpoint format. Send one SQL statement per request.

## Conflict handling

```sql
CREATE TABLE demo.parts(id INT PRIMARY KEY, sku TEXT UNIQUE, qty INT CHECK(qty>=0), label TEXT);
UPSERT INTO demo.parts(id,sku,qty) VALUES(1,'A',4);
INSERT INTO demo.parts(id,sku,qty) VALUES(2,'A',9)
  ON CONFLICT(sku) DO UPDATE SET qty=excluded.qty;
INSERT INTO demo.parts(id,sku,qty) VALUES(1,'A',5) ON CONFLICT DO NOTHING;
```

The example leaves one row with ID 1 and quantity 9. UPSERT matches the primary key and writes only supplied non-key, non-tenant fields on a match. An input must be a valid insert candidate including required fields. Defaults, generators and checks run before conflict selection. A named sequence can advance even on a skipped row. The merged row also undergoes normal update validation.

Use a primary key or ordinary unique constraint in declaration order, including composite keys. A secondary index without a unique constraint cannot arbitrate a conflict. Null components of a unique key do not match. Targetless DO NOTHING also checks partial uniqueness. DO UPDATE accepts comma-separated assignments of the form `col=excluded.col` with that column present in the input. Expressions, partial-index targets, WHERE and RETURNING are unsupported.

```json
{"op":"upsert","table":"demo.parts","row":{"id":2,"sku":"A","qty":9},"target":["sku"],"set":["qty"],"operation_id":"import-42-part-A"}
```

For DO NOTHING use `"nothing":true`. Add `"any":true` without a target to skip any duplicate. A single input returns an action of insert, update or skip and the affected ID when available. Use `rows` for 1–1,024 objects and receive ordered IDs and action counts. Skips can have null IDs. Inputs run in order, so repeated keys can update an earlier row in the same statement. Counts describe selected actions. Only actual row changes enter the ordinary commit event path. An unchanged update can count as an update with no change event.

These operations require a non-agent session. Conflict resolution requires read and insert access, plus update access for an update action. Column-limited accounts cannot use conflict resolution. Tenant-hidden matches fail closed. For a scoped account, targetless DO NOTHING also rejects a secondary duplicate whose visibility cannot be established. Explicit transactions using conflict resolution conservatively return CONFLICT on an intervening commit when publishing writes. Retry the whole transaction.

## Prepared statements

```json
{"op":"prepare","name":"stock","sql":"SELECT qty FROM demo.parts WHERE sku=@sku"}
{"op":"execute_prepared","name":"stock","params":{"sku":"A"}}
{"op":"prepared_stats","name":"stock"}
{"op":"deallocate","name":"stock"}
```

Use the same authenticated session. Both embedded Rust Session and the native async Client expose prepare, execute_prepared and deallocate. Node pools provide [connection-local reuse](../drivers/node/README.md). These are protocol commands. The separate `execute` command still consumes a deletion approval.

- Templates support SELECT and data mutations. Keep identifiers fixed and bind values through named parameters. A missing parameter fails before execution. The selected database must still match. Preparing parses the statement. Table resolution, permissions, constraints and parameter checks run at execution.
- Each session holds up to 32 names. SQL text is limited to 32 KiB and a serialized template to 64 KiB. Use parameters for private values because literal SQL values stay in the template. Closing a session releases its statements.
- Each prepared SELECT retains one access path. Hits rebuild lookup keys, membership probes and range windows from the current arguments. The query still resolves projections, checks permissions and predicates, and opens the current snapshot. Schema epoch, policy revision, account catalog, primary key, index count, binding counts, tenant scope and table size bucket guard reuse. EXPLAIN costs a fresh plan. Skewed parameter distributions can favor different paths. Deallocate and prepare again to reset a cached choice.
- Execution supports normal statement cancellation. Pass `operation_id` and, if required by retention, `operation_seq` on a prepared autocommit mutation. The receipt covers the bound command.

## Compact batches

```sql
BULK INSERT INTO demo.parts(id,sku,qty) VALUES @rows
```

Bind `{"rows":[[3,"B",1],[4,"C",2]]}`. The equivalent native request is below.

```json
{"op":"bulk_insert","table":"demo.parts","columns":["id","sku","qty"],"rows":[[3,"B",1],[4,"C",2]]}
```

Supply 1–8,192 arrays of exactly the declared width. Column names appear once. Add `"upsert":true` to enable conflict handling with the same optional target, set and nothing fields. The response gives inserted, updated and skipped counts. Use insert_many when generated IDs are required.

Each batch is atomic. It still pays for indexes, authorization, checks, foreign keys, events and durable publication. Native frame limits, expanded write and 16 MiB WAL limits can require smaller batches. A rejected row rolls back the batch. For larger transfers, send bounded requests with distinct stable operation IDs and keep a source progress marker. Reconcile unknown outcomes before advancing. Independent requests commit separately. See the [benchmark](../benchmarks/ingest.md).

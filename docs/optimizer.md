# Planning and online index builds

## Measure selectivity

```sql
ANALYZE demo.events
SHOW STATISTICS demo.events
EXPLAIN ANALYZE SELECT id FROM demo.events WHERE category = @category
```

Run each statement separately. Human administrators can analyze a table with up to 64 secondary indexes. This scans their full contents. The report shows the analyzed row count and sequence, subsequent writes, staleness and per-index counts. A table with no statistics returns null. ANALYZE writes the catalog and audit trail, so plan for WAL and checkpoint space. Use the same or a newer engine for recovery after using it. Older binaries cannot replay the new WAL record.

Each distribution counts distinct serialized index keys, stores counts for up to 16 repeated values under their digests and keeps up to 128 systematic integer samples for single INT or BIGINT indexes. The samples come from physical key order and can be biased. Digests and samples are sensitive catalog data. Protect WAL, store and backup files accordingly.

Fresh statistics inform equality, membership and integer range costs. Access restrictions can force generic estimates. Prepared statements retain their parsed form but re-evaluate physical costs for analyzed tables on each execution. The planner ignores distributions after more than 10% as many row writes as the analyzed row count. Index creation, index removal and truncation clear the statistics. Re-run ANALYZE after substantial changes. Estimates never remove the predicate checks.

## Combine filters

```sql
SELECT id FROM demo.events WHERE (category = 'a' OR category = 'b') AND id BETWEEN 10 AND 50
SELECT id FROM demo.events AS e WHERE NOT EXISTS (SELECT 1 FROM demo.links AS l WHERE l.event_id = e.id)
```

Ungrouped SELECT projections support LOWER, UPPER, LENGTH and OCTET_LENGTH on a single text column. Null inputs yield null. LENGTH counts Unicode scalar values and OCTET_LENGTH counts UTF-8 bytes.

AND binds more tightly than OR. Disjunctions use a scan and can evaluate both sides. One EXISTS or NOT EXISTS probe can correlate a qualified outer column to a compatible indexed inner column by equality. Use the inner column first. The inner query must have the form shown. Both sides enforce permissions and row visibility, and a null outer value has no match. The probe shares the million-candidate join budget. Nested subqueries and multiple subqueries are unsupported.

## Build while writes continue

Standalone autocommit CREATE INDEX can reconcile up to 256 distinct changed keys while inspecting at most 8,192 intervening row events. It uses old and current row values. A gap in retained history, changed authorization, conflicting schema or excessive backlog can require a retry. Recovery rebuilds a reconciled index from authoritative rows. The last reconciliation runs under the writer lock and can require disk reads.

Human administrators can also submit a background build outside a transaction through the native command API.

```json
{"op":"start_index","table":"demo.events","column":"category,id","index":"category_id"}
```

Pass the returned numeric job ID to `{"op":"index_job","job":1}` or `{"op":"cancel_index","job":1}`. Poll for running, completed or failed. Failures include an error code. Cancellation is cooperative and can lose the race with commit. The store permits two active background jobs and keeps up to 16 recent handles. These IDs are process-local. Inspect the catalog after a restart. A successful build has the same durable publication and audit as synchronous CREATE INDEX. Other schema changes remain synchronous.

See [snapshot streaming and independent reads](streaming.md) and [synthetic measurements](../benchmarks/optimizer.md).

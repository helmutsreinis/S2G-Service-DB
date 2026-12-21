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

AND binds more tightly than OR. Disjunctions use a scan and can evaluate both sides. One EXISTS or NOT EXISTS probe can correlate a qualified outer column to a compatible indexed inner column by equality. Use the inner column first. The inner query must have the form shown. Both sides enforce permissions and row visibility, and a null outer value has no match. The probe shares the million-candidate join budget. Use at most one subquery per level. Single-column IN subqueries may nest up to three levels, each with a 65,536-row and 8 MiB limit subject to the configured response ceiling. Above 4,096 distinct non-null keys the planner avoids expanding the membership list into individual index probes. The executor checks membership by binary search.

## Join planning

For an inner equality join over compatible indexed or scalar columns, the planner compares both outer inputs. It prices each input's filters, estimated rows, and work to probe the other side. The estimate uses uniqueness and average secondary-index fanout when available. Equal costs preserve the written order. Prepared joins are costed again on execution. LEFT JOIN preserves the left input. Restricted column or tenant access disables reordering. The multi-table executor filters protected inputs before partitioning.

- An indexed lookup can use a primary or secondary equality key. A checked nested loop handles unsupported keys.
- In a two-table plan, an unindexed inner input with 8–8,192 rows and at least eight estimated outer candidates can build a hash table containing join values and primary keys. It falls back to a scan on external values or when its estimated footprint exceeds 2 MiB. Matching rows still pass visibility, ON and WHERE checks.
- EXPLAIN reports `join_outer`, `join_method` and `join_access`. EXPLAIN ANALYZE reflects hash fallback. Administrators can see the chosen `join_cost` for reordered or compared plans and actual `join_candidates` for the execution. Estimates are relative work units. Candidate counts exclude hash construction.

### Multi-table plans

A SELECT can join up to eight relational tables with distinct aliases. Each ON clause connects the new table to one earlier alias using a compatible scalar equality followed by up to 31 AND terms. Qualify columns and give repeated names distinct output aliases. Unqualified columns and SELECT * refer to the first logical table.

```sql
EXPLAIN ANALYZE SELECT s.name AS site, d.id AS device, e.id AS event
FROM demo.sites s
JOIN demo.devices d ON s.id = d.site_id
JOIN demo.events e ON d.id = e.device_id
WHERE e.id = @event
```

For connected inner joins the planner tries each table as the starting point. It costs primary and secondary equality lookups, integer ranges and scans for that input. It then greedily adds an adjacent table using the estimated cost and fanout of the edge. A selective predicate on the last table can make it the first input. Original WHERE predicates remain in force. LEFT JOIN or restricted access keeps the written order throughout the chain. Cyclic conditions, cross joins, OR within ON and exhaustive plan search are outside this grammar.

A structured SELECT can supply an array of up to seven objects in `join`. The two joins above are represented as follows.

```json
[
  {"table":"demo.devices","alias":"d","a":"s.id","b":"d.site_id","left":false},
  {"table":"demo.events","alias":"e","a":"d.id","b":"e.device_id","left":false}
]
```

The existing single-object join remains supported. EXPLAIN shows `join_outer` and an ordered `join_steps` array for the multi-table executor. Administrators can inspect the estimated total cost and actual join candidate and partition counts with EXPLAIN ANALYZE. The candidate limit is one million across the chain. Keep result ordering explicit when changing data or indexes.

### Compound joins and predicate pushdown

```sql
SELECT l.id AS line_id, p.amount AS amount
FROM sales.lines l LEFT JOIN sales.prices p
ON l.region=p.region AND l.sku=p.sku AND p.valid_from<=l.sold_at
WHERE l.region IN (1,2) AND (l.status='open' OR p.amount>0)
```

All ON terms must compare compatible integer, text or boolean columns across the same two aliases. Equality terms form one key in written order. A matching composite primary or secondary index can serve that key. Otherwise the graph executor hashes tuples. Any NULL component prevents a match. Additional inequalities are checked before deciding whether a left row needs NULL extension. In structured commands append `"terms":[["l.sku","=","p.sku"],["p.valid_from","<=","l.sold_at"]]` to the join object with `a` and `b` naming the first equality.

The graph executor evaluates mandatory comparisons, IN lists and null tests on visible input rows before combining them. A condition inside an OR stays in the final filter, even when another conjunct can move. IS NULL on the nullable side of a LEFT JOIN stays there too. Removing a matching row early could manufacture a NULL result. All WHERE conditions run again on the joined row. LIKE and subqueries remain final filters.

EXPLAIN lists `pushed_filters` by alias and `residual_terms` per edge. The administrator's EXPLAIN ANALYZE adds `filtered_inputs`, a count of failed early checks. Repeated probes can count a row more than once. Index skips are excluded. See [measurements](../benchmarks/online.md).

### Partitioned hash joins

A large unindexed inner side can use `partitioned_hash` when a smaller in-memory build or reverse indexed lookup is unavailable. The multi-table executor can also choose partitions when an in-memory hash cannot fit or access is restricted. Each side is split into 4–32 temporary partitions by join value. Files contain join keys and row identifiers. Matching compares the full serialized scalar or tuple key within a bucket. Null keys never match. Each hash chunk targets 2 MiB or 8,192 tuples. With skew, later chunks reread the opposite partition. Unmatched left rows are emitted only after scanning that entire partition.

Partition files and intermediate matches use the same checked temporary storage and disk quota as external sorting. A quota failure aborts the query. The operation can write all intermediate matches before the first result, even with LIMIT. Wide keys, many matches per key or severe skew can increase I/O. See [measurements](../benchmarks/join-planning.md).

## Ordering and grouping

For example, compare the following with EXPLAIN ANALYZE.

```sql
SELECT category, id FROM demo.events ORDER BY category DESC LIMIT 50
SELECT category, COUNT(*) AS hits FROM demo.events GROUP BY category ORDER BY hits DESC, category
```

For one scalar ordering field on an unrestricted scan, PulseDB can use a complete secondary or primary index. It sorts a directory of up to 2,048 distinct typed values totaling at most 256 KiB of serialized keys. Each secondary value leads to an ordered list of primary keys. LIMIT can stop those probes early. The initial directory pass can still visit the entire index, even for EXPLAIN. The `visited` metric counts outer records separately from that work. A covering projection can read the key and membership suffix directly. The snapshot caches one directory or fallback decision. When the directory overflows, `index_merge` sorts the typed index values and primary keys. A covered projection can be reconstructed from them. Other queries fetch row bodies for the output window. This still reads the index keys and may require temporary storage. Non-covering residual filters, sparse indexes, unsupported types and multiple sort terms fall back to ordinary execution. For an explicit LIMIT up to 1,024 both merge paths can discard rows outside the best K in each block. Large retained keys can still require a spill.

UNION, INTERSECT and EXCEPT feed mapped rows into the sorter with one bit identifying the originating input. The merge combines bits for each distinct row. UNION ALL skips that pass. COUNT(DISTINCT column) sorts group and argument pairs, then passes one row per pair into the normal aggregate path. Count-only set queries skip output sorting.

The general sorter builds stable runs of up to 4,096 entries with a 1 MiB estimated block target. Each temporary file uses length and CRC checks. Pairwise merges preserve input order among ties. Use a unique final ORDER BY term for repeatable order across plans. A single intermediate entry can exceed the target and must fit 64 MiB serialized. The target excludes allocator overhead, individual large values, merge buffers and final response storage.

GROUP BY retains up to 1,024 group states with a 1 MiB estimated target. On overflow, the existing states enter the sort ahead of later rows, so checked SUM and AVG continue in encounter order within each group. The merge then needs one active accumulator. Global aggregates use one accumulator directly. An explicit ORDER BY can sort the grouped output separately.

EXPLAIN reports `sort` as `index`, `index_merge` or `merge` for ordered results. Administrators see `spill_runs` in EXPLAIN ANALYZE, counting initial flushed blocks across grouping and sorting. A merge plan can execute entirely in memory. Temporary files share the store's `PULSE_TEMP_BYTES` limit. Input and output runs coexist during merges. A quota error aborts the query. Files use the system temporary directory and can contain plaintext values. Protect that directory along with the store. [Stream behavior](streaming.md) and [measurements](../benchmarks/external.md) cover resource lifetime and tradeoffs.

## Build while writes continue

Standalone autocommit CREATE INDEX can reconcile up to 256 distinct changed keys while inspecting at most 8,192 intervening row events. It uses old and current row values. A gap in retained history, changed authorization, conflicting schema or excessive backlog can require a retry. Recovery rebuilds a reconciled index from authoritative rows. The last reconciliation runs under the writer lock and can require disk reads.

Human administrators can also submit a background build outside a transaction through the native command API.

```json
{"op":"start_index","table":"demo.events","column":"category,id","index":"category_id"}
```

Pass the returned numeric job ID to `{"op":"index_job","job":1}` or `{"op":"cancel_index","job":1}`. Poll for running, completed or failed. Failures include an error code. Cancellation is cooperative and can lose the race with commit. The store permits two active background jobs and keeps up to 16 recent handles. IDs survive restart. Use [list_jobs and resume_job](migrations.md#resuming-a-job-after-restart) to inspect interrupted work and restart the build. A successful build has the same durable publication and audit as synchronous CREATE INDEX. The same registry also supports [schema validation and publication](migrations.md#background-validation).

See [snapshot streaming and independent reads](streaming.md) and [synthetic measurements](../benchmarks/optimizer.md).

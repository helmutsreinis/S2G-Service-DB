# PulseDB and PostgreSQL on S2G automation workloads

This report records the original baseline. The [follow-up comparison](automation-upgrade.md) reruns the same cases after the driver, SQL and write changes.

**Keep PostgreSQL as the application database.** The .NET 10 PulseDB driver handled the tested ownership rules, selected workflow reads, counters and structured query nodes. A workflow editor read required multiple statements. PostgreSQL-specific SQL and some of the application model would need porting.

## What ran

The [local comparison project](../drivers/dotnet/Automation/README.md) compiled source files directly from S2G-Pulse-Web revision `47b7306`. The app defaults to Npgsql, and its Compose file specifies PostgreSQL 16. The published app targets .NET 9 and EF Core 9. This experiment used .NET runtime 10.0.16, EF Core 10.0.15, Npgsql EF provider 10.0.4, PostgreSQL 16.16 and the working PulseDB driver and release Rust server based on `6ad2191`. No shared database, live credentials, hosted web service or marketplace data participated.

* The actual S2G `LeaseService` ran against both providers. Each trial checked owner renewal and release, expiry and takeover, stale fencing tokens and 20 two-client races for a job token. Every race had one winner and the stored owner matched the winner. The tests also checked transactional rollback, matched-row cleanup and pagination.
* The [query node](../drivers/dotnet/Automation/FixtureQueryNode.cs) ran the S2G query builder, payload validation, parameter conversion and output shaping. The PostgreSQL branch used S2G's own `PostgresQueryService`. The PulseDB branch used the native .NET ADO.NET driver with an adapter for signed structured requests. Both passed page retrieval, a left join with explicit aliases, a count over a range, prefix filtering and insert, update, read and delete with bound parameters.
* The [EF workload](../drivers/dotnet/Automation/Workload.cs) reproduced persistence and query patterns from `WorkflowService` and `WorkflowExecutionService` with linked entities. Each fresh store had 1,000 workflows, 4,000 nodes, 3,000 directed connections, 1,000 canvas records and 1,000 executions. The final read checked every execution counter after tracked saves and four concurrent writers incrementing separate keys. Lease contention was tested separately.
* The [six-table EF model](../drivers/dotnet/Automation/ApplicationDbContext.cs) uses a common lowercase test schema. PulseDB stores GUIDs as strings, UTC times as ticks, display coordinates as strings and synthetic asset bytes as base64 text. PostgreSQL uses native types. This does not test numeric comparisons on coordinates, large assets, the full Identity model, partial unique indexes, the existing migrations, the UI or the scheduler.

## Compatibility findings

| Check | PostgreSQL | PulseDB |
|---|---|---|
| Direct SQL with an IN list or IN subquery | Both passed | Both passed |
| Quoted PostgreSQL identifiers and explicit LIKE ESCAPE | Both passed | Both rejected. The adapter handles simple lowercase identifiers and PulseDB's implicit backslash escape. |
| ILIKE, CTE, ROW_NUMBER, JSONB key existence, aggregate FILTER | All five passed | All five examples rejected |
| Editor query including nodes, incoming and outgoing links, and canvas assets | Passed | EF rejected a join to a derived table before execution |
| Same graph in four reads under one stable snapshot | Passed | Passed, including link directions and exact asset bytes |

These nine direct SQL probes intentionally test dialect differences. The ratio of passed probes cannot estimate what fraction of application queries will work. The node adapter uses explicit aliases to preserve expected join output names and rejects RETURNING requests. It does not convert arbitrary PostgreSQL queries. A single PulseDB process and two clients do not establish multi-host failover behavior.

## Driver change

A preliminary run with workflows, nodes, executions and leases took **52.281 ms median** for one workflow with four nodes using `Include(...).SingleAsync(...)`. A direct primary-key predicate on the joined table returned the same children in 0.791 ms. The [provider](../drivers/dotnet/PulseDB.EntityFrameworkCore/Queries.cs) now emits that direct predicate for a simple equality on a single primary key with a constant limit of one or two and no offset. Other limited collection reads retain the parent-key subquery. The change leaves the child rows unrestricted by the parent limit.

The [packaged driver tests](../drivers/dotnet/EfTests/Program.cs) passed, including a parent with two children, a childless parent, a missing key, varying parameters, an offset, the four-minute foreign-key workload and crash recovery with 100,000 rows and a pending import. The initial comparison and final trials used different fixture sizes. The direct-key control in the final trials provides a same-run check.

## Timings

Four independent Windows runs alternated the first provider. The stores ran on the same host, one workload at a time after the separate EF stress suite finished. Each case warmed up for 12 operations. The two median columns are medians of the four trial medians. The two p95 columns are medians of trial p95s. Times are milliseconds. The sample count is per trial and provider.

| Operation | Samples | PostgreSQL median | PulseDB median | PostgreSQL p95 | PulseDB p95 |
|---|---:|---:|---:|---:|---:|
| Structured query node, sorted page of 10 | 160 | 0.539 | 0.591 | 0.670 | 0.830 |
| Execution lookup by workflow ID | 400 | 0.578 | 0.465 | 0.781 | 0.608 |
| Workflow with four nodes via SingleAsync | 160 | 0.797 | 0.823 | 1.039 | 1.075 |
| Direct-key control for the same graph | 160 | 0.720 | 0.865 | 1.054 | 1.167 |
| Complete editor graph in one statement | 80 | 2.175 | Unsupported | 2.928 | Unsupported |
| Complete graph in four reads | 80 | 2.351 | 7.803 | 2.925 | 10.264 |
| 50 personal workflows with 200 nodes | 40 | 4.832 | 19.407 | 6.613 | 24.614 |
| 20 most recent workflows for one owner | 160 | 0.715 | 1.232 | 0.909 | 1.712 |
| Workflow and execution join, top 10 | 120 | 0.828 | 1.174 | 1.082 | 1.633 |
| Counts and sums grouped by status | 80 | 0.746 | 3.683 | 0.938 | 5.153 |
| Lease renewal | 100 | 0.692 | 3.598 | 0.902 | 4.223 |
| Execution lookup and tracked save | 100 | 1.276 | 3.561 | 1.994 | 4.218 |
| Four writers incrementing counters | 240 | 0.786 | 5.444 | 1.312 | 5.785 |

PulseDB's execution lookup latency was about 20% lower. For the one-workflow read with four nodes, median latency differed by only 0.026 ms. When loading the complete editor graph, PostgreSQL's native query took 2.175 ms. The snapshot alternative took 2.351 ms on PostgreSQL and 7.803 ms on PulseDB. Personal workflow lists took about four times as long on PulseDB.

The largest differences were in repeated writes. Four writers completed a median **653 increments/s on PulseDB and 1,706 increments/s on PostgreSQL**. The aggregate throughput and individual operation latency differ because multiple requests are in flight. Lease renewals took 5.2 times as long on PulseDB at the median. These are good candidates for profiling sync time, per-command overhead and write batching before considering an application migration.

The [100 per-trial summaries](automation-dotnet.jsonl) include p99 and throughput. Timing includes context creation for EF operations, connection reuse, result materialization and the stated assertions. The node timing includes builder execution, signed payload validation and output formatting. Each provider used a four-connection pool. PulseDB used native TLS. PostgreSQL used loopback TCP without TLS with fsync and synchronous_commit checked on. Results reflect the two client/server stacks and mappings on one Windows machine. They do not predict hosted PostgreSQL latency, full workflow throughput or durability under power loss.

# PulseDB Studio for Windows

Use this guide to set up a workspace, investigate a slow query, transfer PostgreSQL data or recover a local store. The screenshots use disposable sample data. Your ports, row counts and permissions will differ.

[Connect](#connect) · [Back up and restore](#back-up-and-restore) · [Import PostgreSQL](#import-postgresql) · [Investigate a slow query](#investigate-a-slow-query) · [Find](#find-tables-and-tools) · [Compare schemas](#compare-table-schemas) · [Explore and edit rows](#explore-and-edit-rows) · [Review a cascade](#review-a-cascade) · [Manage access](#manage-access)

## Navigation and appearance

Use the four groups across the top of the workspace. Choosing a group opens its first tool. The other tools in that group appear beside it or underneath on smaller screens. **Ctrl+K** jumps directly to a tool in any group.

| Group | Tools |
| --- | --- |
| **Query** | SQL Editor, ER Diagram, Query Builder, Procedures |
| **Data flow** | Webhooks, Deliveries, MCP |
| **Access** | Users, Approvals |
| **Operations** | Monitor, Sessions, Activity, Writes |

Choose **Light mode** in the top-right corner of the Windows toolbar. Choose **Dark mode** to switch back. Studio remembers the setting on this PC and updates all open workspaces without reloading them. In the browser, use the sun or moon on the sign-in screen or workspace toolbar. The browser saves its preference for the current origin when local storage is available.

![Windows connection manager in light mode](studio/connections-light.png)

![Query group with the SQL editor, navigator, results and inspector in light mode](studio/orders-light.png)

## Connect

Extract the entire Windows x64 package and run **PulseDB Studio.exe**. Keep the bundled server and **Transfer** directory alongside the application. Windows needs the Microsoft Edge WebView2 Runtime. PostgreSQL transfer also needs Node.js 22 or newer on PATH.

For a first run, choose **Open retail sample**, set an admin password and sign in as `admin`. The exercises below use that store. Studio saves connection metadata locally. It does not save database passwords.

![Connections with an example public HTTPS server profile](studio/https.png)

| What you have | Choose | What happens |
| --- | --- | --- |
| A new local store | **Create database** | Pick a new folder. Choose an admin password and leave the sample checkbox clear for an empty store. |
| A closed store on this PC | **Local folder** | Studio starts its bundled server. Disconnecting stops the managed server. |
| A running local process | **Running server** | Enter `127.0.0.1` and the HTTP port printed at startup. The native TLS port belongs to drivers. |
| An HTTPS endpoint | **Running server** | Enter the root URL, such as `https://db.example.org:8443`. Leave **Port override** blank and choose **Test connection**. |

**Test connection** checks readiness. Authentication happens when you open the workspace. If a folder is already in use, attach to the running server. Local ports may change after a restart.

### Configure a remote endpoint

The server listens on loopback. On the server host, set `PULSE_STUDIO_ORIGIN` to the exact HTTPS origin before starting the standalone server. Omit a trailing slash and the default port 443. Use a TLS reverse proxy with a trusted certificate. Restrict access to authorized administrators. Preserve the external Host including any nondefault port and the browser Origin. Forward only these routes to the local HTTP port.

| Method | Route | Purpose |
| --- | --- | --- |
| GET | `/health` | Readiness |
| POST | `/login` | Authenticate |
| POST | `/api` | Run workspace commands |
| POST | `/export` | Stream data |

Keep credentials out of the endpoint URL. If readiness succeeds but login returns 403, check the forwarded Host and Origin against the configured value. The desktop app supplies its own editor assets. Public MCP access is excluded.

## Back up and restore

Save open SQL files, commit or discard drafts, then disconnect the store. In **Connections**, select **Local folder**, choose the source directory and expand **Offline tools**. Enter the source admin password.

![Offline integrity, backup, restore and compaction actions](studio/offline.png)

1. Run **Check integrity**. A successful result shows the sequence, table count, row count and size.
2. Choose **Back up** and select a private parent directory outside the source. Studio creates a timestamped folder and runs another integrity check against the copy. Protect the backup like the original. It contains user data and account records.
3. For a recovery rehearsal, select the backup as the source, choose **Restore as new** and select a private destination. Open the verified result as a separate local connection. Compare the sequence and row counts with the backup and run representative queries.
4. **Compact to copy** builds a separate generation. Check the resulting database before deciding whether to switch stores. The original remains in place.

If a check fails, keep the original and inspect the error before retrying. An interrupted copy can leave a partial directory. See [operations and recovery](operations.md).

## Import PostgreSQL

Start from a managed **Local folder** or **Create database** workspace. Choose **Import PostgreSQL** in the Windows toolbar. A store can contain several named databases. The wizard creates a database inside the open store or adds new tables to an existing one. It requires access to the managed server's native TLS port and certificate.

![PostgreSQL import wizard with masked connection string entry, source fields and destination choices](studio/import.png)

1. Use a read-only PostgreSQL account. Paste a URL or .NET connection string into the masked input and choose **Fill connection fields**, or enter the fields separately. Review the parsed host, port, database and login before connecting.
2. Keep TLS verification enabled. Supply a local PEM trust file for a private certificate authority. Studio preserves required SCRAM channel binding and ignores other driver options.
3. Choose **Inspect source** to review proposed table names, primary keys, column counts and conversions to text. **Scan all rows** reads the source to estimate row counts and projected bytes. A scan can take time. Neither action writes to PulseDB.
4. Back up the destination, pause other writers and review existing grants. Use a lowercase destination name beginning with a letter. Choose **Create new database** or **Add tables to existing database**. The second mode rejects collisions, including an existing `pulse_manifest`. It never merges matching rows.
5. Enter the destination PulseDB password, choose **Import and verify** and confirm the source and destination. Watch the copy, constraint and verification phases. Refresh the navigator when verification finishes.

Example input formats using fictitious credentials

```text
postgresql://reader:example%40value@pg.example.org:5432/shop?sslmode=verify-full
Host=pg.example.org;Port=5432;Database=shop;Username=reader;Password='example;value';SSL Mode=VerifyFull
```

Source inspection, scanning and import use separate snapshots. Batches commit independently. If a transfer stops, inspect the destination before retrying. Partial tables can remain. A completed transfer includes a manifest entry you can inspect with this query, replacing `shop_copy` with your database name.

```sql
SELECT id, metadata FROM shop_copy.pulse_manifest WHERE id = 'complete';
```

PostgreSQL roles, row security policies, views and trigger behavior need separate review. Check [type conversions, unsupported features and verification](../tools/postgresql/README.md) before allowing application traffic.

## Configure alerts

Select the bell in the top toolbar. In **Rules**, tick the checks you want, enter whole-number thresholds and select **Save rules**. All checks start disabled. Windows saves the rules locally per connection profile and login. The browser stores them per site and login. **Reset defaults** followed by **Save rules** turns all checks off.

![Alert center with session and performance rules](studio/alert-rules.png)

| Rule | Initial threshold | What Studio measures |
|---|---:|---|
| Slow query | 30 s | Elapsed time of a running request |
| Blocked request | 5 s | Time waiting for an identified blocker |
| Idle transaction | 60 s | Idle time within an open transaction |
| Mean sync time | 10 ms | Added sync time divided by new flushes between checks |
| Writer queue | 5 | Writers waiting |
| Active WAL | 512 MiB | Active write-ahead log size |
| Webhook backlog | 100 | Pending deliveries |

Studio checks enabled sources every five seconds while signed in with the workspace visible. Session rules need administrator access. Monitoring rules need access to Monitor. Studio may miss short events between samples. A mean needs two consecutive readings and at least one flush. Blocker detection has the same coverage as Live Sessions. For unattended monitoring, use a separate monitoring service.

![Simulated threshold breaches with blocker IDs and an acknowledged slow request](studio/alerts.png)

At or above a threshold, **Incidents** shows the largest current value for each rule, the peak and the time Studio first observed it. **Open Sessions** or **Open Monitor** takes you to the relevant tool. **Acknowledge** silences that rule for the current incident. **Mute 15 min** suppresses notifications while checks continue. An access error leaves the last readings visible with a warning. Fix permissions and save the rules again to retry.

**History** holds the last 50 cleared incidents in memory until you reload or leave the workspace. It contains no SQL text. Alerts appear inside Studio and never cancel a request or disconnect a user.

## Investigate a slow query

Open **Operations → Sessions** as a human administrator. **Live sessions** docks the same inspector beside an editor. Each row represents a login. The same account can have multiple sessions, and a session can have multiple requests.

![Live Sessions showing a login idle in a transaction and its masked last SQL statement](studio/sessions.png)

1. Set the sample interval and slow-query threshold. Try **Long running**, **Idle in transaction**, **Rollback required** or a username filter. Transaction age measures time since the transaction started. An idle transaction can retain a snapshot without running SQL.
2. Choose **Waiting** to see a sampled group commit or migration wait. Follow the session and query link to the coordinator. **Blocking** shows the reverse relationship. A group commit coordinator can be flushing several writers together. Seeing it here alone is no reason to cancel it.
3. Choose **Capture diagnostics** before intervening. The frozen JSON includes the filtered logins and up to 60 recent global samples. It omits SQL text. Review usernames and database names before sharing.
4. Select another login and confirm **Kill query** for a specific cancellable request. Successful cancellation discards that transaction and its uncommitted changes. A request may already have finished or passed the cancellation point.
5. Use **Disconnect session** to invalidate the selected login and request cancellation of its controllable work. Admitted writes finish. A connection pool can log in again. Check the application or its access settings if sessions keep returning.

The report covers up to 512 valid logins. Polling can miss short statements. The wait links cover group commits and migrations only. HTTP logins can remain visible after a client closes until logout or expiry. **Activity** is the separate audit view.

![Monitor displaying write, flush, queue and webhook trends](studio/monitor.png)

Open **Operations → Monitor** to correlate wait spikes with queued writers and sync time. If the oldest snapshot is growing, check **Writes** and compare it with the age of idle transactions.

Hover over a chart to inspect the same instant across all six charts. Click to pin it, or focus the timeline and use the arrow keys to step through samples. Polling continues while pinned. **Unpin** returns to the latest values. A pin expires as its sample leaves the selected history window. Use **Pause** to keep an incident in view. The server details below the charts always show the last successful poll.

**Export CSV** downloads every sample in the visible history window, including UTC timestamps, the six chart measurements and the write halt flag. A `series_start` of 1 marks a new measurement series. Unavailable rates and intervals without a measured sync time have blank fields. The file excludes SQL text, user names and connection details.

## Find tables and tools

Press **Ctrl+K** or choose **Find**. Type part of a table, database or tool name. For example, `retail orders` finds the orders table and `sessions` finds the activity inspector. Move through matches with the arrow keys and press Enter to open one. Press Escape to return without opening anything.

![Quick finder with a pinned orders table](studio/finder.png)

Pin frequently used tables with the pin button. Pinned tables appear first, followed by recently selected tables. The finder lists up to 80 matches at a time. Narrow the search to see others. Pins and recent selections are local to the current workspace session.

## Compare table schemas

1. Open **Compare schemas** in the top bar and select a table. Choose **Save baseline** before making changes.
2. After a migration, reopen the dialog and choose **Compare now**. For a side-by-side comparison, choose another readable table in the same workspace first.
3. Review added, removed and changed definitions. Clear **Differences only** to show unchanged entries. **Replace baseline** captures the selected table again. **Clear baseline** removes the snapshot.

![Schema comparison highlighting column and key differences](studio/schema-compare.png)

This check reads visible schema metadata only. It covers column types, sizes, nullability, generated flags, primary keys, unique keys and foreign key destinations and delete actions. Permissions can change what appears. It does not compare data, defaults, check expressions, index definitions or grants. A baseline lasts until cleared, replaced or the workspace session ends.

## Explore and edit rows

Select **retail.orders** in the navigator. Right-click a linked **customerid** or press Shift+F10, then choose **Follow foreign key**. The parent opens in a parameterized tab. Choose **Back** to return to the original filter and page.

![Orders grid showing the foreign key and cascade preview menu](studio/follow.png)

Use a simple single-table query with complete keys for row actions. Finish staged edits before following a reference. Null keys, ambiguous joins and missing composite key columns can prevent navigation.

Double-click an editable cell or press F2. Enter stages a change. **Rollback** discards the local draft. **Commit** lets you review up to 64 changes before they are sent atomically. If a row has changed since loading, refresh it and reapply the intended edit. SQL tabs in one workspace share a transaction.

### Find a previous statement

Open **History** below the SQL editor to search the last 100 statements by SQL text. Choose **Failed only** to investigate errors or **Slowest first** to review execution time. Selecting an entry opens its SQL in a new tab without running it. Check parameters before execution. **Clear history** removes the in-memory statement list and resets the filters.

### Watch the result of a query

Choose **Compare** to pin a baseline. Check manually or every 3, 10 or 30 seconds. **Use latest** resets the baseline. Leaving Compare stops the watch.

![Compare highlighting a changed product name and an added row](studio/compare.png)

The query must return the complete primary key from one qualified table and fit on one page, up to 1,000 rows and 1 MiB. A removed result can mean that a row no longer matches the filter or falls outside the limit. Confirm before interpreting it as a deletion.

### Design and explain a query

Use **ER Diagram** to explore declared relationships and select **Related only** to isolate a table. **Query Builder** lets you review joins and generated SQL before opening it in the editor.

![Relationship diagram from the sample store](studio/relationships.png)

Choose **Explain** to inspect the plan. **Analyze query** executes the SELECT. Check the filters and parameters first.

![Graphical execution plan in the SQL workspace](studio/plan.png)

## Review a cascade

Right-click a row with a complete primary key and choose **Preview cascade delete**. Review each table, including rows marked **Set null**. The example shows nine deletions across five tables. Filtering changes only the preview display.

![Read-only cascade preview with dependent orders selected](studio/cascade.png)

1. As an authorized operator, choose **Request approval**. The request expires after five minutes.
2. A different administrator opens **Access → Approvals → Review rows** and selects **Approve reviewed plan**. Approval alone leaves the data in place.
3. The requester reviews the plan again, selects **Execute approved plan**, types `DELETE` and confirms. Recheck the affected tables afterward.

The workflow requires autocommit. The server checks permissions and the reviewed data again. Studio refuses previews exceeding 500 affected rows or 2 MiB of row details. Independent approval applies to this cascade workflow. Direct SQL and ordinary grid operations retain their existing permissions.

## Manage access

Choose **Access → Users → New operator** to create a login without table grants. Grant only the access needed. Compare the operator with another login in **Effective access** and select **Differences only**. Tenant rules, column restrictions, account status and expiry still apply.

![Table-level permission comparison between operator and administrator](studio/permissions.png)

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+1 | Open Connections |
| Ctrl+K | Find a table or workspace tool |
| Ctrl+N | New connection |
| Ctrl+Tab | Switch workspaces |
| Ctrl+W | Disconnect the workspace |
| Alt+N | New SQL tab |
| Ctrl+Enter | Execute the selection or current statement |
| Ctrl+Space | SQL completion |
| Shift+F10 | Open the result cell menu |
| F2 | Edit an eligible cell |

For build instructions and the complete feature list, see [PulseDB Studio in the README](../README.md#pulsedb-studio).

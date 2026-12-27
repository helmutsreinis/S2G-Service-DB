# PulseDB Studio for Windows

Use this guide to set up a workspace, investigate a slow query, transfer PostgreSQL data or recover a local store. The screenshots use disposable sample data. Your ports, row counts and permissions will differ.

[Connect](#connect) · [Deploy over SSH](#deploy-over-ssh) · [Back up and restore](#back-up-and-restore) · [Import PostgreSQL](#import-postgresql) · [Investigate a slow query](#investigate-a-slow-query) · [Find](#find-tables-and-tools) · [Compare schemas](#compare-table-schemas) · [Integration builder](#integration-builder) · [Explore and edit rows](#explore-and-edit-rows) · [Review a cascade](#review-a-cascade) · [Manage access](#manage-access)

## Install the signed Windows release

1. Download **PulseDB-Studio-win-x64.zip** and **SHA256SUMS.txt** from the [Studio 0.3.0 release](https://github.com/helmutsreinis/S2G-Service-DB/releases/tag/studio-v0.3.0). Choose the portable ZIP under **Assets**. The source archives require a build.
2. In PowerShell, open the download directory and run the checks below. Use a fresh extraction folder. The ZIP checksum covers the whole package. Windows Authenticode verifies the publisher and timestamp on the Studio executable.

```powershell
$expected = ((Get-Content .\SHA256SUMS.txt -First 1) -split '\s+')[0]
if ((Get-FileHash .\PulseDB-Studio-win-x64.zip -Algorithm SHA256).Hash -ne $expected) {
    throw 'Archive checksum mismatch'
}
Expand-Archive .\PulseDB-Studio-win-x64.zip -DestinationPath .\Studio-0.3.0
$app = '.\Studio-0.3.0\PulseDB-Studio\PulseDB Studio.exe'
$sig = Get-AuthenticodeSignature -LiteralPath $app
if ($sig.Status -ne 'Valid' -or !$sig.TimeStamperCertificate -or
    $sig.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'SIA S2G') {
    throw 'Check the Studio signature before opening the app'
}
$sig | Format-List Status, SignerCertificate, TimeStamperCertificate
```

3. Keep the entire extracted folder together. Open **PulseDB Studio.exe** on Windows x64 with the Microsoft Edge WebView2 Runtime installed. The desktop runtime is bundled. PostgreSQL import requires Node.js 22+ on PATH. Building a migration project requires the .NET 10 SDK and restored dependencies.
4. Choose **Open retail sample** to try the editor. Open **retail.orders**, right-click order 11 and choose [View referencing rows](#find-rows-that-reference-a-record). Use **Open filtered** to inspect its items or payments.

When upgrading, back up your store, finish outstanding edits and exit Studio from the tray before switching folders. Keep the previous folder until you verify the new version. The [deployment guide](deployment-migrations.md) covers schema changes and recovery.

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

For a first run, choose **Open retail sample**, set an admin password and sign in as `admin`. The exercises below use that store.

On Windows, select **Remember password on this PC** before signing in with the profile's database user. After a successful login Studio saves the password in Windows Credential Manager. Next time choose **Use saved password**. To replace it, enter the new password, select **Update saved password** and sign in. Choose **Forget** on the sign-in screen to remove it. Only enable this on a trusted Windows account.

![Desktop sign-in with a saved credential](studio/saved-login.png)

Each credential belongs to one profile, endpoint or local folder, and user. Duplicating a connection does not copy its credential. Changing the endpoint or user, or removing the profile, removes the old credential. Studio never writes passwords to the connection catalog. Verify the destination before using a saved password, especially when reusing local forwarded ports.

![Connections with an example public HTTPS server profile](studio/https.png)

| What you have | Choose | What happens |
| --- | --- | --- |
| A new local store | **Create database** | Pick a new folder. Choose an admin password and leave the sample checkbox clear for an empty store. |
| A closed store on this PC | **Local folder** | Studio starts its bundled server. Disconnecting stops the managed server. |
| A running local process | **Running server** | Enter `127.0.0.1` and the HTTP port printed at startup. The native TLS port belongs to drivers. |
| An HTTPS endpoint | **Running server** | Enter the root URL, such as `https://db.example.org:8443`. Leave **Port override** blank and choose **Test connection**. |

For a local folder or new store, select **Allow up to 256 MiB for analytical scans** when repeated aggregates on large tables need more memory. This setting is saved per profile. Disconnect before editing, then save and reconnect. It sets an upper bound for the bundled server’s additional column cache. The default remains 8 MiB. Running servers manage their own memory settings.

For multiple simultaneous writers, select **Enable adaptive group commit for concurrent writes** on a local profile. Disconnect before editing and reconnect to apply. The bundled server can collect up to 64 requests into one durable flush. This may add waiting time at low concurrency. The option is off by default and has no effect on a separately hosted server.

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

## Deploy over SSH

In Studio 0.3.0 for Windows, open **Connection Manager → Deploy over SSH**. Each install creates a fresh store, a named database and a dedicated service. Use an isolated development machine with synthetic data. This workflow does not upgrade existing services or copy your local database.

![Deploy over SSH with the Windows service option selected](studio/deploy-ssh.png)

### Prepare the target

Install the Windows OpenSSH client on the Studio PC. Verify the server's SSH host key fingerprint through a trusted channel and enroll it in your known hosts before deployment. Test key authentication with `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes operator@db.example.org`. Use a default key or SSH agent. Studio will not prompt for an SSH password or trust an unknown host.

| Target | Requirements | Example installation for `retail` |
|---|---|---|
| Linux x64 or ARM64 | systemd, Bash, root or non-interactive sudo for Bash, useradd, runuser, getent, ss, curl and GNU core utilities | Binary under `/opt/pulsedb-retail`, store at `/var/lib/pulsedb-retail/store`, dedicated system user and `pulsedb-retail.service` |
| Windows x64 | Administrative SSH session, Windows PowerShell 5.1 with Add-Type and .NET Framework, sc.exe and icacls | Bundled server and service host under `%ProgramFiles%\pulsedb-retail`, store under `data\store`, virtual account `NT SERVICE\pulsedb-retail` |

For Linux, build this revision on a compatible Linux system with `cargo build --locked --release --bin pulsedb`. Copy `target/release/pulsedb` to the Studio PC and select it in the dialog. The Windows ZIP does not include Linux binaries. Only use trusted binaries that support `init PATH --database NAME`. A matching transfer hash alone cannot establish provenance.

### Install and connect

1. Select the OS. Enter the host, login, SSH port and two distinct free database ports above 1023. Start the database name with a lowercase letter and use up to 22 lowercase letters, digits or underscores.
2. Select **Check host**. Review the service, paths, ports and SHA-256 against your trusted build. Changing the settings invalidates the check.
3. Enter and confirm a new PulseDB admin password and select **Review and deploy**. Approval repeats the host checks and uploads the server. Studio sends the password over SSH standard input for initialization. Neither the service configuration nor its arguments contain it.
4. Studio checks the remote loopback health endpoint before enabling automatic startup. Copy and run the tunnel command on your PC. Keep the terminal open while connected. In Studio choose **Running server** and enter `127.0.0.1`, the forwarded HTTP port and `admin`. If local port 8080 is occupied, change the first 8080 in `-L 127.0.0.1:8080:127.0.0.1:8080` to a free port and use that port in Studio.
5. Verify the service after a planned reboot with `systemctl status pulsedb-retail` or `Get-Service pulsedb-retail`. Reopen the tunnel and confirm the database is present. Closing Studio or the tunnel leaves the service running.

An interrupted installation can leave a directory, account or service behind. Before retrying, inspect the service and its logs with `journalctl -u pulsedb-retail` or Windows Event Viewer. Preserve any initialized store. Studio refuses conflicting installations and does no automatic cleanup.

### Deployment test coverage

The Studio-generated Linux installer ran over SSH against a disposable Ubuntu 24.04.5 x64 guest. A deliberately corrupted upload failed SHA-256 verification before store or service creation and left its uploaded file under /opt. A valid upload initialized the database and started the service. A duplicate deployment failed the existing-installation check. Both listeners bound to 127.0.0.1. After reboot, the boot ID changed, systemd reported the service enabled and active, and /health returned ready.

The rehearsal used the generated script with a test SSH client and a Linux debug binary. It did not exercise the Windows desktop SSH transport, Windows service installation or ARM64.

## Back up and restore

Save open SQL files, commit or discard drafts, then disconnect the store. In **Connections**, select **Local folder**, choose the source directory and expand **Offline tools**. Enter the source admin password.

![Offline tools including recovery preview](studio/offline.png)

**Preview recovery** checks for a zero-filled WAL suffix on a disconnected local store. Preserve a separate backup and stop all writers first. Review the checkpoint, sequence and valid and trailing byte counts. Cancel to leave the store untouched, or choose a private location and approve recovery into a new folder. Studio verifies the copy and leaves the original in place. Zeroed bytes could have replaced committed writes. Reconcile receipts and backups before connecting to the copy. See the [offline recovery guide](pc17.md#offline-recovery-of-a-zero-filled-wal-suffix).

1. Run **Check integrity**. A successful result shows the sequence, table count, row count and size.
2. Choose **Back up** and select a private parent directory outside the source. Studio creates a timestamped folder and runs another integrity check against the copy. Protect the backup like the original. It contains user data and account records.
3. For a recovery rehearsal, select the backup as the source, choose **Restore as new** and select a private destination. Open the verified result as a separate local connection. Compare the sequence and row counts with the backup and run representative queries.
4. **Compact to copy** builds a separate generation. Check the resulting database before deciding whether to switch stores. The original remains in place.

If a check fails, keep the original and inspect the error before retrying. An interrupted copy can leave a partial directory. See [operations and recovery](operations.md).

## Migration Manager

From **Connections**, choose **Local folder**, select the existing store and open **Migration Manager**. Disconnect the store first, including any other server using it. The manager takes exclusive access during each operation. It works with a whole local store, including every logical database in the folder. Attached HTTP servers and public URLs have no offline file access.

![Migration Manager showing applied history, pending SQL and a simulated schema comparison](studio/migrations.png)

1. Enter the store's **admin** password and choose **Load history**. The latest version appears first. Select any entry to see the migration name, operator, local time, commit sequence, preparation time and checksum. The ledger contains checksums rather than the original SQL. Keep your release files.
2. Choose **New version** for the next number, paste a native migration command, or use **Open JSON** for one command or an ordered array. **Save as** saves the plan alone. Keep files outside the store and protect SQL that contains sensitive defaults. For a .NET project, use **Discover EF Core 10** below. Studio does not infer schema changes from application models or translate PostgreSQL migration history.
3. **Preview** lists pending SQL. The manager compares supplied historical versions with the ledger, skips exact matches and rejects changed history or a gap before a pending version. Preview does not validate SQL or examine every row. Read every statement, including defaults and destructive changes.
4. **Simulate on copy** runs the pending versions on a full temporary backup. Studio compares table definitions and indexes after each version, reports total rows and tables, verifies integrity, reopens the copy and rechecks its catalog and ledger. A plus indicates an addition, a minus a removal and a tilde a changed value. The comparison is a summary. Read the SQL for effects such as sequence creation or data truncation. No web server, webhook dispatcher or automatic job recovery runs on the copy. Resolve interrupted schema jobs before migrating.
5. **Approve and apply** becomes available only after successful simulation. Choose a private backup parent outside the store, review the target folder and version range, then explicitly confirm. Cancelling leaves the store unchanged. Editing the plan or password clears approval. The worker repeats the simulation under the store lock, checks the plan, location, sequence, history and schema results, then creates and verifies a fresh backup before submitting any approved migration. A stale result requires another simulation.
6. Verify history and the backup path. Test representative reads and writes before reopening traffic. Each version commits separately. If a later version fails or the worker stops, reload history and inspect the backup before deciding how to proceed. A warning after an integrity check can mean changes already committed. Restoring a backup loses later writes unless reconciled separately.

For example, the following plan assumes version 1 already created shop.orders. Replace names and version numbers with those for your own release.

```json
{
  "version": 2,
  "name": "order_delivery",
  "statements": [
    "ALTER TABLE shop.orders ADD COLUMN delivery TEXT NOT NULL DEFAULT 'standard'",
    "CREATE INDEX by_delivery ON shop.orders(delivery)"
  ]
}
```

Allow space for a full copy in the current user's temporary directory, schema rewrites and the retained backup. Both copies contain account records and user data. Temporary copies are removed after normal completion. An abrupt termination can leave a private `pulse-rehearsal-*` directory. Simulation checks engine behavior on the current data. It cannot certify application compatibility, available disk during actual execution or migration timing under load. See the [deployment and rollback runbook](deployment-migrations.md).

### Discover EF Core 10 migrations

![Studio comparing a discovered EF Core project with the local store and rehearsing two pending versions](studio/ef-migrations.png)

1. Select the disconnected local store and open **Migration Manager**. Enter the admin password to preview automatically. You can discover the plan without the password and choose **Preview** after entering it.
2. Select **Discover EF Core 10…** and choose the **project containing the migrations**. This may be a separate class library from the startup project. Choose a trusted local `.csproj` targeting `net10.0`, or select a compiled .NET 10 migrations DLL with its dependencies beside it. Project discovery requires a compatible SDK and restored packages. The helper uses the x64 ASP.NET Core 10 runtime, including for DLLs.
3. Review the trust prompt. Project builds use Release configuration without package restore and can update bin and obj. Studio loads migration types in a separate process. It does not launch your application, construct the context, or pass its database password or store path to discovery. **Only open code you trust.** Build targets, module initializers, constructors and Up methods can execute with your Windows permissions. The worker is not a security sandbox. Discovery can evaluate migrations for multiple contexts and versions before you select a target.
4. Choose the **DbContext** when several are available, then select **Apply through**. Studio orders migration IDs, translates Up operations with the PulseDB provider and compares that series with the store-wide ledger. The upper panel shows the read-only plan through the selected version. The lower panel shows only pending SQL. Selecting an earlier version than the applied head cannot downgrade the store.
5. For example, with v1 and v2 applied, selecting v4 previews v3 and v4. **Simulate on copy** verifies both pending versions. Inspect the changes, choose **Approve and apply**, select a private backup parent and confirm. Changing the context or target clears prior approval. The approved SQL is a snapshot. Rediscover after editing project files. Studio does not rebuild during approval.
6. **Save as** exports the selected native plan without credentials. **Close EF** returns to the editable JSON workflow. Reload history after applying and verify that the application sees the expected versions.

Discovery reads standard EF Core 10 Migration classes with Migration and DbContext attributes. PulseDB supports a subset of schema operations. Unsupported SQL steps, foreign provider annotations, missing dependencies or changed ledger checksums can block the plan. A blocked migration also blocks later versions. Inspect the first error and select an earlier compatible target if appropriate. Use a reviewed PulseDB migration series for imported PostgreSQL data. An Npgsql project or an existing PostgreSQL history table alone cannot establish a matching PulseDB ledger.

## Import PostgreSQL

Start from a managed **Local folder** or **Create database** workspace. Choose **Import PostgreSQL** in the Windows toolbar. A store can contain several named databases. The wizard creates a database inside the open store or adds new tables to an existing one. It requires access to the managed server's native TLS port and certificate.

![PostgreSQL import wizard with masked connection string entry, source fields and destination choices](studio/import.png)

1. Use a read-only PostgreSQL account. Paste a URL or .NET connection string into the masked input and choose **Fill connection fields**, or enter the fields separately. Review the parsed host, port, database and login before connecting.
2. Keep TLS verification enabled. Supply a local PEM trust file for a private certificate authority. Studio preserves required SCRAM channel binding and ignores other driver options.
3. Choose **Inspect source** to review proposed table names, primary keys, column counts and conversions to text. Inspection reads only the PostgreSQL catalog and makes no destination changes.
4. Back up the destination, pause other writers and review existing grants. Start the destination name with a lowercase letter and use up to 64 lowercase letters, digits and underscores. Studio converts uppercase letters to lowercase and replaces hyphens and spaces with underscores as you type or paste. Other invalid edits are rejected. Check the resulting name in the confirmation dialog. Choose **Create new database** or **Add tables to existing database**. The second mode rejects collisions, including an existing `pulse_manifest`. It never merges matching rows.
5. Enter the destination PulseDB password, choose **Import and verify** and confirm the source and destination. Studio scans each source table once during the copy. Progress shows rows scanned, rows checked by reading back committed batches, and the volume of mapped rows in MiB. Studio then applies constraints and indexes and verifies the destination. For a separate read-only size estimate, use the [optional CLI scan](../tools/postgresql/README.md#inspect-and-scan). Refresh the navigator when verification finishes.

![Example import progress with simulated order data](studio/import-progress.png)

Each phase has its own progress bar. Tables have equal weight. During copy, Studio uses PostgreSQL planner statistics to estimate progress within the current table. The speed is the average number of rows checked per second since copying started. The time remaining covers the current phase only. Missing or stale estimates and uneven table sizes can affect accuracy. When row estimates are unavailable, Studio uses elapsed time per completed table, or displays **Estimating…** until it has enough information.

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

### Keep alerts running on Windows

1. Sign in, enable rules under the bell and verify the checks are succeeding.
2. Select **Tray alerts** on the Windows toolbar and confirm. This applies to all open workspaces for this launch. Inactive workspaces continue checking every five seconds.
3. Close the window with **X**. The Studio process, signed-in sessions, open transactions and managed local servers stay running. Commit or roll back pending transactions before leaving. Disconnect any workspaces you don't need.
4. Right-click the tray icon and choose **Send test notification** to check Windows notification settings. Alerts include the profile and rule names, which may appear on the lock screen. Windows settings and Do Not Disturb can suppress banners.
5. Double-click the icon or launch Studio again to return. **Stop monitoring and open Studio** restores normal foreground checks. Choose **Exit PulseDB Studio** to disconnect and stop managed servers.

The monitor stops after full exit or Windows sign-out. It does not install a service or automatically sign in again. If a check fails, reopen Studio and check the bell for details. Sign in again if the login expired.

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

## Inspect the latest checkpoint

Open **Operations → Writes → Checkpoints** and expand **Checkpoint timings** after a checkpoint completes. Compare **Writer lock held** with **Elapsed** to distinguish time blocking writers from work that can run alongside them. **WAL copy wait** measures time the checkpoint spent waiting for the writer lock.

On large stores the server can encode the catalog while writing pages. **Remaining catalog work** shows the time spent finishing the catalog after page output. **Final file sync** excludes background flushes. The timings are diagnostic intervals and do not account for every part of the total. Older servers without this breakdown still show the checkpoint summary.

## Find tables and tools

Press **Ctrl+K** or choose **Find**. Type part of a table, database or tool name. For example, `retail orders` finds the orders table and `sessions` finds the activity inspector. Move through matches with the arrow keys and press Enter to open one. Press Escape to return without opening anything.

![Quick finder with a pinned orders table](studio/finder.png)

Pin frequently used tables with the pin button. Pinned tables appear first, followed by recently selected tables. The finder lists up to 80 matches at a time. Narrow the search to see others. Pins and recent selections are local to the current workspace session.

## Explore table dependencies

Right-click a table in **Database Navigator** or focus it and press **Shift+F10**. Select **Dependencies & relations**. You can also choose **Show in ER diagram**, **View data** or **Generate SELECT**. Generating SQL opens an editor without executing it.

![Table context menu in the database navigator](studio/table-menu.png)

- **References** shows the parent tables this table depends on. For example, orders.customerid points to customers.id.
- **Referenced by** shows child tables that depend on this table. In the retail sample, order items and payments reference orders.
- The arrow follows each child column to its parent column. Composite keys show the column pairs together. Delete and update rules describe what happens when the referenced parent key is removed or changed.

![Foreign key relationships and cascade rules for retail orders](studio/table-dependencies.png)

Select a related table name to follow another level. Use the back arrow to return. Filter by table, column or constraint, use the arrow beside a related table to view its rows, or choose **ER diagram** for a focused view within the database. Toggle **Related only** to show the rest of the diagram.

Studio reads schema metadata for the current account, independent of the navigator filter. It does not scan table rows. Refresh after schema changes. The list includes declared foreign keys visible to your account. It cannot infer dependencies in application code or ad hoc SQL. Finish an open editor transaction before inspecting dependencies.

### Find rows that reference a record

Right-click a row number or any cell and choose **View referencing rows**. Use a single-table result that includes the full primary key. Finish pending edits first. Even with several rows selected, Studio looks up just the record you right-clicked.

![Referencing tables and matching counts for one order](studio/row-references.png)

- Studio reads the current record by primary key, then counts matching rows in each visible table with a direct foreign key to it. A zero means no current matches. An unavailable count indicates a lookup error.
- Search by table, column or constraint. Composite keys must match in full. If several keys in one table reference the record, a matching row counts once.
- Choose **Open filtered** to run the matching parameterized query in a new tab. Use **Back** to return to the original result. To follow another level, right-click a row in the new tab.
- Counts respect account access and are separate queries. Refresh counts after writes. Large tables may take time to count.

## Compare table schemas

1. Open **Compare schemas** in the top bar and select a table. Choose **Save baseline** before making changes.
2. After a migration, reopen the dialog and choose **Compare now**. For a side-by-side comparison, choose another readable table in the same workspace first.
3. Review added, removed and changed definitions. Clear **Differences only** to show unchanged entries. **Replace baseline** captures the selected table again. **Clear baseline** removes the snapshot.

![Schema comparison highlighting column and key differences](studio/schema-compare.png)

This check reads visible schema metadata only. It covers column types, sizes, nullability, generated flags, primary keys, unique keys and foreign key destinations and delete actions. Permissions can change what appears. It does not compare data, defaults, check expressions, index definitions or grants. A baseline lasts until cleared, replaced or the workspace session ends.

## Integration builder

In Studio 0.3.0, open **Integration builder** from the table context menu, a selection in a single-table data grid, or the SQL preview in **Query Builder**. Opening it does not execute the query. Use **Copy code** or **Save file**.

| Start with | What Studio generates |
|---|---|
| Navigator table | A bounded SELECT and a mapped class with database, table, column, primary key and nullability metadata. Clear columns to create a smaller projection. |
| Selected cells or rows | A projection of the selected columns. Match the original primary key when available or choose **Selected values**. Within a row, predicates are ANDed. Multiple rows are ORed. Nulls use IS NULL. Non-unique values can match additional rows. |
| Query Builder | The exact SELECT with aliases, aggregates, sorting, joins, limits and named parameters. Edit the shape in Query Builder. The result class is keyless, including nullable columns on the right of a left join. |

![Node.js script for a range of order cells](studio/integration-selection.png)

**EF Core 10** generates a console example with a DbContext and an untracked read. **Model** provides the class separately. **C# client** uses typed PulseDB reads. **Node.js** uses the source driver. Reference the [local .NET packages](../drivers/dotnet/README.md) or use [the Node.js driver](../drivers/node/README.md). Local examples expect the native loopback port in `PULSE_NATIVE_PORT`, a trusted server.der path in `PULSE_CERT`, and `PULSE_USER` and `PULSE_PASSWORD`. The Studio HTTP port is a different listener.

The table and grid paths return at most 100 rows. A grid selection can use up to 64 rows and 128 parameters. Commit or roll back edits before generating a script. Joined or aliased ad hoc editor results have no reliable table mapping. Build those projections in Query Builder. UUID, temporal and base64 binary values use their stored string representation. JSON fields are marked NotMapped and the script uses the typed client to read the full result. Review CLR precision, JavaScript number limits and the schema before using these read models for writes or migrations.

![EF Core script for a visual join](studio/integration-query.png)

Use **Copy parameter JSON** to set `PULSE_PARAMS`. This copies actual data. Values stay out of scripts unless you explicitly include them. Keep scripts and clipboard content containing sensitive data private.

### Create a Function App or publish one query

Open **Integration builder → Azure Functions** in the Windows desktop build. Studio creates a GET endpoint for the reviewed SELECT. Callers must supply a function key. They cannot change the SQL or pass their own filter values.

The screenshots below use a synthetic retail store and simulated Azure inventory. The controls are from Studio. No live subscription was used for these tests.

#### Create an app

1. Install the Microsoft Azure CLI for Windows using the MSI. Click **Use Azure CLI** to reuse a session or **Sign in** for interactive Microsoft login. Select a subscription.
2. Enter a function name such as `GetOrders`. Expand **Review SQL and connection settings** and check every projected column. Anyone holding a valid key can read the entire result.
3. Choose **New app**, an existing resource group and a supported [Flex Consumption region](https://learn.microsoft.com/en-us/azure/azure-functions/flex-consumption-how-to). Enter globally unique names for the Function App and its new storage account.
4. Select the approval checkbox, choose **Create app and publish** and review the native Windows confirmation. Studio checks name availability, creates Standard LRS StorageV2 and a Linux Node.js 22 Flex Consumption app with HTTPS Only, and installs the query module with a remote build. Initial provisioning can incur charges. The wizard disables automatic Application Insights creation.
5. Configure the database settings below in Azure. Check the function list and test the returned URL with an authorized caller. A registered trigger confirms only that Azure can see the function.

![New app preview with a sample subscription, resource group, region and storage account](studio/azure-create.png)

If creation fails, check the resource group, deployment logs and activity log before retrying. Storage or an app may already exist and incur charges. Studio leaves partially created resources for manual recovery.

#### Add or update a function

Choose **Existing app**, select the target and inspect its hostname and function list. **Refresh functions** reads the latest inventory. Published query definitions live in Azure, so other workstations can manage them too.

| What you see | What Studio does |
|---|---|
| A new name | **Add function** sets one new query definition. |
| A matching Studio query | **Update function** requires a separate confirmation. Use the original capitalization. |
| A protected function or conflicting route | Studio blocks publication. Choose a different name. |
| An app without Studio support | Studio blocks publication. Create a new app or explicitly adopt the module in the existing project. |

![A new query alongside two managed queries and a protected webhook](studio/azure-add.png)

**How existing functions are preserved.** Only initial provisioning uploads a complete app package. In a configured app, each query has a separate `PULSE_QUERY_<UPPERCASE_NAME>` setting containing its definition. The Node module registers these HTTP triggers when the worker starts. Studio rechecks the inventory after approval, sets the selected definition, requests [trigger synchronization](https://learn.microsoft.com/en-us/azure/azure-functions/functions-deployment-technologies#trigger-syncing) and verifies that the earlier trigger names remain visible. App setting changes can restart the worker. Coordinate concurrent configuration edits and check custom or wildcard routes in mixed applications. An uncertain sync can leave the setting applied. Refresh and check Azure before repeating it.

#### Database access and filters

Configure these application settings in Azure. Keep the local HTTP listener private. Use a protected HTTPS gateway reachable from the Function App, a dedicated read-only database identity and Key Vault references for secrets. All Studio queries in one app share that identity.

| Setting | Value |
|---|---|
| `PULSE_DB_URL` | HTTPS origin without a path. The module calls `/login` and `/api` and refuses redirects. |
| `PULSE_USER`, `PULSE_PASSWORD` | Credentials for that read-only account. Studio never transfers the saved desktop login. |
| `PULSE_PARAMS_GETORDERS` | For a filtered function named `GetOrders`, paste **Copy parameter JSON** here. Other functions have their own settings. |

Leave **Include filter values** off for sensitive data. If enabled, plain-text values are saved with the definition and override the function's parameter setting. Each managed definition is limited to 16 KiB. Send the function key in the `x-functions-key` header, never in the query string. Azure CLI authenticates the publisher. Use additional access controls for the endpoint as appropriate. Do not expose production data through this prototype.

#### Adopt an existing Node.js project

For an existing Node.js 22 Functions v4 project that already uses `@azure/functions`, copy [pulse.cjs](../ui/desktop/azure-function.cjs) into the project. Load it once from the app entry point with `require("./pulse.cjs")();` or the equivalent default import in an ES module. Review the project and publish it through its normal release process with all existing functions included. Enable HTTPS Only and set `PULSE_STUDIO_V1=1` after the module is installed. This marker is an administrator opt-in. Studio cannot verify an external project's source. Reserve the `PULSE_QUERY_` prefix for Studio. Preserve the module in subsequent app deployments.

**Save ZIP** exports a separate standalone function with `PULSE_PARAMS` for external bindings. Use it on an empty target with remote build enabled. A [full ZIP deployment](https://learn.microsoft.com/en-us/azure/azure-functions/deployment-zip-push) may remove previously deployed functions. Studio never sends that ZIP to an existing app.

### Performance and scope

The [latest S2G TLS comparison](../benchmarks/automation-compiled.md) measures client and database calls. It excludes Studio rendering, Azure startup and network latency to a remote service. On Windows the full editor graph took 1.48 ms p95 on PulseDB and 2.90 ms on PostgreSQL. Loading 50 workflows with 200 nodes took 6.87 and 5.22 ms respectively after warmup. See the [complete comparison](../README.md#pulsedb-vs-postgresql) for cold results, write durability settings and the separate Linux trials.

## Explore and edit rows

Select **retail.orders** in the navigator. Right-click a linked **customerid** or press Shift+F10, then choose **Follow foreign key**. The parent opens in a parameterized tab. Choose **Back** to return to the original filter and page.

![Orders grid showing the foreign key and cascade preview menu](studio/follow.png)

Use a simple single-table query with complete keys for row actions. Finish staged edits before following a reference. Null keys, ambiguous joins and missing composite key columns can prevent navigation.

Double-click an editable cell, press F2 or right-click and choose **Edit in cell**. To replace a value, click one editable cell and start typing. Enter stages a change, Shift+Enter inserts a line break and Escape cancels the current edit. **Rollback** discards the local draft. **Commit** lets you review up to 64 changes before they are sent atomically. If a row has changed since loading, refresh it and reapply the intended edit. SQL tabs in one workspace share a transaction.

### Trace related changes

1. Open a row in a simple single-table result, for example `SELECT * FROM retail.customers`. Include the full primary key. Finish any pending grid edits first.
2. Right-click a cell and choose **Trace related changes**. Wait for **Ready** before starting your test. Open **Baseline** to inspect the starting records, grouped by table.
3. Use **Return to Studio** or minimize the dialog. Run the workflow from your application or Studio. The toolbar trace button reopens the last view. Choose **All traces** to switch between runs.
4. Expand a timeline entry to compare fields before and after the change. Search by table, key, operation or sequence. Open **Current** to inspect the latest related rows.
5. **Stop trace** makes a final check. **Export JSON** saves both snapshots and the timeline, including row values. Treat the export as sensitive. The close button discards the trace after confirmation.

![Starting snapshot of a customer with two orders and their related records](studio/trace-baseline.png)

The trace follows incoming foreign keys recursively across accessible tables. Starting from a customer includes orders, their items and payments. Shared parent records such as the product catalog stay outside the trace. Studio discovers relationships at startup. Restart the trace after schema changes.

![A status update with before and after values followed by a new order, item and payment in one commit](studio/trace-timeline.png)

Studio reads the existing change feed without registering or acknowledging a consumer. It checks every two seconds while the workspace is active and pauses during an explicit editor transaction. Checks can be delayed in an inactive window. Studio retries a snapshot if monitored tables change during capture. If history expires or the read cannot be verified, the trace shows an interruption. Do not treat a gap as proof that no changes occurred.

Sequences show commit order. Entries in the same commit share a sequence and do not establish SQL execution order. Times show when Studio observed a change. The feed contains keys and operations. If a row changes twice between checks, Studio marks missing intermediate values **Incomplete**. A child created and deleted between checks may never be linked to the root. Relationship changes observed without a direct row event are marked **Linked** or **Unlinked**. The trace cannot attribute changes to a particular application request or capture rolled-back writes.

Unsaved runs stay in memory until discarded or the workspace closes. Per run, snapshot limits are 10,000 rows and 16 million serialized characters. History limits are 2,000 entries and 16 million serialized characters. Studio interrupts the trace at a limit so you can export the last verified state.

### Save and run trace tasks

Enter a descriptive name such as **Checkout workflow** in the timeline and choose **Save task**. Studio remembers the name, table and primary key. Open **Traces** on the toolbar or **All traces** from a timeline, then choose **Run task**. Each execution discovers the current relationships and captures a fresh baseline.

![Trace manager with two customers being monitored simultaneously and a saved checkout task](studio/trace-manager.png)

Start another task or right-click a different row while the first trace runs. Each run has an independent baseline, timeline and stop control. Studio queues reads on the shared connection. Large graphs or many simultaneous traces may increase the interval between samples. **Stop** finishes one run and leaves the others running.

**Save execution** is available after stopping a run. Confirm to keep the snapshots and timeline with all captured values. Give each run a distinct name. **Review** reopens the saved results. **Run again** starts a fresh execution. Closing a workspace ends active traces. Saved tasks do not start automatically.

Windows stores these files under `%LOCALAPPDATA%\PulseDB\Studio\Traces` using Windows data protection for the current Windows user. The library is scoped to the connection profile, endpoint or folder, and database login. In a browser the library uses IndexedDB for the current site and login. Clearing site data removes those browser copies. Use **Delete** in the manager to remove saved tasks or executions independently. Delete sensitive saved executions before removing a connection. Deleting a saved copy leaves any open workspace copy in memory.

### Compare executions

Stop two runs or use saved executions. In **All traces**, choose **Execution A** and **Execution B**, then **Compare executions**. Expand a record to see the values side by side. Use the filter to narrow the results or clear **Differences only** to show matching records too.

![Two checkout executions showing different changes to the same order status](studio/trace-compare.png)

| View | What it compares |
| --- | --- |
| **Events** | Operation, observed values, order and relative commit grouping. Repeated changes to one key are paired by occurrence. |
| **Net changes** | How each record changed between the start and end of each run. Temporary changes that were fully reversed disappear here. |
| **Baseline** | Starting rows and values. |
| **Final** | Rows and values remaining at the last verified check. |

Records match by table and primary key. Two orders created with different IDs appear on separate sides. An incomplete event cannot establish what happened between samples.

### Copy selected rows

Click a cell to select a single value. Drag across cells or **Shift-click** the opposite corner to select a rectangle. **Shift+Arrow** extends the selection. **Ctrl-click** adds or removes individual cells. Click row numbers to select entire rows, using Ctrl for separate rows or Shift for a range.

With grid focus, **Ctrl+A** selects the current filtered page, including rows outside the viewport. **Esc** clears selection. Changing the filter or page resets it.

Right-click a selected cell or row number and choose **Advanced Copy**, use the **Copy** button above the grid or press **Ctrl+Shift+C**. **Ctrl+C** copies a single value or tab-separated cells. Whole-row copies include headers. **Copy value** still copies a single cell.

![Two selected rows and the Advanced Copy menu](studio/advanced-copy.png)

Choose JSON, CSV, XML, HTML, Markdown or tab-separated text. You can also copy column names or row numbers. Copies follow the displayed sort order and include the displayed draft values. CSV and tab-separated output protect formula-like text with a leading apostrophe.

HTML includes column headers, the table name when known, row count, time and the executed SQL. Check SQL literals for sensitive values before sharing. Rich-text destinations receive a formatted table and text editors receive the HTML source.

### Copy as SQL

![A rectangular selection of order statuses and totals with the SQL copy commands](studio/cell-range.png)

Use a simple query such as `SELECT * FROM retail.orders`. Select the desired cells and choose **Copy as SQL INSERT** or **Copy as SQL UPDATE**. Studio copies one statement per selected row, in display order. Nothing runs automatically. Review each statement before executing it.

* **INSERT** includes the selected writable fields. Include all required columns without defaults. A copied primary key may already exist in the destination.
* **UPDATE** sets only selected non-key fields. Its `WHERE` uses all original primary-key values, including keys outside the selection. The result must contain every key column. A query with ambiguous origins, such as a join, cannot generate SQL. Generated and row-version columns are omitted.
* When the result includes a JSON object or array, paste the SQL first, then choose **Copy parameters** and paste the object into **JSON parameters**. This preserves nested values. For multiple statements, run one statement at a time with the same parameters.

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

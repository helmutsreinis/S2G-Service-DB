// Targets identify existing controls. Steps contain no commands or callbacks.
export type GuideStep = {
  target: string;
  fallback?: string;
  title: string;
  text: string;
  detail?: string;
  example?: string;
  page?: string;
  missing?: string;
};

function guide(summary: string, steps: GuideStep[]) {
  return { summary, steps };
}

const newTab = {
  target: ".scripts > button",
  title: "Start with a blank tab",
  text: "Click + or press Alt + N to keep your current SQL intact. The new tab shares the same database session and transaction.",
  detail: "If you run BEGIN in one tab, changes from other tabs join that transaction too. Finish with COMMIT or ROLLBACK before switching tasks. Opening another tab preserves your text.",
};
const editor = ".editor-area";
const run = ".toolbar .primary";
const results = "[data-guide=Results]";
const database = '[aria-label="Diagram or builder database"]';
const refresh = "[data-guide=refresh]";
const noSchema = "This step needs a database with visible tables. Try the retail sample or choose another database.";

export const guides = {
  Query: guide("Run SQL, inspect a join and save a live view.", [
    newTab,
    {
      target: editor,
      title: "Look up an order",
      text: "Type this example in the retail sample. In another workspace, use a table and columns you can read. The name before the dot is the database.",
      example: "SELECT id, status, total\nFROM retail.orders WHERE id = 11",
      detail: "SELECT chooses the columns. FROM identifies the table. WHERE limits the result to one order by its primary key. Replace 11 with 13 to compare a pending order.",
      missing: "Restore the editor by leaving the expanded results view.",
    },
    {
      target: run,
      title: "Run just the SQL you intend",
      text: "Select the statement and click Run SQL or press Ctrl + Enter. With no selection, Studio runs the whole tab. Run only the example if you are following along.",
    },
    {
      target: results,
      title: "Read the returned rows",
      text: "Click Results to see the grid. The retail sample shows order 11 as Completed. Messages shows execution details and History lets you reopen earlier SQL.",
    },
    {
      target: "[data-guide=parameters]",
      title: "Reuse a statement with a different value",
      text: "Replace 11 with @order in the lookup. Open Parameters, enter this JSON and run the lookup again. In the retail sample, order 13 is Pending.",
      example: '{"order":13}',
      detail: "The parameter name in JSON omits @. Use a number for an integer ID and double quotes for a string. Parameters stand for values, so leave table and column names in the SQL.",
    },
    {
      target: ".toolbar [data-guide=explain]",
      title: "Read a plan before running a join",
      text: "Replace the lookup with this SELECT. Choose Explain to see how PulseDB plans to match each order to a customer. Run SQL to see the actual rows.",
      example: "SELECT o.id AS order_id,\n  c.name AS customer, o.total\nFROM retail.orders o\nJOIN retail.customers c\n  ON o.customerid = c.id",
      detail: "The aliases o and c identify the two tables. ON compares the customer ID on each order with the customer’s primary key. AS gives each result column a stable name. An inner join leaves out orders without a match.",
    },
    {
      target: "[data-guide=save-editor-view]",
      title: "Save the joined SELECT as a view",
      text: "In a practice database, select just the join and choose Save as View. Pick retail, enter the name below and check the definition. Create view saves it. Cancel leaves the database unchanged.",
      example: "customer_orders",
      detail: "An administrator can save one SELECT over typed tables. Give duplicate names and aggregates distinct aliases. Any referenced parameters become fixed literals. For a different value on each run, filter the view when you query it.",
    },
    {
      target: "[data-view-folder='retail.views']",
      fallback: "[data-view-folder]",
      title: "Read the view again",
      text: "Expand retail → Views in Database Navigator and click customer_orders, or run this query in a new tab after saving. Run it again after a source row changes to see the latest values.",
      example: "SELECT * FROM retail.customer_orders\nWHERE order_id = 11",
      detail: "A view stores a query. Each reader needs the source permissions, and tenant filters still apply. Use SHOW VIEWS to list readable views and DESCRIBE VIEW retail.customer_orders to inspect columns. DROP VIEW removes only the definition.",
    },
    {
      target: "[aria-label='Result budget']",
      title: "Control how much data arrives",
      text: "Use the page size to request fewer rows at a time. Increase the result budget for wide rows, or select only the columns you need.",
      detail: "LIMIT restricts the full query. Page size controls how many rows Studio requests together. A local grid filter only inspects loaded rows. Use WHERE when the database should find every matching row.",
    },
    {
      target: "[data-guide=History]",
      title: "Return to a previous query",
      text: "Open History, narrow the list by SQL text or outcome, then open a statement in a new tab. Check parameter values before running it again.",
    },
    {
      target: "[data-guide=impact]",
      title: "Preview a change",
      text: "For an UPDATE or DELETE, choose Preview impact to inspect affected rows before committing a change. Close the preview to leave the data untouched.",
      detail: "Compare before and after values and look for related rows affected by cascades. The preview reflects one point in time. If you change the WHERE clause or someone edits the data, preview again before deciding whether to run the statement.",
    },
    {
      target: ".tree .leaf[title='retail.orders']",
      fallback: results,
      title: "Open an editable source table",
      text: "Choose retail.orders under Tables in Database Navigator. The editor opens the table with its columns and keys. Use the underlying table for the next steps because views are read-only.",
      example: "SELECT * FROM retail.orders",
      detail: "The grid needs a single source table with a readable key to identify a row reliably. A join can show one record several times or combine fields from different tables. Use the navigator to open the original record.",
    },
    {
      target: "[data-guide=generate-data]",
      fallback: results,
      title: "Preview sample rows",
      text: "On a practice table with no pending edits, click Generate data. Choose 3 rows, enter a seed and review the column rules. Click Preview rows to check the proposed records. Cancel to leave the table unchanged.",
      detail: "The same seed and unchanged source data produce the same sample. For text patterns, {n} starts at 1. Check required fields and linked keys. Stage brings the preview into the grid for review. Only a confirmed commit writes rows.",
    },
    {
      target: ".edit-tools",
      fallback: results,
      title: "Stage and review an edit",
      text: "Double-click an editable cell or press F2. Enter stages your edit and Esc cancels typing. Commit opens a review of the staged rows. Use Rollback to discard the draft when practicing.",
      detail: "The grid groups staged changes into one atomic commit. Review each old and new value, including any pending deletions. Confirm only if you intend to change the database.",
    },
    {
      target: "[data-guide=resolve-conflicts]",
      fallback: results,
      title: "Resolve competing edits",
      text: "If another writer changed the same row, choose Resolve conflicts. Compare the original value, your draft and the current database value. Choose which value to keep for each disputed field.",
      detail: "Changes to different fields can merge automatically. Apply to draft updates your local edits. Review them again before committing. If the row changes during the review, refresh the comparison.",
    },
    {
      target: "[title^='Pin this result']",
      fallback: results,
      title: "Compare two runs",
      text: "Run the order lookup with its primary key. Click Compare to pin the result, then Check now to rerun the same SELECT. Select Use latest when you want a new baseline.",
      detail: "The comparison matches rows by key and shows additions, removals and changed cells. A row can disappear because it no longer meets the filter. Review the query before concluding that it was deleted.",
    },
  ]),
  "Search data": guide("Find a value across tables and open its row.", [
    {
      target: '[aria-label="Search for a value"]',
      title: "Enter a value",
      text: "Type a name, number or piece of text. Studio searches readable fields, including values inside JSON. Try this product name in the retail sample.",
      example: "Atlas",
      detail: "Start with a distinctive fragment when you do not know the table. Matching JSON values can reveal a product inside an order or event. Search results are limited by your current database permissions.",
    },
    {
      target: ".search-scope",
      title: "Narrow the search",
      text: "Choose a database and table, or keep both set to All. Exact value matches the whole field. Match case distinguishes Atlas from atlas.",
    },
    {
      target: '[aria-label="Search table"]',
      title: "Separate source records from references",
      text: "Choose retail and then products to look for the product itself. Switch the table back to All to find other readable tables that mention it.",
      detail: "A text match means a field contains that value. Two fields with the same text can describe different records. Compare primary keys and confirm the relationship in ER Diagram before joining them.",
    },
    {
      target: ".search-input button",
      title: "Search the selected tables",
      text: "Click Search or press Enter. Follow progress by table. Stop ends the scan early, so some matches may be missing.",
    },
    {
      target: '[aria-label="Filter matching tables"]',
      fallback: ".search-empty, .search-status",
      title: "Check how much was searched",
      text: "Read the progress and any table warnings. Choose a matching table to see the fields that contain your term. If results were capped, narrow the scope and search again.",
      detail: "A stopped scan or a skipped table leaves part of the database unchecked. For a known column, use a SELECT with WHERE to verify a particular value against current data.",
    },
    {
      target: ".search-hit button",
      fallback: ".search-empty, .search-status",
      title: "Open a matching record",
      text: "Select a table in the matches, then choose Open row to fetch the current record in SQL Editor. This needs a readable primary key. Return to Search data to see your matches again.",
    },
    {
      target: ".search-scope button",
      title: "Reset the search",
      text: "Choose Clear to remove the term, scope and match options. Try an exact numeric ID next and compare which tables contain that number.",
    },
  ]),
  "ER Diagram": guide("Explore tables, keys and their relationships.", [
    {
      target: database,
      title: "Choose a database",
      text: "Choose retail for this example. Each card represents a table. Lines connect foreign keys to the records they reference. Reload schema picks up recent changes.",
      detail: "A foreign key points from a child row to a parent row. Many orders can share one customer. Drawing a link requires a declared relationship, so columns with similar names may have no connecting line.",
    },
    {
      target: '[aria-label="Find diagram table"]',
      title: "Find a table",
      text: "Type part of a name and press Enter to center the first match. In the retail sample, look for the orders table.",
      example: "orders",
      missing: noSchema,
    },
    {
      target: ".diagram .legend",
      title: "Read the key symbols",
      text: "Look for the gold key beside orders.id and the link beside orders.customerid. Follow the line to customers.id. Those last two columns form a join.",
      detail: "The primary key identifies one row. A foreign key can repeat across child rows, so a customer with two orders produces two rows in an orders join. Check which side is unique before calculating totals.",
      missing: noSchema,
    },
    {
      target: ".diagram-tools [aria-pressed]",
      title: "Focus on related tables",
      text: "Select a table and click Related only. Click a line to see the linked columns and what happens when the parent row is deleted.",
      detail: "CASCADE can remove child rows. SET NULL keeps them and clears the reference. A restrictive rule can block a deletion. Preview affected records before changing a parent.",
      missing: noSchema,
    },
    {
      target: "[title='Fit diagram']",
      title: "Recover the full diagram",
      text: "Turn off Related only and click Fit diagram. Zoom in to read a crowded card, then drag the background to follow a long relationship.",
      missing: noSchema,
    },
    {
      target: ".diagram-buttons",
      title: "Use the selected table",
      text: "View data opens the rows in SQL Editor. Build query takes the selected table into Query Builder as the starting point for a join.",
      missing: noSchema,
    },
  ]),
  "Query Builder": guide("Build a join, filter rows and save the result as a view.", [
    {
      target: database,
      title: "Choose your data",
      text: "Select the database that contains the tables you want to combine. The following example uses retail in the sample workspace.",
    },
    {
      target: '[aria-label="Source table"]',
      title: "Start with orders",
      text: "Under From, select orders. Studio calls it t1 in the SQL preview. Changing this table resets the current query, including joins and filters.",
      missing: noSchema,
    },
    {
      target: '[aria-label="Add join"]',
      title: "Match each order to a customer",
      text: "Choose customers under + Join table. Check that orders.customerid matches customers.id. INNER keeps matches only. LEFT keeps orders even when there is no match.",
      detail: "An equality join compares a value in t1 with a value in t2. Match a foreign key to a unique key when you expect one customer per order. A nonunique match can multiply rows and inflate a SUM.",
      missing: noSchema,
    },
    {
      target: ".builder-sources",
      title: "Choose the output columns",
      text: "Tick id and total on orders, then name on customers. Give a column an alias to rename it in the results, or choose an order to sort it.",
      missing: noSchema,
    },
    {
      target: ".builder .condition input",
      fallback: "[data-guide=add-filter]",
      title: "Limit the results",
      text: "Click Add filter. Choose t1.status, keep the equals sign and enter Completed without quotes. Studio binds the value as a parameter.",
      example: "Completed",
      detail: "AND requires every filter to match. OR keeps a row if any filter matches. A condition on a right-hand column can remove unmatched rows from a LEFT join. Use IS NULL to find missing values.",
    },
    {
      target: ".builder .output-field input",
      fallback: ".builder-sources",
      title: "Name the columns you’ll reuse",
      text: "With the three columns selected, enter order_id for t1.id and customer for t2.name. Choose DESC beside total to put the largest values first.",
      detail: "An alias gives a result column a name without changing the table. A saved view needs unique column names. Builder supplies prefixes such as t1_id when two tables could both return id.",
      missing: noSchema,
    },
    {
      target: ".builder .output-field select",
      fallback: ".builder-sources",
      title: "Try a total per customer",
      text: "For a summary, remove the order ID and select SUM for total. Keep customer ID and name as plain columns. Look for GROUP BY in the preview.",
      detail: "Every plain column becomes a grouping key. Keeping the order ID would split each customer into individual orders. Grouping by name alone could combine different customers who share a name.",
      missing: noSchema,
    },
    {
      target: ".builder .limits",
      title: "Choose a useful page of results",
      text: "Set Limit to 10 and Offset to 0 for the first ten rows. To see the next ten, change Offset to 10. Reset it before saving a view of all rows.",
      detail: "Choose a consistent sort first. Include a unique tie breaker such as an ID when several totals can be equal. LIMIT and OFFSET become part of a saved query unless you clear the option in the dialog.",
      missing: noSchema,
    },
    {
      target: "[data-guide=save-builder-view]",
      title: "Publish the query as a read-only view",
      text: "As an administrator, click Save as View. Choose retail and give the view a name. Clear Keep the builder’s row limit and offset for the full result. Check the SQL before choosing Create view.",
      example: "completed_orders",
      detail: "Saving captures the SQL and the current filter values. An order that changes to Completed can appear on the next read. Later edits to the builder leave the stored definition intact. Use Cancel to practice without saving.",
      missing: noSchema,
    },
    {
      target: "[data-view-folder='retail.views']",
      fallback: "[data-view-folder]",
      title: "Find the saved query",
      text: "Open view runs a SELECT in SQL Editor. To stay in the builder, choose Done. The next time you need the query, expand retail → Views and choose completed_orders.",
      example: "SELECT * FROM retail.completed_orders",
      detail: "The new name can be used in FROM and JOIN. Each reader’s source permissions still apply. Edit source records through the underlying tables. The view grid is read-only.",
    },
    {
      target: ".builder .ig-launch",
      title: "Reuse a projection in an application",
      text: "Choose Integration builder to inspect code for the selected columns. Check the names and types against the SQL preview. Close the dialog to return to the same query.",
      detail: "A projection is the set of fields the query returns. A join can repeat a source key, so treat its output as a read model. A LEFT join can also leave fields from the right-hand table empty.",
      missing: noSchema,
    },
    {
      target: ".builder .preview-actions",
      title: "Review the generated SQL",
      text: "Read the SQL preview and bound parameters. Open in editor creates a tab for further edits. Explain shows the plan. Run query fetches the rows.",
      missing: noSchema,
    },
  ]),
  Procedures: guide("Create a stored procedure and prepare a call.", [
    {
      target: '[aria-label="SQL Editor"]',
      title: "Create a reusable lookup",
      text: "Procedures lists saved steps and who can run them. To add one, open SQL Editor as an administrator in the retail sample. You can also follow with Next without running anything.",
    },
    { ...newTab, page: "Query" },
    {
      page: "Query",
      target: editor,
      title: "Define a product lookup",
      text: "Enter this definition in the blank tab. The parameter @item supplies the product ID each time you call the procedure.",
      detail: "The name before the dot is the database. Declare parameters inside parentheses, then put each supported statement between BEGIN and END with a terminating semicolon. Here the WHERE clause looks up exactly one primary key.",
      example: "CREATE PROCEDURE\nretail.find_product(@item)\nAS BEGIN\n  SELECT id, name\n  FROM retail.products\n  WHERE id = @item;\nEND",
      missing: "Restore the editor by leaving the expanded results view.",
    },
    {
      page: "Query",
      target: run,
      title: "Save the definition",
      text: "Run SQL creates a real procedure in the database. Only run the full definition once in a practice store. Next returns to Procedures so you can inspect the saved steps.",
    },
    {
      target: '[data-procedure="retail.find_product"]',
      fallback: "[data-guide=procedure-info]",
      title: "Prepare a call",
      text: "Find retail.find_product and click Prepare call. Studio opens a new SQL tab with the call and a parameter field. Check the procedure’s steps first, since calls can also write data.",
      example: "CALL retail.find_product(@item)",
      missing: "The sample procedure is not listed. You can still read the remaining steps.",
    },
    {
      page: "Query",
      target: ".bind input",
      fallback: "[data-guide=parameters]",
      title: "Supply the product ID",
      text: "In the prepared call, open Parameters if it is closed. Replace the JSON with this value. The key matches @item without the @ sign.",
      example: '{"item":42}',
    },
    {
      page: "Query",
      target: run,
      title: "Run the lookup",
      text: "Check that the editor contains only the sample CALL, then choose Run SQL. Results should show product 42, Atlas. Try another ID by changing the parameter.",
    },
    {
      page: "Query",
      target: results,
      title: "Interpret each returned step",
      text: "Compare the returned ID and name with the value you passed. An empty lookup may mean that the product is missing or outside your visible rows. Check Messages for a failed call.",
      detail: "One CALL runs the procedure’s steps together. A failed write rolls the call back. Check the outcome before retrying a procedure that writes data, especially after an interrupted connection.",
    },
    {
      target: ".procedure ol",
      fallback: "[data-guide=procedure-info]",
      title: "Inspect what a caller can do",
      text: "Read the ordered list of steps. For find_product, verify that it reads retail.products and uses @item as its key. Check Execution grants under the steps.",
      detail: "The caller needs permission to execute the procedure and the appropriate permissions on every source table. A procedure that can update rows deserves a separate review from a lookup.",
    },
    {
      target: "[data-guide=procedure-info]",
      title: "Choose a procedure or a view",
      text: "Use a procedure when each call needs an input or several steps must succeed together. Save a SELECT as a view when another query should filter, join or group its result.",
      example: "CALL retail.find_product(42)",
      detail: "Run the sample CALL in SQL Editor after creating the lookup. The argument here is a literal. Prepare call uses a placeholder so you can change the input without editing the statement.",
    },
  ]),
  Webhooks: guide("Configure an event and preview its payload.", [
    {
      target: ".wh-list",
      title: "Choose a webhook",
      text: "Select a saved webhook to inspect it. To draft one, choose + New webhook, enter a name such as order_dispatch and select a source table.",
      detail: "For an order integration, start with the orders table and decide which committed change should notify the destination. A source change can reset field mappings and filters, so choose the table first.",
    },
    {
      target: ".wh-layout .wh-grid input[placeholder=order_dispatch]",
      title: "Choose an event source",
      text: "In a practice draft, enter order_dispatch and choose retail.orders. Use a separate name for each destination so delivery history is easy to trace.",
      example: "order_dispatch",
      missing: "Close the limits panel to see the source table.",
    },
    {
      target: ".wh-layout .wh-tabs",
      title: "Decide what gets sent",
      text: "Request sets the method and approved destination. Choose Events & filters to match committed changes, then Payload to choose the fields to include.",
      detail: "For a completion notification, start with UPDATE and a status filter. Check whether a later edit to an already completed order would match again. Only include the fields the receiving service actually uses.",
      missing: "Close the limits panel to see the webhook editor.",
    },
    {
      target: ".wh-preview .wh-chip",
      title: "Check the destination before testing",
      text: "Read the destination badge, HTTP method and address in Request preview. Blocked means Studio has no approved target selected. Check the request settings before continuing.",
      detail: "The local receiver is for practice when available. An approved HTTPS address can reach a real service. Leave Send test untouched unless you intend to contact that destination.",
    },
    {
      target: ".wh-preview .wh-grid",
      title: "Choose a representative row",
      text: "Set Sample event to a configured event. For retail.orders, enter 11 as the row key. For an update, use Previous row when available to test a change of state.",
      example: "11",
    },
    {
      target: "[data-guide=payload]",
      title: "Check the request locally",
      text: "Enter sample values in Request preview and choose Preview payload to inspect the result. Send test contacts the destination. Leave it alone while exploring.",
      missing: "Open the webhook editor to see Request preview.",
    },
  ]),
  Deliveries: guide("Trace a webhook delivery and its attempts.", [
    {
      target: '[aria-label="Find delivery"]',
      title: "Find a delivery",
      text: "Enter a saved hook name or a delivery ID and press Enter. Clear the field and click Search to see all available deliveries.",
      example: "order_dispatch",
      detail: "One saved hook can create many deliveries. Search by hook to spot a pattern, then by delivery ID to follow a single event through its retries. Check the Test marker before treating it as a customer event.",
    },
    {
      target: ".wh-history .wh-tabs",
      title: "Filter by outcome",
      text: "Choose pending to see queued work or dead letter to investigate failures that exhausted their retries. All removes the status filter.",
    },
    {
      target: ".wh-history details summary, .wh-history > p",
      title: "Read the attempt history",
      text: "Expand a delivery to inspect its destination, attempts and responses. If there are no matches, widen the filter. Replaying a delivery can send another request.",
      detail: "Compare the hook revision, operation and queued time. An attempt shows time, outcome and response size. A timeout alone cannot tell you whether the receiving service processed the request.",
    },
    {
      target: ".wh-history .wh-tabs",
      title: "Separate waiting work from failures",
      text: "Check a pending record’s next attempt time. For a suspended record, inspect the hook status, owner, credentials and destination policy before deciding how to proceed.",
      detail: "A replay can cause a second external action. Check the receiver’s records and how it handles duplicate events first. Looking through the history sends no requests to the destination.",
    },
    {
      target: ".wh-history > .wh-line:last-child",
      title: "Compare nearby events",
      text: "Use Previous and Next to page through 50 deliveries at a time. Compare other events for the same hook and revision to see whether the issue affects a single record.",
    },
  ]),
  MCP: guide("Connect a client and follow its calls in Orbit.", [
    {
      target: "[data-guide=mcp-endpoint]",
      title: "Find the MCP endpoint",
      text: "This address identifies the server’s Streamable HTTP endpoint. Use it in an MCP client that can reach the same server. A desktop workspace address may be local to Studio.",
      detail: "The endpoint belongs to the running server. A loopback address refers to the computer where the client runs. Keep the workspace open while testing a local connection and use its current endpoint.",
    },
    {
      target: "[data-guide=mcp-access]",
      title: "Choose the right identity",
      text: "Use a dedicated database account with access to just the tables the client needs. Authenticate with the server and keep the bearer token in the client’s secure settings.",
      detail: "The client authenticates separately from this Studio session. Treat the token like a password. If access changes, sign in again as the intended account before comparing what the client can see.",
    },
    {
      target: "[data-guide=mcp-tables]",
      title: "Check table visibility",
      text: "The list below reflects your current Studio login. Compare it with the tables available to the client’s account. Refresh after a permission change.",
    },
    {
      target: "[data-guide=mcp-tables]",
      title: "Test a read-only request",
      text: "In the connected client, ask it to list tables, then describe one table from the list. Use the retail example only if the client can see it.",
      example: "List my tables, then describe retail.orders. Show the column names and primary key.",
      detail: "The list_tables tool discovers accessible table names. describe_table returns visible schema information. Start with these two calls to separate connection problems from missing object permissions.",
    },
    {
      target: "[data-guide=mcp-orbit]",
      title: "Follow a login in Orbit",
      text: "As a Studio administrator, open Orbit and choose the client’s login. Ask the client to run a join. Select a table on the map to locate its SQL, then use + to explore foreign keys without changing the result.",
      example: "SELECT COUNT(*) AS n, COUNT(c.id) AS hits FROM retail.orders o LEFT JOIN retail.customers c ON o.customerid = c.id",
      detail: "The example compares the number of joined rows with non-null customer keys. Orbit displays counts only when the query returns them. Select an earlier call to hold it on screen, then choose Follow live to return.",
    },
    {
      target: refresh,
      title: "Diagnose a missing table",
      text: "Refresh this list. Compare the database prefix, account and table grant with the client’s connection. Ask an administrator to inspect Effective access for the client account if a table is missing.",
    },
  ]),
  Users: guide("Inspect operator access and review permissions.", [
    {
      target: ".accounts > .bar",
      title: "Inspect an operator",
      text: "New operator creates a login with no table grants. Choose Effective access to inspect existing permissions without changing them.",
    },
    {
      target: ".accounts .access > .bar",
      fallback: ".accounts > .bar [aria-pressed]",
      title: "Compare two logins",
      text: "Choose a primary login and a second one under Compare with. Filter by table name and select Differences only to spot mismatched permissions.",
      detail: "Effective access includes permissions inherited through roles. A check mark describes the operation available on a table. Tenant assignments and column restrictions can further narrow the rows or fields the account can use.",
      missing: "Select Effective access to reveal the comparison controls.",
    },
    {
      target: "[aria-label='Filter effective access']",
      fallback: ".accounts > .bar",
      title: "Check a reader’s source tables",
      text: "Under Effective access, search for orders and then customers. A reader of the customer_orders view needs to read the referenced columns on both tables.",
      example: "orders",
      detail: "Check each side of the join, including columns used only in the ON or WHERE clause. A missing grant can hide the view from that user’s navigator.",
    },
    {
      target: ".security-fields",
      title: "Review a policy",
      text: "Select the change, account and table. Review change shows the proposed permissions. Only confirm if you intend to change access.",
    },
    {
      target: ".security fieldset > button",
      title: "Inspect the proposed change",
      text: "Check the account and scope in the review. Look for an expiry or a session warning. Leave the confirmation untouched while following the tutorial.",
      detail: "Some policy changes end existing sessions. After an intentional change, sign back in and compare Effective access again, including any inherited permissions.",
    },
    {
      target: refresh,
      title: "Verify the result",
      text: "Refresh Users to reload the current access settings. For an audit trail, use Activity and filter by the administrator who made the change.",
    },
  ]),
  Approvals: guide("Review a cascade request and its affected rows.", [
    {
      target: ".approval-list h3",
      title: "Find a cascade request",
      text: "A request starts from a cascade preview on a result row. The list shows requests visible to your account, including who requested each change.",
      detail: "A cascade starts at one parent row and follows foreign keys. A request can cover deletes and updates to referencing rows. Include both counts when estimating how many records will change.",
    },
    {
      target: ".approval-list > .bar label",
      title: "Include past requests",
      text: "Tick Include used and expired to see previous requests. An expired or executed plan cannot be used again.",
    },
    {
      target: ".approval-list .approval-line button",
      fallback: ".approval-list > p:last-child",
      title: "Inspect the exact changes",
      text: "For an active request, choose Review rows to inspect deletes and updates. Only the requester can run an approved plan. Close the review to leave the request unchanged.",
      missing: "Review rows appears when a cascade request is listed.",
    },
    {
      target: ".approval-list > p",
      title: "Check whether the plan is still valid",
      text: "Read the requester, expiry and status. If related data or permissions have changed, return to the source row and generate a fresh preview before considering approval.",
      detail: "Approval applies to the specific plan that was reviewed. A new preview may include different rows. Compare the new counts and keys even when the parent ID has stayed the same.",
    },
    {
      target: refresh,
      title: "Distinguish approval from execution",
      text: "Refresh the list and include used requests. Approved means the requester may still need to act. Executed means the plan has already been used. Browsing the list leaves both unchanged.",
    },
  ]),
  Monitor: guide("Inspect a performance trend and export samples.", [
    {
      target: ".dashboard > .telemetry:first-child",
      title: "Choose a time window",
      text: "Set Interval to 2 seconds and History to 1 minute to follow recent activity. Pause stops sampling in this window while you inspect a spike.",
    },
    {
      target: '[aria-label="Inspect monitor sample"]',
      title: "Inspect a point in time",
      text: "Once two samples arrive, drag the slider to pin a reading. Compare the charts with the writer and queue details below.",
      detail: "Rates use differences between consecutive samples. The first reading establishes a baseline. A gap in mean sync time can simply mean no disk flush happened in that interval.",
    },
    {
      target: ".trends .trend:first-child",
      title: "Compare write rate and disk flushes",
      text: "Click a point on WAL throughput. Compare frames per second with disk flushes per second at that instant. Several writes can share one flush.",
      detail: "WAL is the write-ahead log. A rise in frames per second can be normal batching. Look at mean sync time and waiting writers over several readings before drawing a conclusion.",
    },
    {
      target: ".trends .trend:nth-child(4)",
      title: "Investigate a growing queue",
      text: "Check whether Writer queue stays elevated as sync time rises. Compare it to Webhook backlog, which counts deliveries awaiting work. Unpin to return to the latest sample.",
      detail: "The charts show different units. An increasing queue of writers suggests database work is waiting. A rising delivery backlog can require a separate check in Deliveries.",
    },
    {
      target: '[title="Download visible monitor samples"]',
      title: "Keep the evidence",
      text: "Export CSV downloads the visible samples. Keep the file with your investigation so you can compare it with a later run.",
    },
  ]),
  Sessions: guide("Find slow requests and inspect active sessions.", [
    {
      target: 'article [aria-label="Session interval"]',
      title: "Follow live sessions",
      text: "Choose how often to refresh the list. Use Pause to hold the current view while you inspect a request.",
    },
    {
      target: "article .session-filter .searchbox",
      title: "Find the relevant session",
      text: "Type a login, database or part of a SQL statement to filter the list. Clear the field to see all sessions again.",
      example: "retail",
    },
    {
      target: 'article [aria-label="Session state"]',
      title: "Investigate slow work",
      text: "Select Long running and choose a Slow threshold beside it. Click a matching session to see request details. Pause and refresh affect the display only.",
      detail: "A long-running request is still executing. An idle transaction can hold a snapshot even when no statement is executing. Check both categories before attributing a slowdown to one query.",
    },
    {
      target: "article [aria-label='Slow query threshold']",
      title: "Set a meaningful threshold",
      text: "Choose Slow ≥ 5s to find requests that cross five seconds. Raise the threshold to isolate longer work. Changing it only filters what you see.",
      detail: "Compare elapsed time, session ID and any wait information across samples. The same session can run several different requests. Match the request ID before considering intervention.",
    },
    {
      target: "article .session-counts",
      title: "Separate inspection from intervention",
      text: "Return to All and select a session. Verify the login, database and transaction age. Leave Kill query and Disconnect session untouched during this walkthrough.",
      detail: "Kill query targets a cancellable request. Disconnect session ends the connection and may discard uncommitted work. Coordinate with the session owner before acting.",
    },
    {
      target: "article [title='Refresh sessions']",
      title: "Check again",
      text: "Refresh the list to see whether the request has finished. Clear the search and resume polling if you paused it.",
    },
  ]),
  Activity: guide("Filter the audit log by account, action and outcome.", [
    {
      target: '[aria-label="Audit account"]',
      title: "Choose an account",
      text: "Enter the login you want to investigate, or leave it blank to include all visible accounts. Use Tenant ID to narrow the results further.",
      detail: "Start with the account that performed the action. In a permissions investigation, that can be the administrator who applied the change. Search for the affected login separately to find subsequent sign-ins.",
    },
    {
      target: '[aria-label="Audit tenant"]',
      title: "Isolate a tenant",
      text: "Enter the exact tenant ID when you know it. Leave this field empty for a store-wide administration event. Your own account still limits which records are visible.",
    },
    {
      target: '[aria-label="Audit action"]',
      title: "Look for one action",
      text: "Type the action name from an audit entry. For example, use the following value to look for access policy changes.",
      example: "apply_access",
      detail: "Action names describe the operation recorded by the engine. Try create_view to find saved views or drop_view to investigate a missing one. The view audit entry records the object name without its filter values.",
    },
    {
      target: '[aria-label="Audit outcome"]',
      title: "Check the outcome",
      text: "Choose denied to investigate blocked requests or All outcomes for the full history. Click Filter activity to apply the fields together.",
      detail: "An authenticated event records a login. A read records a lookup. A committed event records a completed change. A denied request can help explain why a user cannot open a view.",
    },
    {
      target: "[data-guide=audit-filter]",
      title: "Reconstruct a sequence of events",
      text: "Filter by one action, then clear the action and filter again for the same account. Compare nearby timestamps and objects. Widen the filters if a record is missing.",
      detail: "The list covers retained events visible to this login. A missing record can also reflect retention limits. Check the audit storage report under Writes when investigating older events.",
    },
  ]),
  Writes: guide("Understand write timing, checkpoints and queues.", [
    {
      target: ".writes > dl:first-of-type",
      title: "Read the write totals",
      text: "Compare committed writes with disk syncs. Several writes can share one sync. Mean queue delay shows time spent waiting before processing.",
      detail: "These counters accumulate since startup. Compare two readings from the same run. Subtract the earlier totals to see how much work arrived during the interval.",
    },
    {
      target: "[data-guide=write-timing]",
      title: "Locate the slowest stage",
      text: "Read Time per group. Compare preparation, row and index work, and disk synchronization. A new store needs completed write groups before timings appear.",
      detail: "The bars show each stage’s share of measured processing time per group. Mean queue delay is separate and uses milliseconds per frame. Compare the units before adding or comparing values.",
    },
    {
      target: "[data-guide=write-groups]",
      title: "Read the batching settings",
      text: "Compare the configured request and byte limits with Largest write group. The maximum wait is how long the writer can collect requests for a group.",
      detail: "A larger group can share one disk sync across more requests. At low traffic, waiting to collect more requests can add delay. Compare peak group size with the usual frames per sync.",
    },
    {
      target: "[data-guide=checkpoints]",
      title: "Inspect the latest checkpoint",
      text: "Look below Checkpoints for the last snapshot and its timings. Create checkpoint publishes a new snapshot, so reading the report requires no click here.",
      detail: "A checkpoint captures committed state so recovery has less log history to replay. Inspect its duration and the active log size together. Use a backup when you need an independent copy of the database.",
    },
    {
      target: "[data-guide=snapshots]",
      title: "Check for waiting writers",
      text: "Compare Writers waiting with Peak queue. Inspect memory estimates what the oldest snapshot retains. That scan can take time on large tables.",
    },
    {
      target: refresh,
      title: "Take another reading",
      text: "Click Refresh to read the counters again. Compare the changes since your last reading to understand current write activity.",
    },
  ]),
};

export type GuidePage = keyof typeof guides;
export const pageLabel = (page: string) => page === "Query" ? "SQL Editor" : page;

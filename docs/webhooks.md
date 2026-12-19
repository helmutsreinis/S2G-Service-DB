# Webhook editor and outbound policy

PulseDB queues each matching committed row change. Delivery can send individual events or combine them into durable batches. The server administrator approves routes and loads credentials before startup. A signed-in, non-agent database administrator configures the subscriptions, previews payloads, and decides when to send a test. No browser, polling script or forwarding service is needed to dispatch committed events.

For a new `save_hook`, supply `revision: 0` and omit `replace`. To edit an existing hook, load its latest revision from `webhook_workspace` and submit the full configuration with that revision and `replace: true`. A fresh revision alone does not authorize replacement. Refresh and review changes if the revision is stale.

## Walk through the market example

1. Open **Webhooks → + New webhook** on the [market store](../README.md#explore-a-larger-synthetic-store). Name it `order_dispatch` and select `market.orders`. The top selector switches between saved hooks. Editing the form has no effect until you save.
2. In **Request**, select the approved URL and authentication profile, then the method. Add a header `X-Tenant` with value `market-demo` and query parameters `source=pulsedb` and `region=baltics`. The preview shows the encoded URL and generated header names. The credential itself stays server-side.
3. In **Events & filters**, select INSERT and UPDATE. Add a condition on NEW, column `total`, operator `>`, value 0. For a state transition use OLD `status` equals `Paid` AND NEW `status` equals `In transit`. Each group uses AND. A row matching any group qualifies. An empty set of groups accepts every selected event.
4. In **Payload**, select `id`, `customerid`, `total`, `status` and `channel`. Leave the template blank for the standard envelope or enter the following JSON object.

```json
{
  "orderId": "{{NEW.id}}",
  "customerId": "{{NEW.customerid}}",
  "amount": "{{NEW.total}}",
  "status": "{{NEW.status}}",
  "channel": "{{NEW.channel}}"
}
```

5. In **Delivery**, choose parallel requests and optionally enable batching for a compatible receiver. Choose the timeout, maximum attempts and first retry delay under **Retries**. Review the hook, then save. New hooks start enabled. Saving a paused hook preserves its paused state. The first save of a legacy hook upgrades it. Review projections and retry settings first.
6. Set **Row key** to `12480`. Choose INSERT and **Preview payload**. This reads a row locally. Empty key selects the first available row. Use a quoted JSON string to distinguish a numeric-looking text key from a number. For UPDATE, the optional previous-row JSON models the old state. For DELETE, only OLD is present.
7. For an enabled, saved, matching hook with an active destination, **Send test** asks for confirmation, then queues one real HTTP request with `X-PulseDB-Test: true`. Test with a disposable receiver. The receiver can perform actual work. PulseDB recomputes the payload and requires it to match the supplied preview and saved configuration. This prevents accidental sends from a stale editor. It is not a second-person approval protocol.
8. Open **Deliveries** to filter by status and search by hook or delivery ID. Expand a row to inspect the last eight attempts, status, times, byte count and next retry. Refresh to see changes. To replay a dead letter, check its original target first and confirm **Replay delivery**. Deduplicate requests by `Idempotency-Key` and batch members by delivery ID.

The payload template uses complete JSON string values such as `"{{OLD.status}}"`. A placeholder can name only a selected top-level field. Values retain their JSON type. Missing sides become null. Templates never execute code. A custom object replaces the envelope. Without a template, the JSON object contains `version`, `eventId`, `deliveryId`, `webhookId`, `webhookRevision`, `table`, `operation`, `key`, `previous` and `current`. Business events also carry `seq`. The envelope always includes the primary key. Use a custom object to omit it.

Filters support equals, not equal, contains, starts with, ends with, four numeric comparisons and explicit null checks. Text comparison can ignore case by Unicode lowercasing. Choose JSON for typed numbers and booleans. Use a JSON pointer such as `/address/city` for a nested value in a column named `profile`. Missing paths and absent sides fail the comparison. A column projected from a missing field is null. A predicate can inspect a column excluded from the payload, so even the occurrence of a delivery may convey information about it. On a collection the editor suggests fields from one sample document. Add other fields by name.

## Approve an external API

External delivery is **off by default**. The server reads `PULSE_HOOK_ENDPOINTS` once at startup. Set it to a JSON array with a maximum of 64 entries and 64 KiB. Each entry binds an exact HTTPS URL, authentication type, credential reference, permitted methods, source tables and accepted header and query names. No wildcards or URL templates are accepted. Use separate entries and distinct secret references for different authentication choices on the same URL.

Example policy for one route, shown with a reserved demonstration hostname.

```json
[
  {
    "url": "https://hooks.example.invalid/v1/orders",
    "auth": "bearer",
    "secret_ref": "ORDERS",
    "methods": ["POST", "PATCH"],
    "tables": ["market.orders"],
    "headers": ["X-Tenant"],
    "query": ["source", "region"]
  }
]
```

Replace the example URL with a receiver you control and have approved. Save the **policy only** in a private file outside the repository. Supply `PULSE_HOOK_SECRET_ORDERS` through the service's secret provisioning mechanism. Never include secret values in SQL, hook names, template literals, filters, URLs, header values, query parameters, screenshots or shell history. Static values are persisted in the catalog and log. Keep the environment, store, backups and local console private.

PowerShell 7 from the repository root with an already initialized test store and the service credential provisioned

```powershell
$env:PULSE_HOOK_ENDPOINTS = Get-Content -LiteralPath .\data\approved-routes.json -Raw
.\target\release\pulsedb.exe serve .\data\hook-demo
```

Linux with the same prerequisites

```sh
export PULSE_HOOK_ENDPOINTS="$(cat ./data/approved-routes.json)"
./target/release/pulsedb serve ./data/hook-demo
```

The startup JSON gives the number of enabled external profiles in `endpoints` and a separate boolean `fixture`. The editor shows profiles for the selected table. If you see only the local fixture, check your table and server startup policy. Restart to rotate credentials or change approvals. Removing an approval suspends its pending deliveries. Reinstating it can send the backlog immediately. A URL change creates a different target and cannot redirect those records. Stop all sending before restoring or cloning an existing store if a restored queue must stay offline.

| Authentication | Endpoint settings | Value supplied in the corresponding server variable |
| --- | --- | --- |
| HMAC-SHA256 | `"auth":"hmac"` | Random ASCII key of at least 32 bytes. Both sides use the exact bytes of the string. |
| Bearer | `"auth":"bearer"` | Token only. PulseDB adds the Bearer prefix. |
| Basic | `"auth":"basic"` | Username and password separated by the first colon. |
| API key | `"auth":"api_key","api_header":"X-Api-Key"` | Value for that configured header. |
| OAuth 2.0 | `"auth":"oauth2"` plus the approved `token_url` | A JSON credential object as described below. |
| Mutual TLS | `"auth":"mtls"` | A PEM client identity. |

References use uppercase letters, digits and underscores, up to 48 characters. Static header credentials are ASCII, up to 4,096 bytes. HMAC profiles use the [signature contract](operations.md#local-signed-webhook). The other profiles send their own credential instead of a signature. The fixture accepts HMAC only. Automatic headers include `Content-Type: application/json`, `X-PulseDB-Timestamp`, `X-PulseDB-Event-Id`, `X-PulseDB-Webhook-Id`, `X-PulseDB-Delivery-Attempt` and `Idempotency-Key`.

## Tenant-bound destinations

Only a human administrator can manage delivery. Retire prior ordinary hooks before protecting a table. Create a dedicated, expiring read-only [service account](security.md#time-limits-and-service-keys) on that protected table. Give it only the columns required for the primary key, projection and filters. Keep the service key out of the endpoint policy and webhook editor. The sender checks account rights internally and uses a separate outbound credential.

For example, the `north_feed` account in the security guide reads `id` and `title` in `shop.orders`. An operator can add the following object to `PULSE_HOOK_ENDPOINTS`, supply a distinct signing secret through `PULSE_HOOK_SECRET_NORTH_ORDERS` and restart the server. Replace the reserved URL with the intended receiver. Upgrade readers and back up first. Saving the first scoped hook introduces `TenantHook` and requires PC10.

```json
{
  "url": "https://hooks.example.invalid/v1/north/orders",
  "auth": "hmac",
  "secret_ref": "NORTH_ORDERS",
  "methods": ["POST"],
  "tables": ["shop.orders"],
  "binding": {"principal":"north_feed","tenant":"north"}
}
```

In **Webhooks → Request**, choose the protected table and matching URL. Verify the displayed tenant and service account. Select readable fields and configure filters. The API requires the same `binding` object inside `config.request`. The table, method, destination and credentials must match one approved entry. Headers and query parameters never grant a tenant scope. An unbound profile works only on ordinary tables. Legacy hooks remain unavailable for protected tables.

* Matching checks the committed tenant before reading filter or payload fields. Inserts and updates use the current label. Deletes use the previous label. Only explicitly selected readable fields enter the row projection. The standard envelope includes the primary key and global event identifiers. The routing label stays internal unless selected as a field.
* Preview chooses the first visible sample or a specific visible key. A missing and an out-of-scope key give the same response. A protected UPDATE preview uses the same stored row on both sides. Supplying a synthetic previous row is disabled. A test send still requires an enabled, saved revision and exact matching preview.
* Missing approval, disabled or expired accounts, denials and lost field permissions suspend existing work. New events during a suspension are skipped. There is no backfill. Each queued item retains its original tenant, service account, owner, route and all required columns, including filter-only columns. Changing the hook cannot expand these rights or redirect an old item.
* Every batch member must still be authorized at dispatch. The final check happens after DNS and any token exchange. A request handed to the transport can finish. Retries and confirmed manual replays recheck authorization. Restoring approval and rights allows pending retries to resume. Rotating a key keeps the same service identity. Revoking it disables delivery until that identity is authorized again. Inspect **Deliveries** for the saved tenant and service account.
* For an isolated signed loopback test, set `PULSE_FIXTURE_BINDING` to the same JSON binding object alongside the fixture address and key. This specializes the fixture to that one identity. See the [local receiver exercise](../tests/webhook-tenants.mjs).

## OAuth client credentials and mutual TLS

Use the following two profiles as a policy template. The hostnames are reserved for examples. The operator owns both URLs. The editor displays approved profiles and never asks for private keys or client secrets.

```json
[
  {
    "url": "https://hooks.example.invalid/v1/orders",
    "auth": "oauth2",
    "secret_ref": "DISPATCH",
    "methods": ["POST"],
    "tables": ["market.orders"],
    "token_url": "https://identity.example.invalid/token",
    "scope": "orders.write",
    "mutual_tls": true
  },
  {
    "url": "https://hooks.example.invalid/v1/shipments",
    "auth": "mtls",
    "secret_ref": "SHIPPING",
    "methods": ["POST"],
    "tables": ["market.shipments"]
  }
]
```

* Provision `PULSE_HOOK_SECRET_DISPATCH` as one JSON object. Use string properties `client_id` (1–1,024 bytes), `client_secret` (1–4,096 bytes) and `client_pem` (the PEM chain and unencrypted private key, with JSON-escaped newlines). For OAuth without client certificates, omit both `mutual_tls` and `client_pem`. The optional space-delimited scope is limited to 512 ASCII bytes. The entire object is limited to 64 KiB. Environment limits can be lower.
* Provision `PULSE_HOOK_SECRET_SHIPPING` as the raw PEM client certificate followed by any intermediate certificates and its matching private key, up to 64 KiB. This mode uses client TLS authentication without an Authorization header. PulseDB requires the operator to provide the identity at startup. Configure the receiving service to require and validate it.
* In the first example, both hosts receive the same client identity. Only the issuer receives the client ID and password. Only the configured receiver gets the issued token. Use both hosts only within the intended trust boundary. Rotate secrets by restarting the server. Keep each credential reference bound to the same issuer, client and scope across restarts. To change authority, use a fresh reference. Removing the old profile suspends its pending events.
* PulseDB uses the [OAuth 2.0 client credentials grant](https://www.rfc-editor.org/rfc/rfc6749.html#section-4.4) with form-encoded client credentials in HTTP Basic and a form POST. The response must be HTTP 200 and at most 16 KiB of JSON containing a Bearer `token_type`, `access_token` and optionally an integer `expires_in` in seconds. A per-profile lock serializes exchanges. Tokens with a lifetime are cached in memory for at most one hour minus a safety margin. Missing lifetimes disable caching. PulseDB requests another token after expiry. An initial receiver 401 invalidates the cached token and permits a retry within the configured attempt budget. Exchange failures are reported without issuer bodies. There is no browser authorization flow, refresh token storage or claim of certificate-bound token enforcement.

## Parallel delivery and batching

The server reads `PULSE_HOOK_WORKERS` (default 4) and `PULSE_HOOK_PER_HOST` (default 2) at startup. Both accept integers from 1 to 16. **Webhooks → Delivery → Parallel requests** sets the hook limit, initially one. A request requires capacity under all three limits. Hosts are grouped by DNS name across ports and routes. The local fixture has a separate bucket. OAuth work conservatively reserves both the issuer and the receiver for the entire job. A shared hostname takes one slot. **Refresh workers** reads process-local totals across hooks. Active and peak count occupied slots including local claim and acknowledgment work. Request and event counters include attempted sends and retries, exclude token requests and reset on restart.

Enable **Batch events** only when the receiver understands the versioned wrapper. These fields go inside the existing `request` object.

```json
{
  "max_in_flight": 4,
  "batch": {
    "max_events": 50,
    "max_bytes": 1048576,
    "flush_ms": 500
  }
}
```

* A batch closes at 2–500 events, 1,024–4,194,304 encoded UTF-8 bytes including the wrapper, or 1–60,000 ms since the oldest queued member. Whichever threshold is reached first makes it eligible. If the next event would overflow the byte budget, the current group can leave early. A single event must fit with its wrapper or the originating transaction fails. Flush time is a scheduling threshold. Worker availability, durable commits and the scheduler's 20 ms polling interval affect actual send time. An offline backlog retains its original age.
* PulseDB reserves pending IDs in memory under one coordinator for the exclusively opened store. It rotates across hooks and groups only compatible deliveries of one hook, table, revision, request profile and retry state. Ready row changes within a hook are selected by numeric commit sequence and event position. Unordered hooks allow later events to pass delayed retries. See [delivery order](#delivery-order) for stronger guarantees. The revision stamped on queued work retains its own concurrency setting.
* Each member has the shape `{"deliveryId":"…","eventId":"…","body":{}}`. The outer object contains `version: 1` and an `events` array. The inner body is the configured payload. Preview shows a single-member example. Test sends and manually replayed members always travel alone. Normal single-event mode keeps the original unwrapped contract.
* For batches, `Idempotency-Key` and `X-PulseDB-Event-Id` carry the batch ID. `X-PulseDB-Batch-Size` is the event count. Timestamp, attempt and webhook headers apply to the entire request. For HMAC, replace the delivery ID with that batch ID in the signing input and sign the exact outer body bytes. Verify the signature before processing any member.
* Before the first send, one durable commit records the batch ID, count and positions. A single response acknowledges or fails every member together, in one subsequent commit. Pending work resumes after shutdown. Automatic retries reconstruct the same body, member order and batch ID, even when new events arrive. A crash between remote acceptance and local acknowledgment can repeat a request. Apply all effects atomically or durably deduplicate by each member's delivery ID. Replaying a dead letter preserves its member ID and starts a fresh single-member batch with a distinct batch ID.
* Worker commits can conflict with concurrent explicit transactions or catalog writes. Re-read state and retry an explicitly rejected transaction. Never assume that a lost response means a write failed. The pending index and queue are memory-resident. The coordinator runs in one process with exclusive access to this store.

## Delivery order

In **Webhooks → Delivery**, choose **Delivery order** before enabling a hook. The API field is `request.order`. For example, choose `key` to deliver order 42's status updates in sequence while order 43 proceeds. Allow more than one parallel request if different groups should run concurrently.

| Value | What must wait for an earlier attempt |
| --- | --- |
| `unordered` (default) | Nothing beyond normal worker and destination limits. A delayed retry can be overtaken even with one worker. |
| `hook` | All later ordinary deliveries of this hook, including later revisions. |
| `key` | Later changes for the same table and primary key on this hook. The key need not be in the payload. |
| `transaction` | Later events from the same commit on this hook. Separate commits can overlap. |

Order uses numeric commit sequence and event position. Within a group, an in-flight, suspended or delayed oldest event holds back later requests until it succeeds or reaches a dead letter. Compatible neighbors may travel in one batch, in order. A batch never combines different ordered groups. The receiver must process members in array order. Different hooks have independent sequences. Test sends and confirmed manual replays travel independently and cannot restore historical order. Drain pending work before changing modes. Keep deduplication at the receiver because a crash can still repeat a request.

## Destination traffic and queue storage

Open **Webhooks → Delivery limits** as a human administrator. Choose a destination host, set its rule, review the store-wide capacity, then **Save limits** and confirm. **Use defaults** removes the selected override when saved. **Refresh metrics** preserves unsaved edits. A stale revision must be discarded and reapplied. The host list comes from approved routes, their token issuers, saved overrides and the local fixture. A rule grants no permission to send.

| Setting | Default | Permitted values |
| --- | ---: | ---: |
| Requests per second | 1,000 | 1–100,000 |
| Burst size | 16 | 1–10,000 |
| Failures to open | 5 | 1–100 |
| Cooldown in milliseconds | 30,000 | 100–3,600,000 |
| Pending events | 50,000 | 1 through total records |
| Total records | 100,000 | 1–1,000,000 |
| Reserved bytes | 167,772,160 | 4,096–201,326,592 |

Each destination hostname shares a token bucket across hooks, paths, ports and credentials. It starts full and refills continuously up to the burst size. One request, including a batch or retry, consumes one token before resolving the destination. This controls average starts with a burst allowance. Server and hook concurrency limits still apply. The OAuth issuer has a separate bucket and circuit using its hostname's rule, even when it shares the receiver's hostname. Cached tokens do not require a new exchange.

Transport failures, timeouts, HTTP 408, 429 and 5xx count toward the breaker. A retryable response with a valid positive Retry-After can open it early. The wait honors the receiver hint up to 12 hours and the configured cooldown on threshold or failed probe. The circuit blocks new starts while open. After cooldown the next eligible request becomes the only probe. A transient failure reopens the circuit. A non-transient response clears the failure streak, even if the request itself goes to dead letters. Already running attempts can finish. Waiting for capacity or cooldown does not spend the delivery's retry budget. Policy settings and queued retry times survive restart. Bucket balances, circuits, connection pools and counters reset.

**Queue storage** includes pending and suspended deliveries, retained successes and dead letters across all hooks. The byte meter charges the delivery ID, framing and serialized data. Pending records reserve 3,072 bytes for changing attempt metadata alongside the stable fields. Terminal records use their actual JSON size. A new matching write, test or replay exceeding a limit fails with `OUTBOX_FULL`. An entire business transaction rolls back, including events created before the limit was reached. Lowering a limit never discards records. Existing work can still complete. Let the backlog drain and use [history retention](operations.md#history-limits-and-safe-retries) to release retained capacity. Budget for completed records even if pending is zero. The meter covers live logical queue data. WAL segments, backups, total memory and other checkpoint metadata have independent costs.

To automate an edit, read `{"op":"webhook_workspace","workers_only":true}`, copy `queue.limits`, change the required fields and submit the full replacement with the current revision. This example assumes revision zero and no other host overrides.

```json
{
  "op": "set_delivery_policy",
  "confirm": true,
  "limits": {
    "revision": 0,
    "max_pending": 500,
    "max_records": 1000,
    "max_bytes": 4194304,
    "hosts": {
      "fixture": { "rps": 12, "burst": 4, "failures": 3, "cooldown_ms": 5000 }
    }
  }
}
```

The response contains the updated queue report. Read `workers.destinations` for receiver and `issuer:<host>` state, starts, available tokens, consecutive failures, opens and estimated wait. `workers.clients` counts HTTP clients built and cache hits across the server. An HTTP client may open multiple connections. The [traffic benchmark](../benchmarks/traffic.md) measures actual TCP connections at the receiver.

HTTP/1.1 connections can be reused within one approved URL and credential reference. Before each external attempt PulseDB checks the complete current DNS answer and compares its sorted address set with the pinned pool. A changed set replaces that pool. Idle connections expire after 30 seconds, with at most the smaller of the per-host limit and worker count idle in each pool. Redirects, proxy inheritance and automatic HTTP client retries remain disabled.

## Boundaries and failure handling

* Every external URL, including an OAuth token endpoint, must be canonical HTTPS with a fully qualified DNS name, an explicit path (at least `/`), and an approved port. No userinfo, literal IP addresses, percent-encoded paths, query strings, fragments, redirects or proxy inheritance. Specify a non-default port in the approved URL and omit the default port. Path characters are letters, digits and `/-._~`.
* The sender resolves the name on each attempt. It rejects the entire result when an address is outside the permitted public unicast ranges or the list is too large. It pins the validated addresses for the request while keeping the original TLS hostname and certificate checks. The conservative address policy excludes loopback, private, link-local, metadata, mapped IPv6, transition and special-use ranges. See [OWASP guidance on outbound requests](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html) and the IANA [IPv4](https://www.iana.org/assignments/iana-ipv4-special-registry/iana-ipv4-special-registry.xhtml) and [IPv6](https://www.iana.org/assignments/iana-ipv6-special-registry/iana-ipv6-special-registry.xhtml) registries. Restrict outbound access at the network layer too.
* The only HTTP exception is [the opt-in local fixture](operations.md#local-signed-webhook), one numeric loopback address and port with a fixed `/events` path. Its alias follows the operator's current test receiver, including after a restart. Keep it unset outside isolated tests.
* POST, PUT, PATCH and DELETE are supported. Each carries JSON. Up to 16 public custom headers and 16 query pairs are allowed. Names are unique ignoring case and bounded to 64 bytes, values to 512 bytes. Use plain ASCII `X-` headers. Credential-like, routing, forwarded, method override and protocol names are restricted. External names also require explicit policy approval. Values are static. Only the JSON body substitutes fields. Never trust a receiver that uses these parameters to choose an arbitrary upstream URL.
* Configurations are limited to 16 KiB, 16 predicates and 64 selected fields. The managed payload limit is 256 KiB. A failed projection, oversized payload or excess transaction size fails the business commit. The admin screen supports up to 1,024 catalog entries including retired names. The in-memory catalog and queue still share the 256 MiB checkpoint metadata limit. Use [history retention](operations.md#history-limits-and-safe-retries) and watch queue growth.
* Each row produces its net change at commit. A rollback, insert followed by deletion, unchanged update, or non-match creates no queued delivery. No historical rescan occurs. Body, route, credential reference, method and revision are captured atomically. Editing the hook affects future events. Pausing stops new matches and suspends the pending queue. Retirement requires confirmation and no pending or dead-letter records. Retired names stay reserved.
* Workers verify the owner and route again immediately before dispatch, after DNS and any token exchange. Disabling a route or pausing a hook cannot recall a request that crossed this boundary. Controls are restricted to human administrator sessions. Ordinary grants, MCP and agent sessions cannot authorize sends. This build has no delegated webhook roles, credential vault UI or AI approval workflow for delivery.
* Choose 100–30,000 ms per attempt, 1–8 attempts and a first wait of 1–3,600 seconds. Delays double to a 12-hour cap. A 2xx response acknowledges delivery. Transport failures, timeouts, 408, 429 and 5xx retry. For retryable receiver responses, [Retry-After](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3) accepts seconds or an HTTP date and can extend the delay up to 12 hours. Redirects, blocked addresses and other receiver errors go to dead letters except for the first OAuth 401. An offline or disallowed route appears suspended. Manual replay starts a fresh attempt budget with the same immutable payload and delivery ID. A crash before local acknowledgment can repeat a request.
* Response inspection records HTTP status, elapsed milliseconds, attempt time and up to 16 KiB of counted response bytes. It never saves the remote body or headers. Those could include credentials or untrusted HTML. The attempt timeout includes DNS resolution, OAuth exchange, sending and reading the response.
* Back up before using these features. [PC06](architecture.md) protects managed subscriptions. Saving a configuration with an explicit concurrency limit, batching, OAuth or mTLS introduces a WorkerHook log change and requires at least PC07 for subsequent checkpoints. Saving a store delivery policy or enabling ordered delivery writes a DeliveryPolicy change and requires at least PC08 for subsequent checkpoints, compacted copies and backups. Upgrade all readers before making that change. The original CLI and SQL syntax for a fixture-only insert hook continues to work.

See the [server policy tests](../src/webhooks/sender.rs), [transaction tests](../tests/webhooks.rs), [browser exercise](../ui/management/webhook-smoke.mjs) and [worker measurements](../benchmarks/workers.md).

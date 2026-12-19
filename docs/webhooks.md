# Webhook editor and outbound policy

PulseDB sends one HTTP request per matching committed row change. The server administrator approves routes and loads credentials before startup. A signed-in, non-agent database administrator configures the subscriptions, previews payloads, and decides when to send a test. No browser, polling script or forwarding service is needed to dispatch committed events.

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

5. Choose the timeout, maximum attempts and first retry delay under **Retries**. Review the hook, then save. New hooks start enabled. Saving a paused hook preserves its paused state. The first save of a legacy hook upgrades it. Review projections and retry settings first.
6. Set **Row key** to `12480`. Choose INSERT and **Preview payload**. This reads a row locally. Empty key selects the first available row. Use a quoted JSON string to distinguish a numeric-looking text key from a number. For UPDATE, the optional previous-row JSON models the old state. For DELETE, only OLD is present.
7. For an enabled, saved, matching hook with an active destination, **Send test** asks for confirmation, then queues one real HTTP request with `X-PulseDB-Test: true`. Test with a disposable receiver. The receiver can perform actual work. PulseDB recomputes the payload and requires it to match the supplied preview and saved configuration. This prevents accidental sends from a stale editor. It is not a second-person approval protocol.
8. Open **Deliveries** to filter by status and search by hook or delivery ID. Expand a row to inspect the last eight attempts, status, times, byte count and next retry. Refresh to see changes. To replay a dead letter, check its original target first and confirm **Replay delivery**. A receiver must durably deduplicate by `Idempotency-Key`.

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

References use uppercase letters, digits and underscores, up to 48 characters. Approved external credentials are ASCII, up to 4,096 bytes. One authentication method applies per profile. HMAC profiles use the [signature contract](operations.md#local-signed-webhook). The other profiles send their own credential instead of a signature. The fixture accepts HMAC only. Automatic headers include `Content-Type: application/json`, `X-PulseDB-Timestamp`, `X-PulseDB-Event-Id`, `X-PulseDB-Webhook-Id`, `X-PulseDB-Delivery-Attempt` and `Idempotency-Key`.

## Boundaries and failure handling

* The URL must be canonical HTTPS with a fully qualified DNS name, an explicit path (at least `/`), and an approved port. No userinfo, literal IP addresses, percent-encoded paths, query strings, fragments, redirects or proxy inheritance. Specify a non-default port in the approved URL and omit the default port. Path characters are letters, digits and `/-._~`.
* The sender resolves the name on each attempt. It rejects the entire result when an address is outside the permitted public unicast ranges or the list is too large. It pins the validated addresses for the request while keeping the original TLS hostname and certificate checks. The conservative address policy excludes loopback, private, link-local, metadata, mapped IPv6, transition and special-use ranges. See [OWASP guidance on outbound requests](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html) and the IANA [IPv4](https://www.iana.org/assignments/iana-ipv4-special-registry/iana-ipv4-special-registry.xhtml) and [IPv6](https://www.iana.org/assignments/iana-ipv6-special-registry/iana-ipv6-special-registry.xhtml) registries. Restrict outbound access at the network layer too.
* The only HTTP exception is [the opt-in local fixture](operations.md#local-signed-webhook), one numeric loopback address and port with a fixed `/events` path. Its alias follows the operator's current test receiver, including after a restart. Keep it unset outside isolated tests.
* POST, PUT, PATCH and DELETE are supported. Each carries JSON. Up to 16 public custom headers and 16 query pairs are allowed. Names are unique ignoring case and bounded to 64 bytes, values to 512 bytes. Use plain ASCII `X-` headers. Credential-like, routing, forwarded, method override and protocol names are restricted. External names also require explicit policy approval. Values are static. Only the JSON body substitutes fields. Never trust a receiver that uses these parameters to choose an arbitrary upstream URL.
* Configurations are limited to 16 KiB, 16 predicates and 64 selected fields. The managed payload limit is 256 KiB. A failed projection, oversized payload or excess transaction size fails the business commit. The admin screen supports up to 1,024 catalog entries including retired names. The in-memory catalog and queue still share the 256 MiB checkpoint metadata limit. Use [history retention](operations.md#history-limits-and-safe-retries) and watch queue growth.
* Each row produces its net change at commit. A rollback, insert followed by deletion, unchanged update, or non-match creates no queued delivery. No historical rescan occurs. Body, route, credential reference, method and revision are captured atomically. Editing the hook affects future events. Pausing stops new matches and suspends the pending queue. Retirement requires confirmation and no pending or dead-letter records. Retired names stay reserved.
* A single worker uses a dispatch-time owner and route check. Disabling a route or pausing a hook cannot recall a request that crossed this boundary. Controls are restricted to human administrator sessions. Ordinary grants, MCP and agent sessions cannot authorize sends. This build has no delegated webhook roles, credential vault UI or AI approval workflow for delivery.
* Choose 100–30,000 ms per attempt, 1–8 attempts and a first wait of 1–3,600 seconds. Delays double to a 12-hour cap. A 2xx response acknowledges delivery. Transport failures, timeouts, 408, 429 and 5xx retry. Redirects, blocked addresses and other HTTP failures go to dead letters. An offline or disallowed route appears suspended. Manual replay starts a fresh attempt budget with the same immutable payload and delivery ID. A crash before local acknowledgment can repeat a request.
* Response inspection records HTTP status, elapsed milliseconds, attempt time and up to 16 KiB of counted response bytes. It never saves the remote body or headers. Those could include credentials or untrusted HTML. The current worker handles one request at a time. There is no batching, parallel lease management or exactly-once guarantee.
* Back up before the first managed hook. [PC06](architecture.md) prevents older binaries from silently treating an edited hook as a legacy insert rule. The original CLI and SQL syntax for a fixture-only insert hook continues to work.

See the [server policy tests](../src/webhooks/sender.rs), [transaction tests](../tests/webhooks.rs), [browser exercise](../ui/management/webhook-smoke.mjs) and [measurements](../benchmarks/webhooks.md).

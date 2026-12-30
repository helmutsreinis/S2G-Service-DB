import React, { useEffect, useState } from "react";
import Limits from "./limits";
type Data = Record<string, any>;
type Api = (q: Data) => Promise<Data>;
type Pair = [string, string];
type Condition = {
  source: string;
  field: string;
  path: string;
  op: string;
  value: string;
  ignore_case: boolean;
  kind: string;
};
type Route = {
  binding?: { principal: string; tenant: string };
  order?: string;
  max_in_flight?: number;
  batch?: { max_events: number; max_bytes: number; flush_ms: number };
  mutual_tls?: boolean;
  url: string;
  method: string;
  auth: string;
  secret_ref: string;
  api_header: string;
  timeout_ms: number;
  max_attempts: number;
  delay_s: number;
};
const methods = ["POST", "PUT", "PATCH", "DELETE"];
const local = {
  url: "fixture",
  auth: "hmac",
  secret_ref: "fixture",
  api_header: "",
  methods,
};
const labels: Record<string, string> = {
  hmac: "HMAC-SHA256",
  basic: "Basic",
  bearer: "Bearer",
  api_key: "API key",
  oauth2: "OAuth 2.0",
  mtls: "Mutual TLS",
};
const blank: Route = {
  ...local,
  method: "POST",
  timeout_ms: 5000,
  max_attempts: 8,
  delay_s: 5,
};
const allEvents = ["INSERT", "UPDATE", "DELETE"];
const toggle = (v: string[], x: string) =>
  v.includes(x) ? v.filter((y) => y !== x) : [...v, x];
const when = (t: number) => (t ? new Date(t * 1000).toLocaleString() : "—");
function errorText(e: unknown) {
  return e instanceof Error ? e.message : "Request failed";
}
function jsonValue(v: string) {
  try {
    return JSON.parse(v);
  } catch {
    throw Error(
      "Check JSON syntax in the template, previous values or typed filter.",
    );
  }
}
function entries(rows: Pair[]) {
  const seen = new Set<string>();
  for (const [k] of rows) {
    if (!k || seen.has(k.toLowerCase()))
      throw Error("Use a unique name for every header and query parameter.");
    seen.add(k.toLowerCase());
  }
  return Object.fromEntries(rows);
}
function Pairs({
  label,
  value,
  update,
}: {
  label: string;
  value: Pair[];
  update: (p: Pair[]) => void;
}) {
  return (
    <div className="wh-pairs">
      <div className="wh-line">
        <h3>{label === "header" ? "Custom headers" : "Query parameters"}</h3>
        <button
          disabled={value.length >= 16}
          onClick={() => update([...value, ["", ""]])}
        >
          + Add {label}
        </button>
      </div>
      {value.map(([k, v], i) => (
        <div className="wh-pair" key={i}>
          <input
            aria-label={label + " name " + (i + 1)}
            placeholder={label === "header" ? "X-Tenant" : "region"}
            value={k}
            onChange={(e) =>
              update(value.map((p, j) => (j === i ? [e.target.value, v] : p)))
            }
          />
          <input
            aria-label={label + " value " + (i + 1)}
            placeholder="Value"
            value={v}
            onChange={(e) =>
              update(value.map((p, j) => (j === i ? [k, e.target.value] : p)))
            }
          />
          <button
            aria-label={"Remove " + label + " " + (i + 1)}
            onClick={() => update(value.filter((_, j) => i !== j))}
          >
            ×
          </button>
        </div>
      ))}
    </div>
  );
}
function rule(field: string): Condition {
  return {
    source: "NEW",
    field,
    path: "",
    op: "eq",
    value: "",
    ignore_case: false,
    kind: "Text",
  };
}
function fromRule(r: Data): Condition {
  return {
    ...rule(r.field),
    ...r,
    value: typeof r.value === "string" ? r.value : JSON.stringify(r.value),
    kind: typeof r.value === "string" ? "Text" : "JSON",
  };
}
function Rules({
  groups,
  columns,
  update,
}: {
  groups: Condition[][];
  columns: string[];
  update: (g: Condition[][]) => void;
}) {
  function edit(i: number, j: number, patch: Partial<Condition>) {
    update(
      groups.map((g, n) =>
        i === n ? g.map((r, m) => (m === j ? { ...r, ...patch } : r)) : g,
      ),
    );
  }
  return (
    <>
      <h3>Match conditions</h3>
      {!groups.length && (
        <p>Every committed change of the selected types matches.</p>
      )}
      {groups.map((g, i) => (
        <div key={i} className="wh-group">
          <strong>
            {i ? "OR · " : ""}Group {i + 1} · Match all
          </strong>
          {g.map((r, j) => (
            <div className="wh-rule" key={j}>
              <label>
                Row
                <select
                  value={r.source}
                  onChange={(e) => edit(i, j, { source: e.target.value })}
                >
                  <option>NEW</option>
                  <option>OLD</option>
                </select>
              </label>
              <label>
                Column
                <select
                  value={r.field}
                  onChange={(e) => edit(i, j, { field: e.target.value })}
                >
                  {columns.map((f) => (
                    <option key={f}>{f}</option>
                  ))}
                </select>
              </label>
              <label>
                JSON pointer
                <input
                  placeholder="/address/city"
                  value={r.path}
                  onChange={(e) => edit(i, j, { path: e.target.value })}
                />
              </label>
              <label>
                Operator
                <select
                  value={r.op}
                  onChange={(e) => edit(i, j, { op: e.target.value })}
                >
                  {Object.entries({
                    eq: "Equals",
                    ne: "Not equal",
                    contains: "Contains",
                    prefix: "Starts with",
                    suffix: "Ends with",
                    lt: "<",
                    lte: "≤",
                    gt: ">",
                    gte: "≥",
                    is_null: "Is null",
                  }).map(([v, l]) => (
                    <option value={v} key={v}>
                      {l}
                    </option>
                  ))}
                </select>
              </label>
              {r.op !== "is_null" && (
                <>
                  <label>
                    Value type
                    <select
                      value={r.kind}
                      onChange={(e) => edit(i, j, { kind: e.target.value })}
                    >
                      <option>Text</option>
                      <option>JSON</option>
                    </select>
                  </label>
                  <label>
                    Value
                    <input
                      value={r.value}
                      onChange={(e) => edit(i, j, { value: e.target.value })}
                    />
                  </label>
                  <label className="wh-check">
                    <input
                      type="checkbox"
                      checked={r.ignore_case}
                      onChange={(e) =>
                        edit(i, j, { ignore_case: e.target.checked })
                      }
                    />
                    Ignore case
                  </label>
                </>
              )}
              <button
                onClick={() =>
                  update(
                    groups
                      .map((a, n) =>
                        n === i ? a.filter((_, m) => m !== j) : a,
                      )
                      .filter((a) => a.length),
                  )
                }
              >
                Remove
              </button>
            </div>
          ))}
          <button
            onClick={() =>
              update(
                groups.map((a, n) => (n === i ? [...a, rule(columns[0])] : a)),
              )
            }
          >
            + AND condition
          </button>
        </div>
      ))}
      <button
        disabled={!columns.length}
        onClick={() => update([...groups, [rule(columns[0])]])}
      >
        {groups.length ? "+ OR group" : "+ Add filter"}
      </button>
    </>
  );
}
export function Webhooks({
  initial,
  api,
  tables,
  history,
}: {
  initial: Data;
  api: Api;
  tables: string[];
  history: () => void;
}) {
  const [workspace, setWorkspace] = useState(initial),
    [selected, select] = useState(initial.hooks[0]?.id || "");
  const [epoch, reset] = useState(0);
  const [limits, showLimits] = useState(false);
  function open(id: string) {
    showLimits(false);
    select(id);
    reset((n) => n + 1);
  }
  async function reload(id: string) {
    const data = await api({ op: "webhook_workspace" });
    setWorkspace(data);
    open(id);
  }
  return (
    <div className="wh">
      <div className="wh-list">
        <select
          aria-label="Saved webhook"
          value={selected}
          onChange={(e) => open(e.target.value)}
        >
          <option value="">New webhook</option>
          {workspace.hooks.map((v: Data) => (
            <option value={v.id} key={v.id}>
              {v.hook.name} · {v.hook.table}
              {v.hook.enabled ? "" : " · paused"}
            </option>
          ))}
        </select>
        <button onClick={() => open("")}>+ New webhook</button>
        <div className="spacer" />
        <button aria-pressed={limits} onClick={() => showLimits(!limits)}>
          {limits ? "Webhook editor" : "Delivery limits"}
        </button>
        <button onClick={history}>View deliveries →</button>
      </div>
      <div hidden={!limits}>
        <Limits initial={workspace} api={api} active={limits} />
      </div>
      <div hidden={limits}>
        <Editor
          key={epoch}
          entry={workspace.hooks.find((h: Data) => h.id === selected)}
          {...{ workspace, tables, api, reload }}
        />
      </div>
    </div>
  );
}
function Editor({
  entry,
  workspace,
  tables,
  api,
  reload,
}: {
  entry?: Data;
  workspace: Data;
  tables: string[];
  api: Api;
  reload: (id: string) => Promise<void>;
}) {
  const h = entry?.hook,
    c = h?.config,
    rev = h?.revision || 0;
  const [tab, go] = useState("Request"),
    [name, setName] = useState<string>(h?.name || "");
  const [table, setTable] = useState<string>(h?.table || tables[0] || "");
  const [columns, setColumns] = useState<string[]>([]),
    [collection, setCollection] = useState(false),
    [extra, extraField] = useState("");
  const [fields, setFields] = useState<string[]>(c?.fields || h?.fields || []);
  const [events, setEvents] = useState<string[]>(c?.events || ["INSERT"]);
  const [route, setRoute] = useState<Route>(() => {
    const { headers, query, methods, ...r } = c?.request || { ...blank, binding: workspace.fixture_binding || undefined };
    return r;
  });
  const [workers, setWorkers] = useState<Data>(workspace.workers);
  const [headers, setHeaders] = useState<Pair[]>(
    Object.entries(c?.request.headers || {}),
  );
  const [query, setQuery] = useState<Pair[]>(
    Object.entries(c?.request.query || {}),
  );
  const [groups, setGroups] = useState<Condition[][]>(() =>
    c
      ? c.groups.map((g: Data[]) => g.map(fromRule))
      : h?.contains || h?.below != null
        ? [
            [
              ...(h.contains
                ? [
                    {
                      ...rule("name"),
                      op: "contains",
                      value: h.contains,
                      ignore_case: true,
                    },
                  ]
                : []),
              ...(h.below != null
                ? [
                    {
                      ...rule("purchaseprice"),
                      op: "lt",
                      value: String(h.below),
                    },
                  ]
                : []),
            ],
          ]
        : [],
  );
  const [template, setTemplate] = useState(
    c?.template ? JSON.stringify(c.template, null, 2) : "",
  );
  const [sampleId, setId] = useState(""),
    [event, setEvent] = useState(events[0]),
    [previous, setPrevious] = useState("");
  const [preview, setPreview] = useState<Data | null>(null),
    [busy, start] = useState(false),
    [error, fail] = useState(""),
    [notice, say] = useState("");
  const [dirty, change] = useState(!c);
  useEffect(() => {
    let live = true;
    if (table)
      (async () => {
        const schema = await api({ op: "describe", table });
        let keys = Object.keys(schema.fields);
        if (schema.collection) {
          const row = await api({ op: "select", table, limit: 1 });
          keys = [
            ...new Set([schema.pk, ...Object.keys(row[0] || {}), ...fields]),
          ];
        }
        if (live) {
          setColumns(keys);
          setCollection(schema.collection);
          if (!fields.length) setFields(keys.slice(0, 64));
        }
      })().catch((e) => {
        if (live) fail(errorText(e));
      });
    return () => {
      live = false;
    };
  }, [table]);
  function invalidate() {
    setPreview(null);
    say("");
    fail("");
  }
  function changed() {
    invalidate();
    change(true);
  }
  function patch(values: Partial<Route>) {
    changed();
    setRoute({ ...route, ...values });
  }
  const endpoints: Data[] = [
    { ...local, binding: workspace.fixture_binding || undefined },
    ...workspace.endpoints.filter((e: Data) => e.tables.includes(table)),
  ];
  const selected = endpoints.find(
    (e) =>
      e.url === route.url &&
      e.auth === route.auth &&
      !!e.mutual_tls === !!route.mutual_tls &&
      e.secret_ref === route.secret_ref &&
      e.binding?.principal === route.binding?.principal &&
      e.binding?.tenant === route.binding?.tenant,
  );
  function useDestination(index: number) {
    const e = endpoints[index];
    if (!e) return;
    patch({
      url: e.url,
      binding: e.binding,
      auth: e.auth,
      mutual_tls: e.mutual_tls || undefined,
      secret_ref: e.secret_ref,
      api_header: e.api_header,
      method: e.methods[0],
    });
    setHeaders([]);
    setQuery([]);
  }
  const protectedTable = !!workspace.protected_tables?.[table];
  const scopeMismatch = protectedTable !== !!route.binding;
  const fixture = route.url === "fixture";
  const destination = fixture
    ? workspace.fixture || "Local fixture offline"
    : route.url;
  const url =
    destination +
    (query.length ? "?" + new URLSearchParams(query).toString() : "");
  function data() {
    if (!name.trim()) throw Error("Enter a webhook name.");
    return {
      name,
      revision: rev,
      replace: !!h,
      config: {
        table,
        fields,
        events,
        template: template.trim() ? jsonValue(template) : null,
        request: { ...route, headers: entries(headers), query: entries(query) },
        groups: groups.map((g) =>
          g.map(({ kind, ...r }) => ({
            ...r,
            value:
              r.op === "is_null"
                ? null
                : kind === "Text"
                  ? r.value
                  : jsonValue(r.value),
          })),
        ),
      },
    };
  }
  async function work(f: () => Promise<void>) {
    if (busy) return;
    start(true);
    fail("");
    say("");
    try {
      await f();
    } catch (e) {
      fail(errorText(e));
    } finally {
      start(false);
    }
  }
  function save() {
    work(async () => {
      const draft = data();
      if (
        !fixture &&
        !confirm(
          "Enable delivery of matching rows to " +
            url +
            " using " +
            route.method +
            "?",
        )
      )
        return;
      const saved = await api({ ...draft, op: "save_hook" });
      await reload(saved.name);
    });
  }
  function sample() {
    work(async () => {
      setPreview(null);
      const draft = data();
      let id: unknown = sampleId.trim() || null;
      if (sampleId.trim())
        try {
          id = JSON.parse(sampleId);
        } catch {
          /* bare string key */
        }
      const input = {
        ...draft,
        id,
        event,
        previous: !route.binding && previous.trim() ? jsonValue(previous) : null,
        sample: crypto.randomUUID().replaceAll("-", ""),
      };
      const result = await api({ ...input, op: "preview_hook" });
      setPreview({ input, result });
    });
  }
  function send() {
    work(async () => {
      if (
        !preview ||
        !confirm(
          "Send this sample row to " +
            url +
            " using " +
            route.method +
            "? This can have real effects.",
        )
      )
        return;
      const sent = await api({
        ...preview.input,
        op: "test_hook",
        preview: preview.result,
        confirm: true,
      });
      setPreview(null);
      say("Test queued · " + sent.delivery);
    });
  }
  const tabs = [
    "Request",
    "Events & filters",
    "Payload",
    "Delivery",
    "Retries",
  ];
  const batchLimits = [
    ["Max events", "max_events", 2, 500],
    ["Max bytes", "max_bytes", 1024, 4194304],
    ["Flush interval (ms)", "flush_ms", 1, 60000],
  ] as const;
  const batch = route.batch;
  const cert = route.auth === "mtls" || route.mutual_tls;
  const retryMs = [
    ["Timeout (ms)", "timeout_ms", 100, 30000],
    ["Max attempts", "max_attempts", 1, 8],
    ["Initial delay (s)", "delay_s", 1, 3600],
  ] as const;
  const secrets =
    route.auth === "hmac"
      ? "X-PulseDB-Signature"
      : route.auth === "api_key"
        ? route.api_header
        : "Authorization";
  return (
    <div>
      {error && <p role="alert">{error}</p>}
      {notice && <p role="status">{notice}</p>}
      <fieldset className="wh-layout" disabled={busy}>
        <div className="wh-card">
          <div className="wh-heading">
            <h3>{h ? "Edit webhook" : "Create webhook"}</h3>
            {h && (
              <>
                <span className={"wh-chip " + (h.enabled ? "ok" : "")}>
                  {h.enabled ? "Enabled" : "Paused"}
                </span>
                <small>{rev ? "Revision " + rev : "Legacy"}</small>
              </>
            )}
            <div className="spacer" />
            {h && (
              <button
                onClick={() =>
                  work(async () => {
                    if (
                      !h.enabled &&
                      !confirm(
                        "Resume new matches and previously queued deliveries?",
                      )
                    )
                      return;
                    await api({ op: h.enabled ? "pause" : "resume", name });
                    await reload(entry!.id);
                  })
                }
              >
                {h.enabled ? "Pause" : "Resume"}
              </button>
            )}
          </div>
          <div className="wh-grid">
            <label>
              Hook name
              <input
                value={name}
                disabled={!!h}
                placeholder="order_dispatch"
                onChange={(e) => {
                  changed();
                  setName(e.target.value);
                }}
              />
            </label>
            <label>
              Source table
              <select
                value={table}
                onChange={(e) => {
                  changed();
                  setFields([]);
                  setColumns([]);
                  setGroups([]);
                  setTemplate("");
                  setTable(e.target.value);
                  setId("");
                  useDestination(0);
                }}
              >
                {tables.map((t) => (
                  <option key={t}>{t}</option>
                ))}
              </select>
            </label>
          </div>
          <div className="wh-tabs">
            {tabs.map((t) => (
              <button key={t} aria-pressed={tab === t} onClick={() => go(t)}>
                {t}
              </button>
            ))}
          </div>
          {tab === "Request" && (
            <>
              <div className="wh-target">
                <label>
                  Method
                  <select
                    value={route.method}
                    onChange={(e) => patch({ method: e.target.value })}
                  >
                    {(selected?.methods || methods).map((m: string) => (
                      <option key={m}>{m}</option>
                    ))}
                  </select>
                </label>
                <label>
                  Approved URL
                  <select
                    value={selected ? endpoints.indexOf(selected) : -1}
                    onChange={(e) => useDestination(Number(e.target.value))}
                  >
                    {!selected && (
                      <option value="-1" disabled>
                        Blocked · {route.url}
                      </option>
                    )}
                    {endpoints.map((e, i) => (
                      <option key={i} value={i}>
                        {i
                          ? e.url + " · " + e.secret_ref
                          : workspace.fixture || "Local fixture · offline"}
                        {e.binding && " · " + e.binding.tenant + " / " + e.binding.principal}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <div className="wh-grid">
                <label>
                  Authentication
                  <select
                    value={selected ? endpoints.indexOf(selected) : -1}
                    onChange={(e) => useDestination(Number(e.target.value))}
                  >
                    {!selected && (
                      <option value="-1" disabled>
                        Blocked
                      </option>
                    )}
                    {endpoints.map(
                      (e, i) =>
                        e.url === route.url && (
                          <option value={i} key={i}>
                            {labels[e.auth]}
                            {e.mutual_tls ? " + mTLS" : ""} · {e.secret_ref}
                          </option>
                        ),
                    )}
                  </select>
                </label>
                <label>
                  Credential reference
                  <input readOnly value={route.secret_ref} />
                </label>
              </div>
              <small>
                {!selected
                  ? "Destination is no longer approved. Choose another route."
                  : fixture
                    ? "Loopback test only. Approve HTTPS destinations in the server’s PULSE_HOOK_ENDPOINTS policy."
                    : "Allowed headers · " +
                      (selected.headers.join(", ") || "none") +
                      " / Query · " +
                      (selected.query.join(", ") || "none")}
              </small>
              {route.binding && (
                <p>Tenant <strong>{route.binding.tenant}</strong> · Service account{" "}
                  <strong>{route.binding.principal}</strong>. Only readable fields can be selected or filtered.</p>
              )}
              {scopeMismatch && (
                <p role="alert">{protectedTable
                  ? "Choose an approved destination bound to a tenant and service account."
                  : "This destination requires a tenant-protected table."}</p>
              )}
              {!dirty && entry?.authorized === false && (
                <p role="alert">Delivery suspended. Check account status, grants and readable fields.</p>
              )}
              {selected && (cert || selected.token_url) && (
                <div className="wh-group wh-profile">
                  {selected.token_url && (
                    <>
                      <h3>OAuth client credentials</h3>
                      <p>{selected.token_url}</p>
                      <p>Scope · {selected.scope || "Issuer default"}</p>
                    </>
                  )}
                  {cert && (
                    <p>
                      Client certificate · {selected.secret_ref}
                      {selected.token_url
                        ? " · Presented to both endpoints"
                        : ""}
                    </p>
                  )}
                  <small>
                    Only the server can access credentials. Preview makes no
                    network requests.
                  </small>
                </div>
              )}
              <Pairs
                label="header"
                value={headers}
                update={(v) => {
                  changed();
                  setHeaders(v);
                }}
              />
              <Pairs
                label="parameter"
                value={query}
                update={(v) => {
                  changed();
                  setQuery(v);
                }}
              />
              <small>
                Use public values only. PulseDB stores custom parameters in the
                database. Credentials stay on the server.
              </small>
            </>
          )}
          {tab === "Events & filters" && (
            <>
              <h3>Committed changes</h3>
              <div className="wh-fields">
                {allEvents.map((e) => (
                  <label key={e} className="wh-check">
                    <input
                      type="checkbox"
                      checked={events.includes(e)}
                      onChange={() => {
                        changed();
                        const a = toggle(events, e);
                        setEvents(a);
                        setEvent(a[0] || "");
                      }}
                    />
                    {e}
                  </label>
                ))}
              </div>
              <Rules
                columns={columns}
                groups={groups}
                update={(v) => {
                  changed();
                  setGroups(v);
                }}
              />
              <p>
                Use NEW for inserted rows, OLD for deleted rows, or both for
                transitions. JSON pointers start with / and follow nested keys.
              </p>
            </>
          )}
          {tab === "Payload" && (
            <>
              <div className="wh-line">
                <h3>Included fields</h3>
                <button
                  onClick={() => {
                    changed();
                    setFields(fields.length === columns.length ? [] : columns);
                  }}
                >
                  {fields.length === columns.length ? "Clear" : "Select all"}
                </button>
              </div>
              <div className="wh-fields">
                {columns.map((f) => (
                  <label className="wh-check" key={f}>
                    <input
                      type="checkbox"
                      checked={fields.includes(f)}
                      onChange={() => {
                        changed();
                        setFields(toggle(fields, f));
                      }}
                    />
                    {f}
                  </label>
                ))}
              </div>
              {collection && (
                <div className="wh-line">
                  <input
                    aria-label="Collection field"
                    value={extra}
                    placeholder="Another document field"
                    onChange={(e) => extraField(e.target.value)}
                  />
                  <button
                    disabled={!extra || columns.includes(extra)}
                    onClick={() => {
                      changed();
                      setColumns([...columns, extra]);
                      setFields([...fields, extra]);
                      extraField("");
                    }}
                  >
                    Add field
                  </button>
                </div>
              )}
              <div className="wh-line">
                <h3>JSON template</h3>
                <button
                  onClick={() => {
                    changed();
                    setTemplate(
                      JSON.stringify(
                        Object.fromEntries(
                          fields.map((f) => [
                            f,
                            "{{" +
                              (events[0] === "DELETE" ? "OLD" : "NEW") +
                              "." +
                              f +
                              "}}",
                          ]),
                        ),
                        null,
                        2,
                      ),
                    );
                  }}
                >
                  Use fields
                </button>
                <button
                  onClick={() => {
                    changed();
                    setTemplate("");
                  }}
                >
                  Use envelope
                </button>
              </div>
              <textarea
                aria-label="JSON template"
                spellCheck={false}
                value={template}
                onChange={(e) => {
                  changed();
                  setTemplate(e.target.value);
                }}
                placeholder={'{"order": "{{NEW.id}}"}'}
              />
              <small>
                Leave blank for the event envelope, including the primary key
                and selected fields. In custom JSON, use {"{{NEW.field}}"} and{" "}
                {"{{OLD.field}}"} as complete string values. PulseDB preserves
                each field’s type.
              </small>
            </>
          )}
          {tab === "Delivery" && (
            <>
              <div className="wh-line">
                <h3>Delivery workers</h3>
                <button
                  onClick={() =>
                    work(async () =>
                      setWorkers(
                        (
                          await api({
                            op: "webhook_workspace",
                            workers_only: true,
                          })
                        ).workers,
                      ),
                    )
                  }
                >
                  Refresh workers
                </button>
              </div>
              {workers && (
                <div className="wh-metrics">
                  {[
                    ["Active", workers.active + " / " + workers.limit],
                    ["Peak", workers.peak],
                    ["Requests", workers.requests],
                    ["Events", workers.events],
                  ].map(([label, n]) => (
                    <div key={label}>
                      <small>{label}</small>
                      <strong>{n}</strong>
                    </div>
                  ))}
                </div>
              )}
              <div className="wh-grid wh-concurrency">
                <label>
                  Parallel requests
                  <input
                    type="number"
                    min={1}
                    max={16}
                    value={route.max_in_flight ?? 1}
                    onChange={(e) =>
                      patch({ max_in_flight: Number(e.target.value) })
                    }
                  />
                </label>
                <label>
                  Delivery order
                  <select
                    value={route.order || "unordered"}
                    onChange={(e) =>
                      patch({
                        order:
                          e.target.value === "unordered"
                            ? undefined
                            : e.target.value,
                      })
                    }
                  >
                    <option value="unordered">Unordered</option>
                    <option value="hook">Per hook</option>
                    <option value="key">Per primary key</option>
                    <option value="transaction">Within each transaction</option>
                  </select>
                </label>
              </div>
              <small>
                Server limit · {workers?.per_host} per host.{" "}
                {route.order && route.order !== "unordered"
                  ? "Retries block later events in the same group until success or dead letter. Drain pending work before changing order."
                  : "Requests may finish out of order."}
              </small>
              <div className="wh-line wh-pairs">
                <h3>Event batching</h3>
                <label className="wh-check">
                  <input
                    type="checkbox"
                    checked={!!batch}
                    onChange={(e) =>
                      patch({
                        batch: e.target.checked
                          ? {
                              max_events: 50,
                              max_bytes: 1048576,
                              flush_ms: 1000,
                            }
                          : undefined,
                      })
                    }
                  />
                  Batch events
                </label>
              </div>
              {batch ? (
                <>
                  <div className="wh-rule wh-batch">
                    {batchLimits.map(([label, k, min, max]) => (
                      <label key={k}>
                        {label}
                        <input
                          type="number"
                          min={min}
                          max={max}
                          value={batch[k]}
                          onChange={(e) =>
                            patch({
                              batch: { ...batch, [k]: Number(e.target.value) },
                            })
                          }
                        />
                      </label>
                    ))}
                  </div>
                  <small>
                    The first limit reached sends the batch. One response covers
                    every event. Retries keep the same batch ID and body.
                  </small>
                </>
              ) : (
                <small>Each matching event sends a separate request.</small>
              )}
              <p>
                Worker counts include attempts across all hooks since startup.
              </p>
            </>
          )}
          {tab === "Retries" && (
            <>
              <div className="wh-grid">
                {retryMs.map(([title, k, min, max]) => (
                  <label key={k}>
                    {title}
                    <input
                      type="number"
                      min={min}
                      max={max}
                      value={route[k]}
                      onChange={(e) => patch({ [k]: Number(e.target.value) })}
                    />
                  </label>
                ))}
              </div>
              <h3>Exponential backoff</h3>
              <p>
                {route.max_attempts > 1
                  ? Array.from(
                      { length: Math.min(7, route.max_attempts - 1) },
                      (_, i) => Math.min(43200, route.delay_s * 2 ** i) + "s",
                    ).join("  →  ")
                  : "No automatic retries"}
              </p>
              <small>
                2xx acknowledges a delivery. Connection failures, 408, 429 and
                5xx are retried within the attempt limit. Retry-After can extend
                the delay up to 12 hours. A first OAuth 401 clears the token for
                a retry. Receivers should deduplicate by Idempotency-Key.
              </small>
            </>
          )}
          <div className="wh-line wh-bottom">
            {h && (
              <button
                className="wh-danger"
                onClick={() =>
                  work(async () => {
                    if (
                      confirm(
                        "Retire " +
                          name +
                          " permanently? This name cannot be reused.",
                      )
                    ) {
                      await api({
                        op: "drop_hook",
                        name,
                        revision: rev,
                        confirm: true,
                      });
                      await reload("");
                    }
                  })
                }
              >
                Retire
              </button>
            )}
            <div className="spacer" />
            <small>{dirty ? "Unsaved changes" : "Saved"}</small>
            <button
              className="primary"
              disabled={!dirty || !table || !selected || scopeMismatch}
              onClick={save}
            >
              {h ? "Save changes" : "Create webhook"}
            </button>
          </div>
        </div>
        <div className="wh-card wh-preview">
          <div className="wh-line">
            <h3>Request preview</h3>
            <span
              className={
                "wh-chip " +
                ((fixture && !workspace.fixture) || !selected ? "warn" : "ok")
              }
            >
              {!selected
                ? "Blocked"
                : fixture
                  ? workspace.fixture
                    ? "Local receiver"
                    : "Sender offline"
                  : "Approved HTTPS"}
            </span>
          </div>
          <div className="wh-code">
            <strong>{route.method}</strong> {url}
            <div>Content-Type: application/json</div>
            {headers.map(([k, v], i) => (
              <div key={i}>
                {k}: {v}
              </div>
            ))}
            {route.auth !== "mtls" && (
              <div>
                {secrets}: <i>generated at dispatch</i>
              </div>
            )}
            {cert && <div>mTLS · {route.secret_ref}</div>}
            {batch && <div>X-PulseDB-Batch-Size: 1 (test)</div>}
            <div>
              Idempotency-Key:{" "}
              <i>
                {batch
                  ? preview
                    ? "batch-" + preview.result.delivery + "-0"
                    : "batch ID"
                  : preview?.result.delivery || "delivery ID"}
              </i>
            </div>
          </div>
          <details>
            <summary>Automatic headers</summary>
            <small>
              X-PulseDB-Timestamp, X-PulseDB-Event-Id, X-PulseDB-Webhook-Id,
              X-PulseDB-Delivery-Attempt and X-PulseDB-Test for test sends.
            </small>
          </details>
          <div className="wh-grid">
            <label>
              Sample event
              <select
                value={event}
                onChange={(e) => {
                  invalidate();
                  setEvent(e.target.value);
                }}
              >
                {events.map((e) => (
                  <option key={e}>{e}</option>
                ))}
              </select>
            </label>
            <label>
              Row key
              <input
                placeholder="First available"
                value={sampleId}
                onChange={(e) => {
                  invalidate();
                  setId(e.target.value);
                }}
              />
            </label>
          </div>
          {event === "UPDATE" && !route.binding && (
            <label>
              Previous row (optional JSON)
              <textarea
                value={previous}
                placeholder="Uses the same row if blank"
                onChange={(e) => {
                  invalidate();
                  setPrevious(e.target.value);
                }}
              />
            </label>
          )}
          <div className="wh-line">
            <button data-guide="payload" onClick={sample} disabled={!table || !event || !selected || scopeMismatch}>
              Preview payload
            </button>
            <button
              onClick={send}
              disabled={
                dirty ||
                !preview?.result.matches ||
                !preview?.result.available ||
                !h?.enabled
              }
            >
              Send test
            </button>
          </div>
          {preview ? (
            <>
              <div className="wh-line">
                <span
                  className={
                    "wh-chip " + (preview.result.matches ? "ok" : "warn")
                  }
                >
                  {preview.result.matches
                    ? "Matches filters"
                    : "Does not match"}
                </span>
                <small>Row {String(preview.result.key)}</small>
              </div>
              <pre className="wh-code">
                {JSON.stringify(preview.result.body, null, 2)}
              </pre>
            </>
          ) : (
            <p>
              Preview a real row locally. Save the hook and review a matching
              preview to enable a test send.
            </p>
          )}
          {fixture && !workspace.fixture && (
            <p>No receiver configured. Matching events stay queued.</p>
          )}
          {h && !c && (
            <p>
              Saving upgrades this legacy hook. Review the selected fields
              before saving.
            </p>
          )}
        </div>
      </fieldset>
    </div>
  );
}

export function Deliveries({ initial, api }: { initial: Data; api: Api }) {
  const [report, set] = useState(initial),
    [search, find] = useState(""),
    [status, filter] = useState(""),
    [offset, page] = useState(0);
  const [error, fail] = useState(""),
    [busy, start] = useState(false);
  async function load(next = 0, mode = status, replay?: Data) {
    start(true);
    fail("");
    try {
      if (replay)
        await api({
          op: "replay_hook",
          delivery: replay.id,
          replays: replay.replays || 0,
          confirm: true,
        });
      const data = await api({
        op: "delivery_history",
        offset: next,
        status: mode,
        search,
      });
      set(data);
      filter(mode);
      page(next);
    } catch (e) {
      fail(errorText(e));
    } finally {
      start(false);
    }
  }
  return (
    <fieldset className="wh wh-history" disabled={busy}>
      <div className="wh-line">
        <input
          aria-label="Find delivery"
          placeholder="Hook name or delivery ID"
          value={search}
          onChange={(e) => find(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") load();
          }}
        />
        <button onClick={() => load()}>Search</button>
      </div>
      <div className="wh-tabs">
        {["", "pending", "suspended", "delivered", "dead_letter"].map((s) => (
          <button
            aria-pressed={status === s}
            key={s}
            onClick={() => load(0, s)}
          >
            {s ? s.replace("_", " ") + " · " + (report.counts[s] || 0) : "All"}
          </button>
        ))}
      </div>
      {error && <p role="alert">{error}</p>}
      {!report.records.length && <p>No matching deliveries.</p>}
      {report.records.map((r: Data) => (
        <details className="wh-card" key={r.id}>
          <summary>
            <span
              className={
                "wh-chip " + (r.status === "delivered" ? "ok" : "warn")
              }
            >
              {r.status.replace("_", " ")}
            </span>{" "}
            {r.id} · {r.method} {r.url} {r.test ? "· Test" : ""}{" "}
            {r.code ? " · HTTP " + r.code : ""}
          </summary>
          <p>
            Revision {r.revision} · {r.operation || "INSERT"} · Order{" "}
            {r.order || "unordered"} · Queued {when(r.queued_at)} · Attempt{" "}
            {r.attempts} / {r.max_attempts} · Replays {r.replays || 0}
          </p>
          {r.binding && <p>Tenant {r.binding.tenant} · Service account {r.binding.principal}</p>}
          {r.batch && (
            <p>
              Batch {r.batch.id} · Event {r.batch.position + 1} of{" "}
              {r.batch.count}
            </p>
          )}
          {r.status === "suspended" && (
            <p>Check hook status, owner, credentials and destination policy.</p>
          )}
          {r.due > 0 && r.status === "pending" && (
            <p>Next attempt {when(r.due)}</p>
          )}
          {r.history?.map((t: Data, i: number) => (
            <div key={i} className="wh-code">
              {when(t.at)} · {t.kind} {t.code || ""} · {t.ms} ms · {t.bytes}
              {t.truncated ? "+" : ""} bytes
            </div>
          ))}
          {r.status === "dead_letter" && (
            <button
              onClick={() => {
                if (
                  confirm(
                    "Retry " +
                      r.id +
                      " against its original destination with the same idempotency key?",
                  )
                )
                  load(0, status, r);
              }}
            >
              Replay delivery
            </button>
          )}
        </details>
      ))}
      <div className="wh-line">
        <button disabled={offset === 0} onClick={() => load(offset - 50)}>
          Previous
        </button>
        <small>
          {report.total ? offset + 1 : 0}–{offset + report.records.length} of{" "}
          {report.total}
        </small>
        <button
          disabled={offset + 50 >= report.total}
          onClick={() => load(offset + 50)}
        >
          Next
        </button>
      </div>
    </fieldset>
  );
}

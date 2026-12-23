import React, { useEffect, useMemo, useRef, useState } from "react";
import { GitCompareArrows, Pin, RefreshCw, X } from "lucide-react";
import { Api, Row, Schema, validateOriginal } from "./schema";
import { sourceTable } from "./relations";

export type Baseline = {
  rows: Row[];
  at: string;
  query: Row;
  schema: Schema;
  table: string;
};
type Change = {
  kind: "Added" | "Removed" | "Changed";
  key: string;
  before?: Row;
  after?: Row;
  columns: string[];
};
function index(rows: Row[], schema: Schema) {
  const out = new Map<string, Row>();
  for (const row of rows) {
    validateOriginal(row, schema);
    const key = JSON.stringify(schema.pk.split(",").map((k) => row[k]));
    if (out.has(key)) throw Error("Duplicate primary key in the result.");
    out.set(key, row);
  }
  return out;
}
function snapshot(result: any, schema: Schema) {
  const rows = result?.rows ?? result;
  if (
    !Array.isArray(rows) ||
    result.next ||
    rows.length > 1000 ||
    new TextEncoder().encode(JSON.stringify(rows)).byteLength > 1048576
  )
    throw Error(
      "Compare requires a complete result in one page, up to 1,000 rows and 1 MiB. Narrow the SELECT or raise the page size.",
    );
  index(rows, schema);
  return rows as Row[];
}
export function pin(
  result: { query?: Row; value?: any; sql: string; at: string },
  table: string,
  schema: Schema,
) {
  if (
    !schema.pk ||
    sourceTable(result.sql) !== table ||
    result.query?.op !== "sql"
  )
    throw Error(
      "Select the primary key from a single qualified table to compare rows.",
    );
  return {
    rows: snapshot(result.value, schema),
    at: result.at,
    query: result.query,
    schema,
    table,
  };
}
function compare(base: Baseline, rows: Row[]) {
  const before = index(base.rows, base.schema),
    after = index(rows, base.schema);
  const changes: Change[] = [];
  for (const key of new Set([...before.keys(), ...after.keys()])) {
    const a = before.get(key),
      b = after.get(key);
    const columns = Array.from(
      new Set([...Object.keys(a ?? {}), ...Object.keys(b ?? {})]),
    ).filter((c) => JSON.stringify(a?.[c]) !== JSON.stringify(b?.[c]));
    if (columns.length)
      changes.push({
        kind: !a ? "Added" : !b ? "Removed" : "Changed",
        key,
        before: a,
        after: b,
        columns,
      });
  }
  return changes;
}
const format = (row: Row | undefined, k: string) =>
  !row || !Object.hasOwn(row, k) ? "—" : JSON.stringify(row[k]);
export function Watch({
  api,
  base,
  save,
  enabled,
}: {
  api: Api;
  base: Baseline;
  save: (n?: Baseline) => void;
  enabled: boolean;
}) {
  const [last, record] = useState<{ at: string; rows: Row[] }>();
  const [seconds, period] = useState(0),
    [tick, check] = useState(0),
    [error, warn] = useState(""),
    [busy, wait] = useState(false);
  const [hidden, hide] = useState(document.hidden);
  const [filter, search] = useState("");
  const latest = useRef(api);
  latest.current = api;
  useEffect(() => {
    const sync = () => hide(document.hidden);
    document.addEventListener("visibilitychange", sync);
    return () => document.removeEventListener("visibilitychange", sync);
  }, []);
  useEffect(() => {
    if (!enabled || hidden) return;
    let stopped = false,
      timer: number;
    const controller = new AbortController();
    async function read() {
      wait(true);
      try {
        const data = await latest.current(
          {
            ...base.query,
            statement_id: crypto.randomUUID(),
            statement_timeout_ms: 15000,
          },
          controller.signal,
        );
        if (stopped) return;
        const rows = snapshot(data, base.schema);
        record({ rows, at: new Date().toLocaleTimeString() });
        warn("");
      } catch (e) {
        if (!stopped) warn((e as Error).message);
        return;
      } finally {
        if (!stopped) wait(false);
      }
      if (seconds && !stopped) timer = window.setTimeout(read, seconds * 1000);
    }
    void read();
    return () => {
      stopped = true;
      controller.abort();
      clearTimeout(timer);
    };
  }, [base, tick, seconds, enabled, hidden]);
  const changes = useMemo(
    () => (last ? compare(base, last.rows) : []),
    [base, last],
  );
  const visible = changes.filter((c) =>
    [c.key, c.kind, ...c.columns]
      .join(" ")
      .toLowerCase()
      .includes(filter.toLowerCase()),
  );
  return (
    <div className="output compare">
      <div className="bar">
        <strong>
          <GitCompareArrows /> {base.table}
        </strong>
        <span>
          Baseline {base.at} · {base.rows.length}{" "}
          {base.rows.length === 1 ? "row" : "rows"}
        </span>
        <span>{busy ? "Checking…" : last ? "Checked " + last.at : ""}</span>
        <div className="spacer" />
        <select
          aria-label="Watch interval"
          value={seconds}
          onChange={(e) => period(+e.target.value)}
        >
          {[0, 3, 10, 30].map((n) => (
            <option key={n} value={n}>
              {n ? "Watch every " + n + " s" : "Manual"}
            </option>
          ))}
        </select>
        <button disabled={busy} onClick={() => check((t) => t + 1)}>
          <RefreshCw />
          Check now
        </button>
        <button
          disabled={!last || busy || !!error}
          onClick={() => {
            if (last) save({ ...base, ...last });
          }}
        >
          <Pin />
          Use latest
        </button>
        <button title="Remove baseline" className="icon" onClick={() => save()}>
          <X />
        </button>
      </div>
      <details>
        <summary>Original SELECT · matched by {base.schema.pk}</summary>
        <pre>{base.query.sql}</pre>
      </details>
      <p>
        Changes in this query result only. Filters, limits and transaction
        snapshots can affect which rows appear.
      </p>
      {error && <p role="alert">Comparison stopped. {error}</p>}
      {!error && last && (
        <>
          <div className="bar">
            {["Added", "Changed", "Removed"].map((k) => (
              <strong
                key={k}
                className={
                  k === "Added"
                    ? "mint"
                    : k === "Changed"
                      ? "gold"
                      : "delete-text"
                }
              >
                {changes.filter((c) => c.kind === k).length} {k.toLowerCase()}
              </strong>
            ))}
            <input
              aria-label="Filter changes"
              placeholder="Filter by key, change or column"
              value={filter}
              onChange={(e) => search(e.target.value)}
            />
          </div>
          {!visible.length ? (
            <p>
              {changes.length
                ? "No matching changes"
                : "No changes since the baseline"}
            </p>
          ) : (
            <table>
              <thead>
                <tr>
                  {["Change", base.schema.pk, "Field", "Before", "After"].map(
                    (k) => (
                      <th key={k}>{k}</th>
                    ),
                  )}
                </tr>
              </thead>
              <tbody>
                {visible.map((c) => (
                  <tr key={c.key}>
                    <td>{c.kind}</td>
                    <td>{c.key}</td>
                    <td colSpan={3}>
                      {c.columns.map((k) => (
                        <div className="delta" key={k}>
                          <code>{k}</code>
                          <span>{format(c.before, k)}</span>
                          <span>{format(c.after, k)}</span>
                        </div>
                      ))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
    </div>
  );
}

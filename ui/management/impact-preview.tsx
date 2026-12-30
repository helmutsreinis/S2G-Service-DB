import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, Eye, RefreshCw, ShieldCheck, X } from "lucide-react";
import type { Api } from "./schema";

type Field = {
  column: string;
  before: string | null;
  after: string | null;
  generated: boolean;
};
type Change = {
  table: string;
  key: string;
  pk: string;
  direct: boolean;
  effect: "Update" | "Delete" | "Set null" | "Unchanged";
  fields: Field[];
};
type Preview = {
  operation: "UPDATE" | "DELETE";
  table: string;
  matched: number;
  all: boolean;
  sequence: string;
  rows: Change[];
};

export function parseParams(text: string) {
  const values = JSON.parse(text);
  if (!values || typeof values !== "object" || Array.isArray(values))
    throw Error("Parameters must be a JSON object.");
  return values;
}

function cell(value: string | null) {
  if (value === null) return <i className="muted">Missing</i>;
  if (value === "null") return <i>NULL</i>;
  return value;
}

function RowChange({ row }: { row: Change }) {
  const removed = row.effect === "Delete";
  return (
    <div className="impact-row">
      <div className="impact-key">
        <b
          className={
            removed
              ? "delete-text"
              : row.effect === "Unchanged"
                ? "muted"
                : "gold"
          }
        >
          {row.effect}
        </b>
        <code>
          {row.pk} = {row.key}
        </code>
        <small>{row.direct ? "Direct" : "Related"}</small>
      </div>
      {row.fields.length > 0 && (
        <table>
          <thead>
            <tr>
              <th>Column</th>
              <th>Before</th>
              <th>After</th>
            </tr>
          </thead>
          <tbody>
            {row.fields.map((field) => (
              <tr key={field.column}>
                <td>{field.column}</td>
                <td>
                  <span>{cell(field.before)}</span>
                </td>
                <td className={removed ? "delete-text" : "mint"}>
                  <span>
                    {removed
                      ? "Deleted"
                      : field.generated
                        ? "Assigned on write"
                        : cell(field.after)}
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

export function ImpactPreview({
  sql,
  params,
  api,
  close,
}: {
  sql: string;
  params: string;
  api: Api;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const statement = useRef("");
  const [preview, show] = useState<Preview>();
  const [table, select] = useState("");
  const [filter, search] = useState("");
  const [error, warn] = useState("");
  const [pending, wait] = useState(true);

  async function check() {
    wait(true);
    warn("");
    show(undefined);
    search("");
    const id = crypto.randomUUID();
    statement.current = id;
    try {
      const result: Preview = await api({
        op: "sql_impact",
        sql,
        params: parseParams(params),
        statement_id: id,
        statement_timeout_ms: 30000,
      });
      if (statement.current !== id) return;
      if (
        !Array.isArray(result?.rows) ||
        !["UPDATE", "DELETE"].includes(result.operation)
      )
        throw Error("Update the PulseDB server to preview SQL impact.");
      select(result.table);
      show(result);
    } catch (e) {
      if (statement.current === id) warn((e as Error).message);
    } finally {
      if (statement.current === id) {
        statement.current = "";
        wait(false);
      }
    }
  }
  useEffect(() => {
    const box = dialog.current!;
    box.showModal();
    void check();
    return () => {
      const id = statement.current;
      statement.current = "";
      if (id) void api({ op: "cancel", statement_id: id }).catch(() => {});
      box.close();
    };
  }, []);
  const rows = preview?.rows ?? [];
  const groups = new Map<string, number>();
  for (const row of rows)
    groups.set(row.table, (groups.get(row.table) ?? 0) + 1);
  const removed = rows.filter((r) => r.effect === "Delete").length;
  const updated = rows.filter(
    (r) => r.effect === "Update" || r.effect === "Set null",
  ).length;
  const shown = rows.filter(
    (r) =>
      r.table === table &&
      (!filter ||
        [
          r.key,
          r.effect,
          ...r.fields.flatMap((f) => [f.column, f.before, f.after]),
        ].some((v) => v?.toLowerCase().includes(filter.toLowerCase()))),
  );

  return (
    <dialog
      ref={dialog}
      className="cascade sql-impact"
      aria-label="SQL impact preview"
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
    >
      <div className="cascade-title">
        <Eye />
        <h2>SQL impact preview</h2>
        <span>
          <ShieldCheck />
          Read-only
        </span>
        <div className="spacer" />
        <button
          className="quiet"
          disabled={pending}
          onClick={() => void check()}
        >
          <RefreshCw />
          Recheck
        </button>
        <button className="icon" title="Close impact preview" onClick={close}>
          <X />
        </button>
      </div>
      <pre className="impact-sql">{sql}</pre>
      {pending && (
        <p role="status">Checking affected records and constraints…</p>
      )}
      {error && <p role="alert">Preview unavailable. {error}</p>}
      {preview && (
        <>
          {preview.all && (
            <p className="impact-warning">
              <AlertTriangle />
              ALL targets every accessible row, subject to any LIMIT.
            </p>
          )}
          <div className="impact-summary">
            <span>
              {preview.operation} · {preview.table}
              <strong>{preview.matched} matched</strong>
            </span>
            <span>
              Delete
              <strong className={removed ? "delete-text" : "muted"}>
                {removed}
              </strong>
            </span>
            <span>
              Update<strong>{updated}</strong>
            </span>
            <span>
              Related rows
              <strong>{rows.filter((r) => !r.direct).length}</strong>
            </span>
          </div>
          {rows.length ? (
            <div className="impact-body">
              <div className="impact-tables">
                {Array.from(groups)
                  .sort(([a], [b]) =>
                    a === preview.table
                      ? -1
                      : b === preview.table
                        ? 1
                        : a.localeCompare(b),
                  )
                  .map(([name, n]) => (
                    <button
                      key={name}
                      aria-pressed={name === table}
                      onClick={() => {
                        select(name);
                        search("");
                      }}
                    >
                      {name}
                      <b>{n}</b>
                    </button>
                  ))}
              </div>
              <div className="impact-data">
                <div className="bar">
                  <strong>{table}</strong>
                  <div className="spacer" />
                  <input
                    type="search"
                    aria-label="Filter impact rows"
                    placeholder="Filter keys or values"
                    value={filter}
                    onChange={(e) => search(e.target.value)}
                  />
                </div>
                <div className="impact-scroll" key={table}>
                  {shown.map((r) => (
                    <RowChange key={r.key} row={r} />
                  ))}
                  {!shown.length && <p>No rows match the filter.</p>}
                </div>
              </div>
            </div>
          ) : (
            <p role="status">No rows matched this statement.</p>
          )}
        </>
      )}
      <div className="approval-line">
        <span>
          {preview && "Snapshot " + preview.sequence + " · "}No changes applied.
          Running SQL later uses the data available then.
        </span>
        <button onClick={close}>
          {pending ? "Cancel preview" : "Back to editor"}
        </button>
      </div>
    </dialog>
  );
}

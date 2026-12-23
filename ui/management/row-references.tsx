import React, { useEffect, useRef, useState } from "react";
import {
  ArrowUpRight,
  RefreshCw,
  Search,
  Table2,
  X,
  GitFork,
} from "lucide-react";
import { visibleEdges } from "./table-relations";
import type { Context, Relations } from "./relations";
import type { Schema, Row } from "./schema";

type Key = Schema["foreign"][number];
type Match = {
  table: string;
  keys: Key[];
  count?: number;
  error?: string;
  query?: { sql: string; params: string };
};

function predicate(table: string, keys: Key[], root: Row) {
  if (!/^\w+\.\w+$/.test(table)) throw Error("Invalid table name");
  const params: Row = {};
  const clauses: string[] = [];
  for (const key of keys) {
    const fields = key.col.split(","),
      targets = key.target.split(",");
    if (
      fields.length !== targets.length ||
      fields.some((f) => !/^\w+$/.test(f))
    )
      throw Error("Invalid foreign key");
    const values = targets.map((t) =>
      Object.hasOwn(root, t) ? root[t] : undefined,
    );
    if (values.includes(null)) continue;
    const terms = fields.map((field, i) => {
      const v = values[i];
      if (typeof v !== "string" && !Number.isSafeInteger(v))
        throw Error(
          "Referenced key unavailable or outside the exact numeric range",
        );
      const name = "ref" + Object.keys(params).length;
      params[name] = v;
      return field + " = @" + name;
    });
    clauses.push(terms.join(" AND "));
  }
  // One predicate per table prevents double counting overlapping references.
  const where =
    clauses.length > 1
      ? clauses.map((c) => "(" + c + ")").join(" OR ")
      : clauses[0];
  return where
    ? { suffix: "\nFROM " + table + "\nWHERE " + where + ";", params }
    : undefined;
}

export function RowReferences({
  relations,
  context,
  close,
}: {
  relations: Relations;
  context: Context;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [revision, reload] = useState(0),
    [filter, search] = useState(""),
    [progress, report] = useState("Reading visible tables…"),
    [error, warn] = useState("");
  const [items, setItems] = useState<Match[]>([]);
  const { table, api, schema } = relations;
  const pk = schema.pk.split(",");
  const values = pk.map((k) => context.row[k]);
  const id = values.length === 1 ? values[0] : values;
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  useEffect(() => {
    const controller = new AbortController(),
      { signal } = controller;
    warn("");
    setItems([]);
    report("Reading visible tables…");
    (async () => {
      const edges = await visibleEdges(api, table, signal, report);
      signal.throwIfAborted();
      const groups = new Map<string, Key[]>();
      for (const edge of edges) {
        if (edge.parent !== table) continue;
        if (!groups.has(edge.child)) groups.set(edge.child, []);
        groups.get(edge.child)!.push(edge);
      }
      // Resolve alternate unique keys even if the grid projects only the PK.
      const root = await api({ op: "get", table, id }, signal);
      signal.throwIfAborted();
      if (!root)
        throw Error(
          "The selected record is no longer visible. Refresh the result grid.",
        );
      const list: Match[] = Array.from(groups, ([table, keys]) => ({
        table,
        keys,
      }));
      setItems([...list]);
      for (const [i, item] of list.entries()) {
        signal.throwIfAborted();
        report(
          "Counting " + item.table + " · " + (i + 1) + " of " + list.length,
        );
        try {
          const q = predicate(item.table, item.keys, root);
          if (!q) list[i] = { ...item, count: 0 };
          else {
            const rows = await api(
              {
                op: "sql",
                sql: "SELECT COUNT(*) AS n" + q.suffix,
                params: q.params,
              },
              signal,
            );
            const count = rows[0]?.n;
            if (!Number.isSafeInteger(count) || count < 0)
              throw Error("Count unavailable");
            list[i] = {
              ...item,
              count,
              query: {
                sql: "SELECT *" + q.suffix,
                params: JSON.stringify(q.params),
              },
            };
          }
        } catch (e) {
          list[i] = { ...item, error: (e as Error).message };
        }
        signal.throwIfAborted();
        setItems([...list]);
      }
      report("");
    })().catch((e) => {
      if (!signal.aborted) {
        warn(e.message);
        report("");
      }
    });
    return () => controller.abort();
  }, [context, table, revision]);
  const matches = items.filter((m) =>
    [m.table, ...m.keys.flatMap((k) => [k.col, k.target, k.name])]
      .join(" ")
      .toLowerCase()
      .includes(filter.trim().toLowerCase()),
  );
  return (
    <dialog
      ref={dialog}
      onCancel={close}
      className="visual-dialog table-relations row-references"
      aria-label="Referencing rows"
    >
      <div className="relation-head">
        <GitFork />
        Referencing rows
        <div className="spacer" />
        <button
          className="icon"
          title="Refresh counts"
          disabled={!!progress}
          onClick={() => reload((v) => v + 1)}
        >
          <RefreshCw />
        </button>
        <button className="icon" title="Close referencing rows" onClick={close}>
          <X />
        </button>
      </div>
      <div className="relation-root">
        <Table2 />
        <h2>{table}</h2>
        <code>
          {pk.map((k, i) => k + " = " + JSON.stringify(values[i])).join(" · ")}
        </code>
      </div>
      <div className="searchbox">
        <Search />
        <input
          aria-label="Filter referencing tables"
          placeholder="Filter by table, column or constraint"
          value={filter}
          onChange={(e) => search(e.target.value)}
        />
      </div>
      {error ? (
        <p role="alert">{error}</p>
      ) : (
        <>
          <small role="status">
            {progress ||
              [
                items.length +
                  " referencing " +
                  (items.length === 1 ? "table" : "tables"),
                items.filter((m) => m.count).length + " with matches",
                items.some((m) => m.error) ? "Some counts unavailable" : "",
              ]
                .filter(Boolean)
                .join(" · ")}
          </small>
          <div className="row-ref-list">
            {!progress && !matches.length && (
              <div className="relation-empty">
                {items.length
                  ? "No matching tables"
                  : "No visible foreign keys reference this table."}
              </div>
            )}
            {matches.map(({ table, keys, count, error, query }) => (
              <div key={table} className="relation-card">
                <div className="relation-title">
                  <Table2 />
                  <strong>{table}</strong>
                  <div className="spacer" />
                  <b>
                    {count === undefined
                      ? error
                        ? "Unavailable"
                        : "…"
                      : count.toLocaleString() +
                        " " +
                        (count === 1 ? "row" : "rows")}
                  </b>
                  <button
                    disabled={!count || !query || relations.busy}
                    aria-label={"Open filtered " + table}
                    onClick={() => {
                      if (query) {
                        close();
                        relations.follow(table, query.sql, query.params);
                      }
                    }}
                  >
                    Open filtered <ArrowUpRight />
                  </button>
                </div>
                {keys.map((k, i) => (
                  <code key={i}>
                    {k.col
                      .split(",")
                      .map((c, j) => c + " → " + k.target.split(",")[j])
                      .join(" · ")}{" "}
                    {k.name && <small> · {k.name}</small>}
                  </code>
                ))}
                {error && <small role="alert">{error}</small>}
              </div>
            ))}
          </div>
        </>
      )}
      <small>
        Direct foreign keys visible to your account. Counts are read separately
        and can change before you open a table.
      </small>
    </dialog>
  );
}

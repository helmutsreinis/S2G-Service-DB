import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Braces,
  ChevronRight,
  CircleCheck,
  Columns3,
  Download,
  Eye,
  FileCode2,
  FolderOpen,
  History,
  KeyRound,
  Link2,
  ListTree,
  Maximize2,
  Minimize2,
  PanelRight,
  Play,
  Plus,
  RefreshCw,
  Search,
  SlidersHorizontal,
  Square,
  SquareTerminal,
  Table2,
  Terminal,
  X,
} from "lucide-react";
import { Editor, EditorHandle, download } from "./editor";
import { Paged, VirtualGrid, ExportTable } from "./results";
import { Splitter } from "./shell";
import { Schema, OpenQuery } from "./schema";
import { GridConfig } from "./grid-edit";
import { Plan } from "./plan";
import { ImpactPreview, parseParams } from "./impact-preview";
import type { ViewAction } from "./save-view";
import { TableProperties } from "lucide-react";
import { Relations, sourceTable } from "./relations";
import { Baseline, Watch, pin } from "./watch";
import { GitCompareArrows } from "lucide-react";
import { ArrowLeft } from "lucide-react";
type Data = Record<string, any>;
// Only direct, unaliased full rows have an unambiguous write target.
function editableTable(text: string) {
  return /^select\s+\*\s+from\s+([a-z0-9_]+\.[a-z0-9_]+)(?:\s+limit\s+\d+)?\s*;?$/i
    .exec(text.trim())?.[1]
    .toLowerCase();
}
const tableSql = (name: string) => "SELECT *\nFROM " + name + "\nLIMIT 10000;";
type Execution = {
  sql: string;
  id: string;
  ms: number;
  value?: any;
  query?: Data;
  error?: string;
  at: string;
};
type Tab = {
  id: number;
  name: string;
  table: string;
  sql: string;
  params: string;
  saved: string;
  schema?: Schema;
  result?: Execution;
  catalog?: boolean;
  origin?: number;
  baseline?: Baseline;
};
type Props = {
  tables: string[];
  views: string[];
  viewAction: ViewAction;
  visible: boolean;
  locked: boolean;
  lock: (v: boolean) => void;
  api: (q: Data, signal?: AbortSignal) => Promise<any>;
  token: string;
  busy: boolean;
  work: (f: () => Promise<void>) => void;
  refresh: () => Promise<void>;
  select: (t: string) => void;
  cursor: (s: string) => void;
};
export type StudioHandle = {
  unsaved: () => number;
  browse: (name: string) => void;
  prepare: OpenQuery;
};
const catalog: Tab = {
  id: 1,
  name: "Catalog.sql",
  sql: "SHOW TABLES;",
  params: "{}",
  table: "",
  saved: "SHOW TABLES;",
  catalog: true,
};
const empty: string[] = [];
function Inspector({
  table,
  schema,
  generate,
  browse,
  close,
  token,
  busy,
}: {
  table: string;
  schema: Schema;
  generate: (s: string, p: string) => void;
  browse: (s: string) => void;
  close: () => void;
  token: string;
  busy: boolean;
}) {
  const columns = Object.keys(schema.fields),
    primary = schema.pk.split(",").filter(Boolean);
  const mutable = columns.filter((k) => !primary.includes(k));
  function template(action: string) {
    const where = "\nWHERE " + primary.map((k) => k + " = @" + k).join(" AND ");
    const text =
      action === "INSERT"
        ? "INSERT INTO " +
          table +
          "\n  (" +
          columns.join(", ") +
          ")\nVALUES\n  (" +
          columns.map((k) => "@" + k).join(", ") +
          ");"
        : action === "UPDATE"
          ? "UPDATE " +
            table +
            "\nSET " +
            mutable.map((k) => k + " = @" + k).join(",\n    ") +
            where +
            ";"
          : action === "DELETE"
            ? "DELETE FROM " + table + where + ";"
            : "SELECT " +
              columns.join(",\n       ") +
              "\nFROM " +
              table +
              "\nLIMIT 100;";
    const keys =
      action === "SELECT" ? [] : action === "DELETE" ? primary : columns;
    generate(
      text,
      JSON.stringify(Object.fromEntries(keys.map((k) => [k, null]))),
    );
  }
  return (
    <div className="inspector">
      <div className="nav-head">
        <Columns3 />
        Object Inspector
        <div className="spacer" />
        <button className="icon" title="Close inspector" onClick={close}>
          <X />
        </button>
      </div>
      <div className="inspect-body">
        <h3>
          <Table2 />
          {table}
        </h3>
        <h4>
          Columns <span>{columns.length}</span>
        </h4>
        {columns.map((k) => {
          const size = schema.sizes[k],
            pk = primary.includes(k),
            fk = schema.foreign.find((f) => f.col === k);
          return (
            <div key={k} className="field">
              {pk ? (
                <KeyRound className="gold" />
              ) : fk ? (
                <Link2 className="mint" />
              ) : (
                <Columns3 />
              )}
              <span>
                {k}
                <small>
                  {[
                    pk ? "Primary key" : "",
                    schema.required.includes(k) ? "Not null" : "",
                    schema.unique.includes(k) ? "Unique" : "",
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                </small>
              </span>
              <code>
                {schema.fields[k]}
                {size
                  ? "(" + size[0] + (size[1] ? "," + size[1] : "") + ")"
                  : ""}
              </code>
            </div>
          );
        })}
        <h4>
          Foreign keys <span>{schema.foreign.length}</span>
        </h4>
        {schema.foreign.map((f) => (
          <button
            key={f.col + f.parent}
            className="relation"
            onClick={() => browse(f.parent)}
            disabled={busy}
          >
            {f.col} → {f.parent}.{f.target}
            <small>On delete · {f.action}</small>
          </button>
        ))}
        <h4>Generate SQL</h4>
        <div className="templates">
          {["SELECT", "INSERT", "UPDATE", "DELETE"].map((action) => (
            <button
              key={action}
              disabled={
                busy ||
                (action === "DELETE" && !primary.length) ||
                (action === "UPDATE" && (!primary.length || !mutable.length))
              }
              onClick={() => template(action)}
            >
              {action}
            </button>
          ))}
        </div>
        <details>
          <summary>Schema and relationships</summary>
          <pre>{JSON.stringify(schema, null, 2)}</pre>
        </details>
      </div>
      <div className="export">
        <ExportTable key={table} token={token} table={table} busy={busy} />
      </div>
    </div>
  );
}

function catalogRows(names: string[]) {
  return names.map((name) => ({
    database: name.split(".")[0],
    table: name.split(".")[1],
    qualified_name: name,
  }));
}
function Results({
  grid,
  relations,
  locked,
  analyze,
  result,
  catalog,
  tables,
  browse,
  api,
  busy,
}: {
  result?: Execution;
  grid?: GridConfig;
  relations?: Relations;
  locked: boolean;
  analyze: () => void;
  catalog?: boolean;
  tables: string[];
  browse: (s: string) => void;
  api: Props["api"];
  busy: boolean;
}) {
  const records = useMemo(
    () => (catalog ? catalogRows(tables) : []),
    [tables, catalog],
  );
  if (catalog)
    return records.length ? (
      <VirtualGrid studio rows={records} browse={browse} />
    ) : (
      <p className="empty">
        No visible tables. Use the editor to create a database and table.
      </p>
    );
  if (!result)
    return (
      <p className="empty">
        <SquareTerminal /> Run SQL to see results here. <kbd>Ctrl + Enter</kbd>
      </p>
    );
  if (result.error) return <p role="alert">{result.error}</p>;
  const { value, query } = result;
  if (
    /^explain\s+(analyze\s+)?select\b/i.test(result.sql.trim()) &&
    value &&
    typeof value === "object" &&
    !Array.isArray(value)
  )
    return <Plan value={value} analyze={analyze} busy={busy} />;
  if (query && value?.budget && Array.isArray(value.rows))
    return (
      <Paged
        sql={result.sql}
        relations={relations}
        grid={grid}
        locked={locked}
        studio
        first={value}
        query={query}
        api={api}
        busy={busy}
      />
    );
  if (
    Array.isArray(value) &&
    value.every((v) => typeof v === "string") &&
    /^show\s+tables\b/i.test(result.sql)
  )
    return value.length ? (
      <VirtualGrid
        studio
        rows={catalogRows(value)}
        browse={browse}
        sql={result.sql}
      />
    ) : (
      <p className="empty">No visible tables</p>
    );
  const rows = Array.isArray(value) ? value : [value];
  if (!rows.length && !grid) return <p className="empty">No rows returned</p>;
  if (
    !rows.every((x) => x && typeof x === "object") ||
    /^explain\b/i.test(result.sql)
  )
    return <pre className="raw">{JSON.stringify(value, null, 2)}</pre>;
  return (
    <VirtualGrid
      grid={grid}
      relations={relations}
      studio
      rows={rows}
      sql={result.sql}
    />
  );
}

export const Workbench = React.forwardRef<StudioHandle, Props>(
  function Workbench(
    {
      api,
      token,
      busy: loading,
      work,
      refresh,
      tables,
      views,
      viewAction,
      visible,
      select,
      cursor,
      locked,
      lock,
    },
    ref,
  ) {
    const busy = loading || locked;
    const sources = useMemo(() => [...tables, ...views], [tables, views]);
    const [tabs, update] = useState<Tab[]>([catalog]),
      [active, activate] = useState(1);
    const tab = tabs.find((t) => t.id === active)!;
    const next = useRef(2),
      editors = useRef(new Map<number, EditorHandle>()),
      file = useRef<HTMLInputElement>(null);
    const [findHistory, filterHistory] = useState(""),
      [scope, chooseScope] = useState("All statements");
    const [history, remember] = useState<Execution[]>([]),
      [panel, setPanel] = useState("Results");
    const matches = history.filter(
      (h) =>
        (scope !== "Failed only" || h.error) &&
        h.sql.toLowerCase().includes(findHistory.trim().toLowerCase()),
    );
    if (scope === "Slowest first") matches.sort((a, b) => b.ms - a.ms);
    const [params, showParams] = useState(false),
      [inspect, showInspector] = useState(true);
    const [size, resize] = useState(250),
      [budget, limit] = useState(1024);
    const [running, statement] = useState(""),
      [status, info] = useState("");
    const [preview, showPreview] = useState<{ sql: string; params: string }>();
    const [height, setHeight] = useState(
        Math.min(300, Math.round(innerHeight * 0.3)),
      ),
      [expanded, expand] = useState(false);
    const fields = useMemo(
      () => (tab.schema ? Object.keys(tab.schema.fields) : empty),
      [tab.schema],
    );
    function patch(id: number, values: Partial<Tab>) {
      update((prev) =>
        prev.map((t) => (t.id === id ? { ...t, ...values } : t)),
      );
    }
    function switchTab(t: Tab) {
      activate(t.id);
      select(t.table);
      showParams(t.params !== "{}");
      setPanel("Results");
      expand(false);
      info("");
    }
    function create(
      text = "",
      params = "{}",
      name = "",
      table = "",
      origin?: number,
    ) {
      const id = next.current++;
      const t = {
        id,
        name: name || "Query " + id + ".sql",
        origin,
        table,
        sql: text,
        saved: text,
        params,
      };
      update((prev) => [...prev, t]);
      switchTab(t);
      return t;
    }
    function close(t: Tab) {
      if (
        t.sql !== t.saved &&
        !confirm("Discard unsaved changes in " + t.name + "?")
      )
        return;
      const remaining = tabs.filter((x) => x !== t);
      update(remaining);
      if (t.id === active) {
        if (remaining.length)
          switchTab(
            remaining.find((x) => x.id === t.origin) ?? remaining.at(-1)!,
          );
        else create();
      }
    }
    useEffect(() => {
      document
        .querySelector(".scripts .current")
        ?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }, [active, visible]);
    useEffect(() => {
      function shortcut(e: KeyboardEvent) {
        if (visible && e.altKey && e.key.toLowerCase() === "n" && !busy && !preview && !document.querySelector("dialog[open]")) {
          e.preventDefault();
          create();
        }
      }
      window.addEventListener("keydown", shortcut);
      return () => window.removeEventListener("keydown", shortcut);
    });
    function browse(name: string) {
      if (busy) return;
      const existing = tabs.find(
        (t) =>
          t.table === name &&
          (!views.includes(name) || t.sql === tableSql(name)) &&
          t.result &&
          editableTable(t.result.sql) === name &&
          !t.result.error,
      );
      showInspector(!views.includes(name));
      if (existing) {
        switchTab(existing);
        if (views.includes(name)) run(existing, existing.result!.sql);
        return;
      }
      const q = tableSql(name);
      const t = create(q, "{}", name, name);
      run(t, q);
    }
    React.useImperativeHandle(ref, () => ({
      unsaved: () => tabs.filter((t) => t.saved !== t.sql).length,
      browse,
      prepare: (s, p, execute = false) => {
        const t = create(s, p);
        if (execute) run(t, s);
      },
    }));
    function run(t: Tab, text: string) {
      if (loading || !text.trim()) return;
      work(async () => {
        const id = crypto.randomUUID(),
          at = new Date().toLocaleTimeString();
        setPanel("Results");
        statement(id);
        info("");
        patch(t.id, { result: undefined, catalog: false });
        const start = performance.now();
        let result: Execution;
        try {
          const values = parseParams(t.params);
          const query = {
            op: "sql",
            sql: text.trim(),
            params: values,
            page: { size },
            result_bytes: budget * 1024,
          };
          const value = await api({ ...query, statement_id: id });
          result = {
            id,
            sql: text,
            at,
            ms: performance.now() - start,
            value,
            query,
          };
        } catch (e) {
          result = {
            id,
            sql: text,
            at,
            ms: performance.now() - start,
            error: (e as Error).message,
          };
        } finally {
          statement("");
          info("");
        }
        patch(t.id, { result });
        const { sql, ms, error } = result;
        remember((prev) => [{ sql, ms, id, at, error }, ...prev].slice(0, 100));
        if (!error) await refresh();
        const table = (!error && sourceTable(text)) || t.table;
        if (table) {
          const schema = views.includes(table) ? undefined : await api({ op: "describe", table }).catch(
            () => undefined,
          );
          patch(t.id, {
            schema,
            table,
            ...(t.name === t.table ? { name: table } : {}),
          });
          select(table);
        }
      });
    }
    function selectedSql() {
      return editors.current.get(tab.id)?.selection().trim() || tab.sql;
    }
    function execute(explain = false) {
      if (busy) return;
      const text = selectedSql();
      run(tab, explain ? "EXPLAIN " + text : text);
    }
    async function cancel() {
      info("Requesting cancellation…");
      try {
        const reply = await api({ op: "cancel", statement_id: running });
        info(reply.cancelled ? "Cancelling…" : "Waiting for statement outcome");
      } catch (e) {
        info((e as Error).message);
      }
    }
    const result = tab.result;
    const origin = tabs.find((t) => t.id === tab.origin);
    function relations(t: Tab): Relations | undefined {
      if (!t.schema || !t.result || sourceTable(t.result.sql) !== t.table)
        return;
      return {
        api,
        table: t.table,
        reload: () =>
          run(
            { ...t, params: JSON.stringify(t.result?.query?.params ?? {}) },
            t.result!.sql,
          ),
        schema: t.schema,
        tables,
        busy,
        follow: (parent, sql, params) => {
          if (busy || t.id !== active) return;
          const linked = create(
            sql,
            params,
            parent + " · reference",
            parent,
            t.id,
          );
          showInspector(true);
          run(linked, sql);
        },
      };
    }
    function gridFor(t: Tab): GridConfig | undefined {
      const result = t.result;
      return t.schema?.pk &&
        t.table &&
        result &&
        editableTable(result.sql) === t.table
        ? {
            table: t.table,
            schema: t.schema,
            api,
            busy: loading,
            lock,
            reload: () => run({ ...t, params: "{}" }, result.sql),
          }
        : undefined;
    }
    const total = tab.catalog
      ? tables.length
      : (result?.value?.rows?.length ??
        (Array.isArray(result?.value) ? result.value.length : undefined));
    const summary =
      (typeof total === "number"
        ? total + (total === 1 ? " row" : " rows") + " · "
        : "") +
      (tab.catalog ? "catalog" : result ? result.ms.toFixed(1) + " ms" : "");

    return (
      <div hidden={!visible} className="workbench">
        {preview && <ImpactPreview api={api} {...preview} close={() => showPreview(undefined)} />}
        <div className="scripts">
          {tabs.map((t) => (
            <div key={t.id} className={t.id === active ? "current" : ""}>
              <button
                disabled={busy}
                aria-label={t.name}
                title={t.name}
                onClick={() => switchTab(t)}
              >
                {t.table ? <Table2 /> : <FileCode2 />}
                {t.name}
                {t.saved !== t.sql && (
                  <i className="dirty" title="Unsaved changes" />
                )}
              </button>
              <button
                className="icon"
                title={"Close " + t.name}
                disabled={busy}
                onClick={() => close(t)}
              >
                <X />
              </button>
            </div>
          ))}
          <button
            className="icon"
            disabled={busy}
            title="New SQL tab (Alt+N)"
            onClick={() => create()}
          >
            <Plus />
          </button>
        </div>
        <div className="bench-body">
          <div className="center">
            <div className="toolbar">
              {origin && (
                <button
                  className="quiet"
                  title={"Back to " + origin.name}
                  aria-label={"Back to " + origin.name}
                  disabled={busy}
                  onClick={() => switchTab(origin)}
                >
                  <ArrowLeft />
                  Back
                </button>
              )}
              {running ? (
                <button
                  className="stop"
                  onClick={cancel}
                  disabled={!!status && status.includes("…")}
                  title="Cancelling discards the current transaction"
                >
                  <Square fill="currentColor" />
                  Cancel statement
                </button>
              ) : (
                <button
                  className="primary"
                  disabled={busy || !tab.sql.trim()}
                  onClick={() => execute()}
                  title="Run selection or whole editor (Ctrl+Enter)"
                >
                  <Play fill="currentColor" />
                  Run SQL<kbd>Ctrl ↵</kbd>
                </button>
              )}
              <button
                className="quiet"
                disabled={busy || !tab.sql.trim()}
                onClick={() => execute(true)}
                data-guide="explain"
              >
                <ListTree />
                Explain
              </button>
              <button
                className="quiet"
                disabled={busy || !tab.sql.trim()}
                data-guide="impact"
                title="Preview an UPDATE or DELETE from the selection or whole editor without committing"
                onClick={() => showPreview({ sql: selectedSql().trim(), params: tab.params })}
              >
                <Eye />
                Preview impact
              </button>
              <button
                className="quiet"
                data-guide="save-editor-view"
                title={viewAction.unavailable || "Save the selected SELECT or the whole editor as a live view"}
                disabled={!!viewAction.unavailable || !tab.sql.trim()}
                onClick={() => viewAction.open({ sql: selectedSql().trim(), params: tab.params })}
              >
                <TableProperties />
                Save as View
              </button>
              <div className="divider" />
              <button
                className="icon"
                title="Open SQL file"
                disabled={busy}
                onClick={() => file.current?.click()}
              >
                <FolderOpen />
              </button>
              <input
                type="file"
                accept=".sql,.txt"
                hidden
                ref={file}
                onChange={async (e) => {
                  const input = e.target,
                    f = input.files?.[0];
                  input.value = "";
                  if (!f) return;
                  if (f.size > 1048576) {
                    alert("SQL files must be 1 MiB or smaller.");
                    return;
                  }
                  try {
                    create(await f.text(), "{}", f.name);
                  } catch {
                    alert("Could not read SQL file.");
                  }
                }}
              />
              <button
                className="icon"
                title="Save SQL file"
                onClick={() => {
                  download(
                    tab.sql,
                    tab.name + (/\.sql$/i.test(tab.name) ? "" : ".sql"),
                    "text/plain",
                  );
                  patch(tab.id, { saved: tab.sql });
                }}
              >
                <Download />
              </button>
              <button
                className="icon"
                title="Find and replace"
                onClick={() => editors.current.get(tab.id)?.find()}
              >
                <Search />
              </button>
              <button
                className="icon"
                title="Refresh navigator and metadata"
                aria-label="Refresh"
                disabled={busy}
                onClick={() =>
                  work(async () => {
                    await refresh();
                    if (tab.table && !views.includes(tab.table))
                      patch(tab.id, {
                        schema: await api({ op: "describe", table: tab.table }),
                      });
                  })
                }
              >
                <RefreshCw />
              </button>
              <div className="spacer" />
              <button
                className="quiet"
                aria-pressed={params}
                data-guide="parameters"
                onClick={() => showParams(!params)}
              >
                <Braces />
                Parameters
              </button>
              <label>
                Rows per page
                <select
                  value={size}
                  onChange={(e) => resize(Number(e.target.value))}
                >
                  {[25, 100, 250, 500, 1000].map((n) => (
                    <option key={n}>{n}</option>
                  ))}
                </select>
              </label>
              <label title="Result budget">
                <SlidersHorizontal />
                <select
                  aria-label="Result budget"
                  value={budget}
                  onChange={(e) => limit(Number(e.target.value))}
                >
                  {[64, 256, 1024, 4096, 16384].map((n) => (
                    <option key={n} value={n}>
                      {n < 1024 ? n + " KiB" : n / 1024 + " MiB"}
                    </option>
                  ))}
                </select>
              </label>
              {tab.schema && (
                <button
                  className="icon"
                  aria-pressed={inspect}
                  title="Toggle object inspector"
                  onClick={() => showInspector(!inspect)}
                >
                  <PanelRight />
                </button>
              )}
            </div>
            {params && (
              <label className="bind">
                JSON parameters
                <input
                  aria-label="Parameters"
                  value={tab.params}
                  onChange={(e) => patch(tab.id, { params: e.target.value })}
                />
              </label>
            )}
            {running && (
              <div role="status" className="notice">
                {status || "Cancelling discards the current transaction."}
              </div>
            )}
            <div
              className="editor-area"
              style={{ height: expanded ? 0 : height }}
            >
              {tabs.map((t) => (
                <Editor
                  key={t.id}
                  ref={(editor) => {
                    if (editor) editors.current.set(t.id, editor);
                    else editors.current.delete(t.id);
                  }}
                  initial={t.sql}
                  active={visible && t.id === active}
                  fields={t.id === active ? fields : empty}
                  table={t.table}
                  tables={sources}
                  change={(sql) => patch(t.id, { sql })}
                  run={() => execute()}
                  cursor={cursor}
                />
              ))}
            </div>
            {!expanded && (
              <Splitter
                value={height}
                min={80}
                max={Math.max(120, innerHeight - 335)}
                change={setHeight}
              />
            )}
            <div className="out-tabs">
              {views.includes(tab.table) && <span className="view-readonly" title={tab.table}>Read-only view</span>}
              {[
                ["Results", Table2],
                ["Messages", Terminal],
                ["History", History],
              ].map(([name, Icon]) => (
                <button
                  key={String(name)}
                  data-guide={String(name)}
                  className={panel === name ? "active" : ""}
                  disabled={locked}
                  onClick={() => setPanel(String(name))}
                >
                  <Icon />
                  {String(name)}
                </button>
              ))}
              {(tab.baseline ||
                (result &&
                  !result.error &&
                  tab.schema?.pk &&
                  sourceTable(result.sql) === tab.table)) && (
                <button
                  disabled={busy}
                  className={panel === "Compare" ? "active" : ""}
                  title="Pin this result and compare it with a new run of the same SELECT"
                  onClick={() => {
                    try {
                      if (!tab.baseline)
                        patch(tab.id, {
                          baseline: pin(result!, tab.table, tab.schema!),
                        });
                      setPanel("Compare");
                    } catch (e) {
                      alert((e as Error).message);
                    }
                  }}
                >
                  <GitCompareArrows />
                  Compare
                </button>
              )}
              <div className="spacer" />
              {summary && (
                <span className="summary">
                  {result?.error ? <X /> : <CircleCheck />}
                  {summary}
                </span>
              )}
              <button
                className="icon"
                title={expanded ? "Restore editor" : "Maximize results"}
                onClick={() => expand(!expanded)}
              >
                {expanded ? <Minimize2 /> : <Maximize2 />}
              </button>
            </div>
            {/* Preserve the source page, filter and scroll position across key lookups. */}
            {tabs
              .filter(
                (t) =>
                  t.id === active ||
                  tabs.some((child) => child.origin === t.id),
              )
              .map((t) => (
                <div
                  key={t.id}
                  hidden={panel !== "Results" || t.id !== active}
                  className="output"
                >
                  <Results
                    key={t.result?.id ?? t.id}
                    grid={gridFor(t)}
                    relations={relations(t)}
                    locked={locked}
                    analyze={() => {
                      if (result)
                        run(
                          {
                            ...tab,
                            params: JSON.stringify(result.query?.params ?? {}),
                          },
                          result.sql
                            .trim()
                            .replace(/^explain\s+/i, "EXPLAIN ANALYZE "),
                        );
                    }}
                    result={t.result}
                    catalog={t.catalog}
                    browse={browse}
                    tables={tables}
                    busy={busy}
                    api={api}
                  />
                </div>
              ))}
            {panel === "Compare" && tab.baseline && (
              <Watch
                key={tab.id}
                enabled={visible && !busy}
                api={api}
                base={tab.baseline}
                save={(baseline) => {
                  patch(tab.id, { baseline });
                  if (!baseline) setPanel("Results");
                }}
              />
            )}
            {panel === "Messages" && (
              <div className="output messages">
                {result ? (
                  <>
                    <h3>
                      {result.at} · {summary}
                    </h3>
                    <pre>{result.sql}</pre>
                    {result.error ? (
                      <p role="alert">{result.error}</p>
                    ) : (
                      <p>Statement completed successfully.</p>
                    )}
                  </>
                ) : (
                  <p>Run a statement to see execution details.</p>
                )}
              </div>
            )}
            {panel === "History" && (
              <div className="output log">
                <div className="nav-head">
                  Session history · {matches.length}/{history.length}
                  <div className="spacer" />
                  <button
                    className="quiet"
                    onClick={() => {
                      remember([]);
                      filterHistory("");
                      chooseScope("All statements");
                    }}
                  >
                    Clear history
                  </button>
                </div>
                {!history.length && <p>No statements in this session.</p>}
                {history.length > 0 && (
                  <div className="finder-actions">
                    <input
                      type="search"
                      aria-label="Filter SQL history"
                      placeholder="Search statement text…"
                      value={findHistory}
                      onChange={(e) => filterHistory(e.target.value)}
                    />
                    <select
                      aria-label="History view"
                      value={scope}
                      onChange={(e) => chooseScope(e.target.value)}
                    >
                      {["All statements", "Failed only", "Slowest first"].map(
                        (value) => (
                          <option key={value}>{value}</option>
                        ),
                      )}
                    </select>
                  </div>
                )}
                {history.length > 0 && !matches.length && (
                  <p>No matching statements.</p>
                )}
                {matches.map((h) => (
                  <button
                    key={h.id}
                    title="Open SQL in a new tab"
                    disabled={busy}
                    onClick={() => create(h.sql)}
                  >
                    {h.error ? <X /> : <CircleCheck />}
                    {h.at}
                    <code>{h.sql}</code>
                    {h.ms.toFixed(1)} ms
                    <ChevronRight />
                  </button>
                ))}
              </div>
            )}
          </div>
          {tab.schema && inspect && (
            <Inspector
              schema={tab.schema}
              table={tab.table}
              generate={(q, p) => create(q, p)}
              browse={browse}
              close={() => showInspector(false)}
              token={token}
              busy={busy}
            />
          )}
        </div>
      </div>
    );
  },
);

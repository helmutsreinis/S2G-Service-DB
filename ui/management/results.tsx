import { IntegrationDialog } from "./integration-dialog";
import type { Source } from "./integration";
import { RowReferences } from "./row-references";
import { useSelection } from "./grid-selection";
import { generateSql, Statement } from "./copy-sql";
import React, { useEffect, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Download,
  Search,
  Braces,
  Table2,
  X,
} from "lucide-react";
import { download } from "./editor";
import { GridConfig, useGridEdits } from "./grid-edit";
import {
  Context,
  ForeignMenu,
  links,
  Relations,
  sourceTable,
} from "./relations";
import { Link2 } from "lucide-react";
import { CascadeReview } from "./cascade";
type Data = Record<string, any>;
import {
  Format,
  serialize,
  writeSelection,
  display,
  csvCell,
} from "./selection";
type Batch = { rows: Data[]; next: Data | null; bytes: number; budget: number };
type Props = {
  sql?: string;
  first: Batch;
  query: Data;
  api: (q: Data, signal?: AbortSignal) => Promise<any>;
  busy: boolean;
  studio?: boolean;
  grid?: GridConfig;
  relations?: Relations;
  locked?: boolean;
};
export function Paged({
  sql,
  first,
  query,
  api,
  busy,
  studio,
  grid,
  relations,
  locked,
}: Props) {
  const [batch, show] = useState(first);
  const [history, remember] = useState<(Data | null)[]>([null]);
  const [pending, wait] = useState(false);
  const [error, warn] = useState("");
  const start = history.at(-1)?.read ?? 0;
  // Retain only one page ahead and cursor positions for reverse navigation.
  const ahead = useRef<Promise<Batch | Error> | null>(null);
  function load(cursor: Data | null, signal?: AbortSignal): Promise<Batch> {
    return api(
      {
        ...query,
        page: { ...query.page, cursor },
        statement_id: crypto.randomUUID(),
      },
      signal,
    );
  }
  useEffect(() => {
    const controller = new AbortController();
    ahead.current = batch.next
      ? load(batch.next, controller.signal).catch((e) => e)
      : null;
    return () => controller.abort();
  }, [batch]);
  async function go(forward: boolean) {
    wait(true);
    warn("");
    try {
      const next = await (forward
        ? (ahead.current ?? load(batch.next))
        : load(history.at(-2) ?? null));
      if (next instanceof Error) throw next;
      ahead.current = null;
      remember(forward ? [...history, batch.next] : history.slice(0, -1));
      show(next);
    } catch (e) {
      ahead.current = null;
      warn((e as Error).message);
    } finally {
      wait(false);
    }
  }
  return (
    <>
      <div className="pager">
        <strong>
          {batch.rows.length
            ? "Rows " +
              (start + 1).toLocaleString() +
              "–" +
              (start + batch.rows.length).toLocaleString()
            : "No rows returned"}
        </strong>
        <span>
          Page {history.length} ·{" "}
          {Math.ceil(batch.bytes / 1024).toLocaleString()} KiB
        </span>
        <div className="spacer" />
        <button
          disabled={locked || pending || busy || history.length === 1}
          onClick={() => go(false)}
        >
          Previous
        </button>
        <button
          disabled={locked || pending || busy || !batch.next}
          onClick={() => go(true)}
        >
          Next
        </button>
      </div>
      {error && <p role="alert">{error}</p>}
      {(grid || batch.rows.length > 0) && (
        <VirtualGrid
          sql={sql}
          relations={
            relations && { ...relations, busy: relations.busy || pending }
          }
          grid={grid && { ...grid, busy: grid.busy || pending }}
          studio={studio}
          key={history.length}
          rows={batch.rows}
          start={start}
        />
      )}
    </>
  );
}

export function VirtualGrid({
  sql = "",
  rows: loaded,
  grid,
  relations,
  start = 0,
  studio = false,
  browse,
}: {
  rows: Data[];
  sql?: string;
  relations?: Relations;
  grid?: GridConfig;
  start?: number;
  studio?: boolean;
  browse?: (name: string) => void;
}) {
  const edits = useGridEdits(loaded, grid);
  const { rows, source } = edits;
  const ref = useRef<HTMLDivElement>(null);
  const [top, scroll] = useState(0),
    [needle, filter] = useState(""),
    [json, toggle] = useState(false);
  const [cell, inspect] = useState<{
    field: string;
    value: any;
    index: number;
  } | null>(null);
  const [sort, order] = useState<{ field: string; dir: number } | null>(null);
  const [copy, setCopy] = useState("Copy value");
  const [context, menu] = useState<Context | null>(null);
  const [script, integrate] = useState<Source>();
  const [record, lookup] = useState<Context>();
  const [cascade, review] = useState<Data>();
  const fields = React.useMemo(
    () =>
      Array.from(
        new Set([
          ...Object.keys(grid?.schema.fields ?? {}),
          ...rows.flatMap((r) => Object.keys(r)),
        ]),
      ),
    [rows, grid?.schema],
  );
  const shown = React.useMemo(() => {
    let output = rows.map((row, i) => ({ row, index: i + start + 1 }));
    const query = needle.trim().toLowerCase();
    if (query)
      output = output.filter(({ row }) =>
        Object.values(row).some((v) =>
          display(v).toLowerCase().includes(query),
        ),
      );
    if (sort) {
      const { field, dir } = sort;
      output.sort(({ row: a }, { row: b }) => {
        const x = a[field],
          y = b[field];
        return (
          dir *
          (typeof x === "number" && typeof y === "number"
            ? x - y
            : display(x).localeCompare(display(y), undefined, {
                numeric: true,
              }))
        );
      });
    }
    return output;
  }, [rows, start, needle, sort]);
  const selection = useSelection(shown, fields, source, needle);
  const {
    choose,
    selected,
    picked,
    notice,
    notify,
    all,
    clear,
    columns,
    partial,
    count,
    has,
  } = selection;
  const [copyError, failCopy] = useState("");
  const [bindings, bind] = useState("");
  useEffect(() => {
    menu(null);
    failCopy("");
    bind("");
  }, [source, needle]);
  const summary =
    count + " " + (partial ? "cell" : "row") + (count === 1 ? "" : "s");
  async function copyRows(format: Format | Statement, shortcut = false) {
    failCopy("");
    bind("");
    notify("");
    let data: string;
    try {
      const items = selection.items();
      if (format === "SQL INSERT" || format === "SQL UPDATE") {
        if (!relations) throw Error("SQL copy needs a single source table.");
        const generated = generateSql(
          format,
          relations.table,
          relations.schema,
          items,
          (index) => source[index - start - 1],
        );
        data = generated.sql;
        if (Object.keys(generated.params).length)
          bind(JSON.stringify(generated.params, null, 2));
      } else if (shortcut && partial && count === 1)
        data = display(items[0].row[columns[0]]);
      else
        data = serialize(
          format,
          columns,
          items,
          sql,
          relations?.table ?? sourceTable(sql) ?? "",
          shortcut && partial,
        );
    } catch (e) {
      failCopy((e as Error).message);
      return;
    }
    try {
      if (format === "HTML") await writeSelection(format, data);
      else await navigator.clipboard.writeText(data);
      notify("Copied " + summary + " · " + format);
    } catch {
      failCopy("Clipboard unavailable");
      bind("");
    }
  }
  function advanced(origin: HTMLElement) {
    const first = selected[0];
    if (!first) return;
    const box = origin.getBoundingClientRect();
    menu({
      ...first,
      field: columns[0],
      x: box.left,
      y: box.bottom,
      origin,
      advanced: true,
    });
  }
  const height = studio ? 28 : 38;
  const from = Math.min(
    shown.length,
    Math.max(0, Math.floor(top / height) - 5),
  );
  const to = Math.min(
    shown.length,
    from +
      Math.max(32, Math.ceil((ref.current?.clientHeight ?? 0) / height) + 10),
  );
  const reset = () => {
    scroll(0);
    ref.current?.scrollTo(0, 0);
    inspect(null);
  };
  const spacer = (n: number) =>
    n > 0 ? (
      <tr aria-hidden="true">
        <td
          colSpan={fields.length + Number(studio) + Number(!!grid)}
          style={{ height: n * height, padding: 0, border: 0 }}
        />
      </tr>
    ) : null;
  function save() {
    const data = [
      fields.map(csvCell).join(","),
      ...shown.map(({ row }) => fields.map((k) => csvCell(row[k])).join(",")),
    ];
    download(data.join("\r\n"), "results.csv", "text/csv;charset=utf-8");
  }
  async function copyValue(value: unknown) {
    try {
      await navigator.clipboard.writeText(display(value));
      setCopy("Copied");
    } catch {
      setCopy("Copy failed");
    }
  }
  return (
    <>
      {cascade && relations && (
        <CascadeReview
          target={cascade}
          api={relations.api}
          close={(_, executed) => {
            review(undefined);
            if (executed) relations.reload();
          }}
        />
      )}
      {script && <IntegrationDialog source={script} close={() => integrate(undefined)} />}
      {record && relations && <RowReferences relations={relations} context={record} close={() => lookup(undefined)} />}
      {context && (
        <ForeignMenu
          count={count}
          partial={partial}
          copyRows={copyRows}
          referencing={() => lookup(context)}
          integrate={() => relations && integrate({
            table: relations.table, schema: relations.schema,
            selection: selection.items().map(({row,index}) => ({
              cells: row, original: source[index - start - 1] ?? {},
            })),
          })}
          cascade={(id) => relations && review({ table: relations.table, id })}
          context={context}
          relations={relations}
          blocked={edits.pending}
          close={() => menu(null)}
          edit={edits.editable?.(context.index - start - 1, context.field)
            ? () => {
                inspect(null);
                edits.start?.(context.index - start - 1, context.field);
              }
            : undefined}
          inspect={() => {
            inspect({ ...context, value: context.row[context.field] });
            setCopy("Copy value");
          }}
          copy={() => {
            inspect({ ...context, value: context.row[context.field] });
            void copyValue(context.row[context.field]);
          }}
        />
      )}
      {edits.controls}
      {copyError && (
        <div role="alert" className="copy-info">
          {copyError}
          <button onClick={() => failCopy("")}>Dismiss</button>
        </div>
      )}
      {bindings && (
        <div className="copy-info" role="status">
          This SQL requires bound values. Paste them into JSON parameters.
          <button
            onClick={async () => {
              try {
                await navigator.clipboard.writeText(bindings);
                notify("Parameters copied");
              } catch {
                failCopy("Clipboard unavailable");
              }
            }}
          >
            Copy parameters
          </button>
          <button onClick={() => bind("")}>Dismiss</button>
        </div>
      )}
      {edits.error && <p role="alert">{edits.error}</p>}
      {studio && (
        <div className="grid-tools">
          <div className="searchbox">
            <Search />
            <input
              placeholder="Filter this page"
              aria-label="Filter this page"
              disabled={!!edits.cell}
              value={needle}
              onChange={(e) => {
                filter(e.target.value);
                reset();
              }}
            />
            {needle && (
              <button
                className="icon"
                title="Clear page filter"
                onClick={() => {
                  filter("");
                  reset();
                }}
              >
                <X />
              </button>
            )}
          </div>
          <span>
            {needle
              ? shown.length + " matches"
              : fields.length + (fields.length === 1 ? " column" : " columns")}
          </span>
          {selected.length > 0 && !json && (
            <button
              className="quiet copy-selection"
              title="Advanced Copy · Ctrl+Shift+C"
              onClick={(e) => advanced(e.currentTarget)}
            >
              Copy {summary} ▾
            </button>
          )}
          {notice && <span role="status">{notice}</span>}
          <div className="spacer" />
          <button
            className="quiet"
            disabled={!!edits.cell}
            onClick={() => {
              toggle(!json);
              reset();
            }}
          >
            {json ? (
              <>
                <Table2 />
                Grid
              </>
            ) : (
              <>
                <Braces />
                JSON
              </>
            )}
          </button>
          <button
            className="quiet"
            onClick={save}
            disabled={edits.pending}
            title="Save visible rows from this page as CSV"
          >
            <Download />
            CSV
          </button>
        </div>
      )}
      {json ? (
        <pre className="raw">
          {JSON.stringify(
            shown.map((x) => x.row),
            null,
            2,
          )}
        </pre>
      ) : (
        <div
          ref={ref}
          className="scroll virtual"
          onKeyDown={(e) => {
            if (!studio || edits.cell) return;
            if (e.key === "Escape") {
              clear();
            }
            if (!e.ctrlKey && !e.metaKey) return;
            if (e.key.toLowerCase() === "a") {
              e.preventDefault();
              all();
            }
            if (e.key.toLowerCase() === "c" && selected.length) {
              e.preventDefault();
              if (e.shiftKey) advanced(e.target as HTMLElement);
              else void copyRows("Tab-separated", true);
            }
          }}
          onScroll={(e) => scroll(e.currentTarget.scrollTop)}
        >
          <table aria-rowcount={shown.length + 1}>
            <thead>
              <tr>
                {studio && (
                  <th className="rownum">
                    <button
                      title="Select all filtered rows on this page"
                      onClick={() => {
                        if (!partial && selected.length === shown.length)
                          clear();
                        else all();
                      }}
                    >
                      #
                    </button>
                  </th>
                )}
                {grid && <th className="row-action" aria-label="Row actions" />}
                {fields.map((f) => {
                  const sample = rows.find((row) => row[f] != null)?.[f];
                  const type = typeof sample;
                  const current = sort?.field === f;
                  return (
                    <th
                      key={f}
                      aria-sort={
                        current
                          ? sort.dir === 1
                            ? "ascending"
                            : "descending"
                          : "none"
                      }
                    >
                      {studio ? (
                        <button
                          aria-label={f}
                          disabled={!!edits.cell}
                          title={"Sort this page by " + f}
                          onClick={() => {
                            order(
                              !current
                                ? { field: f, dir: 1 }
                                : sort.dir === 1
                                  ? { field: f, dir: -1 }
                                  : null,
                            );
                            reset();
                          }}
                        >
                          <span
                            aria-hidden="true"
                            className={"datatype " + type}
                          >
                            {type === "number"
                              ? "123"
                              : type === "boolean"
                                ? "T/F"
                                : type === "object"
                                  ? "{}"
                                  : sample == null
                                    ? "—"
                                    : "ABC"}
                          </span>
                          {links(relations?.schema, f).length > 0 && (
                            <Link2 className="mint" aria-hidden="true" />
                          )}
                          {f}
                          {current ? (
                            sort.dir === 1 ? (
                              <ArrowUp />
                            ) : (
                              <ArrowDown />
                            )
                          ) : (
                            <ArrowUpDown />
                          )}
                        </button>
                      ) : (
                        f
                      )}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {spacer(from)}
              {shown.slice(from, to).map(({ row, index }, i) => (
                <tr
                  key={index}
                  aria-rowindex={from + i + 2}
                  aria-selected={
                    studio ? picked.get(index) === null : undefined
                  }
                  className={
                    edits.changes.get(index - start - 1)?.kind ??
                    (!studio && cell?.index === index ? "highlight" : "")
                  }
                >
                  {studio && (
                    <td className="rownum">
                      <button
                        title="Select row · Ctrl to toggle · Shift for range"
                        onClick={(e) => choose(index, e)}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          if (!picked.has(index))
                            choose(index, {
                              shiftKey: false,
                              ctrlKey: false,
                              metaKey: false,
                            });
                          menu({
                            field: fields[0],
                            row,
                            index,
                            x: e.clientX,
                            y: e.clientY,
                            origin: e.currentTarget,
                          });
                        }}
                      >
                        {index}
                      </button>
                    </td>
                  )}
                  {grid && (
                    <td className="row-action">
                      {edits.action?.(index - start - 1)}
                    </td>
                  )}
                  {fields.map((field) => {
                    const i = index - start - 1;
                    const v = row[field],
                      link = browse && field === "qualified_name";
                    const foreign = links(relations?.schema, field).length > 0;
                    const actions = (el: HTMLElement, x: number, y: number) => {
                      if (!has(index, field))
                        choose(
                          index,
                          {
                            shiftKey: false,
                            ctrlKey: false,
                            metaKey: false,
                          },
                          partial ? field : undefined,
                        );
                      menu({ field, row, index, x, y, origin: el });
                    };
                    return (
                      <td
                        key={field}
                        aria-selected={studio ? has(index, field) : undefined}
                        className={
                          Object.hasOwn(edits.changes.get(i)?.row ?? {}, field)
                            ? "changed"
                            : ""
                        }
                      >
                        {edits.cell?.i === i && edits.cell.key === field ? (
                          edits.editor
                        ) : (
                          <button
                            title={
                              foreign
                                ? "Follow foreign key · Right-click or Shift+F10"
                                : undefined
                            }
                            aria-haspopup={studio ? "menu" : undefined}
                            onMouseDown={(e) => {
                              if (studio) selection.startDrag(index, field, e);
                            }}
                            onMouseEnter={(e) => {
                              if (studio) selection.enter(index, field, e);
                            }}
                            onContextMenu={(e) => {
                              if (!studio) return;
                              e.preventDefault();
                              actions(e.currentTarget, e.clientX, e.clientY);
                            }}
                            onDoubleClick={() => {
                              inspect(null);
                              edits.start?.(i, field);
                            }}
                            onKeyDown={(e) => {
                              if (
                                studio &&
                                [
                                  "ArrowUp",
                                  "ArrowDown",
                                  "ArrowLeft",
                                  "ArrowRight",
                                ].includes(e.key) &&
                                !e.altKey &&
                                !e.ctrlKey &&
                                !e.metaKey
                              ) {
                                e.preventDefault();
                                const targetRow =
                                  from +
                                  i +
                                  Number(e.key === "ArrowDown") -
                                  Number(e.key === "ArrowUp");
                                const targetCol =
                                  fields.indexOf(field) +
                                  Number(e.key === "ArrowRight") -
                                  Number(e.key === "ArrowLeft");
                                const row = shown[targetRow],
                                  key = fields[targetCol];
                                if (!row || !key) return;
                                choose(row.index, e, key);
                                const target =
                                  ref.current?.querySelectorAll<HTMLButtonElement>(
                                    'tr[aria-rowindex="' +
                                      (targetRow + 2) +
                                      '"] .cell',
                                  )[targetCol];
                                target?.focus({ preventScroll: true });
                                target?.scrollIntoView({
                                  block: "nearest",
                                  inline: "nearest",
                                });
                                return;
                              }
                              if (
                                studio &&
                                (e.key === "ContextMenu" ||
                                  (e.shiftKey && e.key === "F10"))
                              ) {
                                e.preventDefault();
                                const box =
                                  e.currentTarget.getBoundingClientRect();
                                actions(e.currentTarget, box.left, box.bottom);
                              }
                              const typing = studio && partial && count === 1 &&
                                has(index, field) && !e.nativeEvent.isComposing &&
                                !e.ctrlKey && !e.metaKey && !e.altKey &&
                                e.key.length === 1 && e.key !== " ";
                              if ((e.key === "F2" || typing) && edits.editable?.(i, field)) {
                                e.preventDefault();
                                inspect(null);
                                edits.start?.(i, field, typing ? e.key : undefined);
                              }
                            }}
                            className={
                              "cell " +
                              (link ? "link" : typeof v) +
                              (foreign ? " fk-value" : "")
                            }
                            onClick={(e) => {
                              if (studio) {
                                if (selection.dragged()) return;
                                choose(index, e, field);
                                if (e.ctrlKey || e.shiftKey || e.metaKey)
                                  return;
                              }
                              if (link) {
                                browse(v);
                                return;
                              }
                              inspect({ field, value: v, index });
                              setCopy("Copy value");
                            }}
                          >
                            {v == null ? (
                              <em>NULL</em>
                            ) : (
                              display(v).slice(0, 240)
                            )}
                          </button>
                        )}
                      </td>
                    );
                  })}
                </tr>
              ))}
              {spacer(shown.length - to)}
            </tbody>
          </table>
          {!shown.length && (
            <p>{needle ? "No matching rows" : "No rows returned"}</p>
          )}
        </div>
      )}
      {cell && (
        <div className="detail">
          <button onClick={() => inspect(null)}>Close</button>
          <button onClick={() => copyValue(cell.value)}>{copy}</button>
          {edits.editable?.(cell.index - start - 1, cell.field) && (
            <button
              onClick={() => {
                edits.start?.(cell.index - start - 1, cell.field);
                inspect(null);
              }}
            >
              Edit value
            </button>
          )}
          <strong>
            Row {cell.index} · {cell.field}
          </strong>
          <pre>
            {typeof cell.value === "string"
              ? cell.value
              : JSON.stringify(cell.value, null, 2)}
          </pre>
        </div>
      )}
    </>
  );
}
export function ExportTable({
  table,
  token,
  busy,
}: {
  table: string;
  token: string;
  busy: boolean;
}) {
  const [status, set] = useState("");
  const [controller, track] = useState<AbortController | null>(null);
  useEffect(() => () => controller?.abort(), [controller]);
  async function save() {
    const stop = new AbortController();
    track(stop);
    set("");
    let sink: FileSystemWritableFileStream | undefined;
    try {
      if (!(window as any).showSaveFilePicker)
        throw Error("Open in Chrome or Edge to stream directly to a file.");
      const handle = await (window as any).showSaveFilePicker({
        suggestedName: table + ".ndjson",
      });
      const r = await fetch("/export", {
        method: "POST",
        headers: {
          Authorization: "Bearer " + token,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ table }),
        signal: stop.signal,
      });
      if (!r.ok || !r.body)
        throw Error(
          (await r.json().catch(() => ({}))).message ||
            "Export unavailable. Check access and retry.",
        );
      sink = await handle.createWritable();
      let n = 0;
      const reader = r.body.getReader();
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        await sink!.write(value);
        n += value.length;
        set((n / 1048576).toFixed(2) + " MiB written");
      }
      await sink!.close();
      sink = undefined;
      set("Saved " + (n / 1048576).toFixed(2) + " MiB");
    } catch (e) {
      await sink?.abort().catch(() => {});
      set(
        (e as Error).name === "AbortError"
          ? "Export cancelled"
          : "Export incomplete. " + (e as Error).message,
      );
    } finally {
      stop.abort();
      track(null);
    }
  }
  return (
    <>
      <span role="status">{status}</span>
      {controller ? (
        <button onClick={() => controller.abort()}>Cancel export</button>
      ) : (
        <button
          disabled={busy}
          title={
            "All accessible rows of " + table + ", independent of SQL filters"
          }
          onClick={save}
        >
          Export table · NDJSON
        </button>
      )}
    </>
  );
}

import React, { useLayoutEffect, useRef } from "react";
import { Pencil, ArrowUpRight, Copy, Eye, Link2, GitFork } from "lucide-react";
import { Api, Row, Schema, valueText } from "./schema";
import type { Statement } from "./copy-sql";
import { Format, formats } from "./selection";
import { useTrace } from "./trace-task";
import {
  Braces,
  Table2,
  CodeXml,
  FileCode2,
  FileText,
  Columns3,
  Hash,
  ClipboardList,
  ChevronLeft,
  Database,
} from "lucide-react";
const formatIcons = {
  JSON: Braces,
  CSV: Table2,
  XML: CodeXml,
  HTML: FileCode2,
  Markdown: FileText,
  "Tab-separated": ClipboardList,
  "Column names": Columns3,
  "Row numbers": Hash,
};

export type Relations = {
  api: Api;
  table: string;
  reload: () => void;
  schema: Schema;
  tables: string[];
  busy: boolean;
  follow: (parent: string, sql: string, params: string) => void;
};

export type Context = {
  field: string;
  row: Row;
  index: number;
  x: number;
  y: number;
  origin: HTMLElement;
  advanced?: boolean;
};

// Only infer provenance for a single qualified table with plain, unaliased
// columns. Never follow a join, expression or alias using stale inspector data.
export function sourceTable(sql: string) {
  const match =
    /^\s*select\s+(?:\*|[a-z_][\w]*(?:\s*,\s*[a-z_][\w]*)*)\s+from\s+([a-z_][\w]*\.[a-z_][\w]*)([\s\S]*)$/i.exec(
      sql,
    );
  if (!match) return;
  const rest = match[2].trim();
  if (rest && !/^(?:;\s*$|(?:where|order\s+by|limit|offset)\b)/i.test(rest))
    return;
  if (/\b(join|union|select|group|intersect|except)\b/i.test(rest)) return;
  return match[1].toLowerCase();
}

export function links(schema: Schema | undefined, field: string) {
  return schema?.foreign.filter((f) => f.col.split(",").includes(field)) ?? [];
}

export function ForeignMenu({
  context,
  relations,
  blocked,
  close,
  edit,
  inspect,
  copy,
  referencing,
  integrate,
  cascade,
  count,
  partial,
  copyRows,
}: {
  context: Context;
  relations?: Relations;
  count: number;
  partial: boolean;
  copyRows: (format: Format | Statement) => void;
  blocked: boolean;
  close: () => void;
  edit?: () => void;
  inspect: () => void;
  copy: () => void;
  referencing: () => void;
  integrate: () => void;
  cascade: (id: unknown) => void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const trace = useTrace();
  const [advanced, expand] = React.useState(!!context.advanced);
  const keys = (relations?.schema.pk ?? "")
    .split(",")
    .map((k) => (Object.hasOwn(context.row, k) ? context.row[k] : null));
  const complete =
    !!relations?.schema.pk &&
    keys.every((v) => typeof v === "string" || Number.isSafeInteger(v));
  useLayoutEffect(() => {
    const el = menu.current!;
    el.style.left =
      Math.max(6, Math.min(context.x, innerWidth - el.offsetWidth - 8)) + "px";
    el.style.top =
      Math.max(6, Math.min(context.y, innerHeight - el.offsetHeight - 8)) +
      "px";
    el.querySelector<HTMLButtonElement>("button:enabled")?.focus({
      preventScroll: true,
    });
    const outside = (e: Event) => {
      if (!el.contains(e.target as Node)) close();
    };
    const dismiss = () => close();
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("scroll", outside, true);
    window.addEventListener("resize", dismiss);
    window.addEventListener("blur", dismiss);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("scroll", outside, true);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("blur", dismiss);
    };
  }, [context, advanced]);
  return (
    <div
      ref={menu}
      className={advanced ? "fk-menu copy-menu" : "fk-menu"}
      role="menu"
      aria-label="Cell actions"
      onKeyDown={(e) => {
        if (advanced && (e.key === "ArrowLeft" || e.key === "Escape")) {
          e.preventDefault();
          expand(false);
          return;
        }
        if (e.key === "Escape" || e.key === "Tab") {
          e.preventDefault();
          close();
          context.origin.focus({ preventScroll: true });
        }
        if (e.key === "ArrowUp" || e.key === "ArrowDown") {
          e.preventDefault();
          const options = Array.from(
            menu.current!.querySelectorAll<HTMLButtonElement>("button:enabled"),
          );
          options[
            (options.indexOf(document.activeElement as HTMLButtonElement) +
              (e.key === "ArrowDown" ? 1 : -1) +
              options.length) %
              options.length
          ]?.focus();
        }
      }}
    >
      <div>
        {advanced ? (
          <>
            <ClipboardList />
            Advanced Copy
            <span>
              {count} {partial ? "cell" : "row"}
              {count === 1 ? "" : "s"}
            </span>
          </>
        ) : (
          <>
            <Link2 />
            {context.field}
            <span>Row {context.index}</span>
          </>
        )}
      </div>
      {advanced ? (
        <>
          <button role="menuitem" onClick={() => expand(false)}>
            <ChevronLeft />
            Cell actions
          </button>
          {(["SQL INSERT", "SQL UPDATE"] as const).map((f) => (
            <button
              key={f}
              role="menuitem"
              disabled={
                !relations ||
                relations.schema.collection ||
                (f === "SQL UPDATE" && !relations.schema.pk)
              }
              title={
                !relations
                  ? "Requires a single recognized table"
                  : f === "SQL UPDATE"
                    ? "Uses every original primary-key column in WHERE"
                    : "Includes selected writable columns"
              }
              onClick={() => {
                close();
                copyRows(f);
              }}
            >
              <Database />
              Copy as {f}
            </button>
          ))}
          {formats.map((f) => (
            <button
              key={f}
              role="menuitem"
              onClick={() => {
                close();
                copyRows(f);
              }}
            >
              {React.createElement(formatIcons[f])}
              <span>
                {f === "Column names"
                  ? "Copy column names"
                  : f === "Row numbers"
                    ? "Copy row numbers"
                    : "Copy as " + f}
                {f === "HTML" && (
                  <small>Includes executed SQL when available</small>
                )}
              </span>
            </button>
          ))}
        </>
      ) : (
        <>
          {relations &&
            links(relations.schema, context.field).map((fk, i) => {
              const fields = fk.col.split(","),
                targets = fk.target.split(",");
              const keys = fields.map((k) =>
                Object.hasOwn(context.row, k) ? context.row[k] : undefined,
              );
              const reason = blocked
                ? "Finish or roll back your edits first"
                : relations.busy
                  ? "Wait for the current operation"
                  : !relations.tables.includes(fk.parent)
                    ? "Referenced table unavailable"
                    : keys.includes(undefined)
                      ? "Select every column of the key"
                      : keys.includes(null)
                        ? "NULL has no referenced row"
                        : keys.some(
                              (v) =>
                                typeof v !== "string" &&
                                !Number.isSafeInteger(v),
                            )
                          ? "Key cannot be represented exactly"
                          : targets.length !== fields.length ||
                              !/^\w+\.\w+$/.test(fk.parent) ||
                              targets.some((k) => !/^\w+$/.test(k))
                            ? "Invalid relationship"
                            : "";
              const sql =
                "SELECT *\nFROM " +
                fk.parent +
                "\nWHERE " +
                targets.map((k, n) => k + " = @fk" + n).join(" AND ") +
                "\nLIMIT 1;";
              const params = Object.fromEntries(
                keys.map((v, n) => ["fk" + n, v]),
              );
              return (
                <button
                  role="menuitem"
                  key={i}
                  disabled={!!reason}
                  onClick={() => {
                    close();
                    relations.follow(fk.parent, sql, JSON.stringify(params));
                  }}
                >
                  <ArrowUpRight />
                  <span>
                    Follow foreign key
                    <small>
                      {fk.parent} ({targets.join(", ")})
                    </small>
                    <small>{reason || keys.map(valueText).join(" · ")}</small>
                  </span>
                </button>
              );
            })}
          {relations && (
            <button role="menuitem" disabled={!complete || blocked || relations.busy}
              title={!complete ? "Select every primary key column with exact values" : blocked ? "Commit or roll back grid edits first" : "Find child rows by foreign key"}
              onClick={() => { close(); referencing(); }}>
              <Table2 />
              View referencing rows
            </button>
          )}
          {relations && !relations.schema.collection && (
            <button role="menuitem" disabled={blocked || relations.busy || !count}
              title={blocked ? "Commit or roll back grid edits first" : "Build a parameterized query for this selection"}
              onClick={() => { close(); integrate(); }}>
              <CodeXml />
              Integration builder
            </button>
          )}
          {relations && complete && (
            <button
              role="menuitem"
              disabled={blocked || relations.busy}
              onClick={() => {
                close();
                trace.start({
                  table: relations.table,
                  key: keys.length === 1 ? keys[0] : keys,
                });
              }}
            >
              <GitFork />
              Trace related changes
            </button>
          )}
          {relations && complete && (
            <button
              role="menuitem"
              className="delete-text"
              disabled={blocked || relations.busy}
              onClick={() => {
                close();
                cascade(keys.length === 1 ? keys[0] : keys);
              }}
            >
              <GitFork />
              Preview cascade delete…
            </button>
          )}
          {edit && (
            <button role="menuitem" onClick={() => { close(); edit(); }}>
              <Pencil />
              Edit in cell
            </button>
          )}
          <button
            role="menuitem"
            onClick={() => {
              close();
              inspect();
            }}
          >
            <Eye />
            Inspect value
          </button>
          <button
            role="menuitem"
            onClick={() => {
              close();
              copy();
            }}
          >
            <Copy />
            Copy value
          </button>
          <button
            role="menuitem"
            onKeyDown={(e) => {
              if (e.key === "ArrowRight") expand(true);
            }}
            onClick={() => expand(true)}
          >
            <ClipboardList />
            Advanced Copy · {count} {partial ? "cell" : "row"}
            {count === 1 ? "" : "s"} ›
          </button>
        </>
      )}
    </div>
  );
}

import React, { useLayoutEffect, useRef } from "react";
import { ArrowUpRight, Copy, Eye, Link2, GitFork } from "lucide-react";
import { Api, Row, Schema, valueText } from "./schema";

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
  inspect,
  copy,
  cascade,
}: {
  context: Context;
  relations: Relations;
  blocked: boolean;
  close: () => void;
  inspect: () => void;
  copy: () => void;
  cascade: (id: unknown) => void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const keys = relations.schema.pk
    .split(",")
    .map((k) => (Object.hasOwn(context.row, k) ? context.row[k] : null));
  const complete =
    !!relations.schema.pk &&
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
  }, [context]);
  return (
    <div
      ref={menu}
      className="fk-menu"
      role="menu"
      aria-label="Cell actions"
      onKeyDown={(e) => {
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
        <Link2 />
        {context.field}
        <span>Row {context.index}</span>
      </div>
      {links(relations.schema, context.field).map((fk, i) => {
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
                          typeof v !== "string" && !Number.isSafeInteger(v),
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
        const params = Object.fromEntries(keys.map((v, n) => ["fk" + n, v]));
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
      {complete && (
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
    </div>
  );
}

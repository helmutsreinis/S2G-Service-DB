import React, { useEffect, useRef, useState } from "react";
import { ArrowRight, Columns2, Pin, Search, Table2, X } from "lucide-react";
import { Api, Schema } from "./schema";

type Snapshot = { table: string; at: string; lines: Map<string, string> };

// Compare only metadata visible to this login. Keep literals and user data out
// of the review. The schema endpoint does not expose every physical index.
function describe(table: string, schema: Schema): Snapshot {
  const lines = new Map<string, string>();
  lines.set("Primary key", schema.pk || "—");
  for (const [name, type] of Object.entries(schema.fields)) {
    const size = schema.sizes?.[name];
    const modifiers = [
      type +
        (size?.length
          ? "(" + (type === "varchar" ? size[0] : size.join(", ")) + ")"
          : ""),
      schema.required.includes(name) ? "NOT NULL" : "nullable",
      schema.rules?.generate?.[name] ? "generated" : "",
      schema.rules?.row_version === name ? "row version" : "",
    ];
    lines.set("Column · " + name, modifiers.filter(Boolean).join(" "));
  }
  for (const key of schema.unique) lines.set("Unique · " + key, "unique");
  const parents = new Map<string, string[]>();
  for (const fk of schema.foreign) {
    const name = "Reference · " + fk.col;
    const values = parents.get(name) ?? [];
    values.push(fk.parent + " (" + fk.target + ") · delete " + fk.action);
    parents.set(name, values);
  }
  for (const [name, values] of parents)
    lines.set(name, values.sort().join("\n"));
  return { table, at: new Date().toLocaleString(), lines };
}

export function Finder({
  api,
  tables,
  tools,
  locked,
  browse,
  open,
  selected,
}: {
  api: Api;
  tables: string[];
  tools: string[];
  locked: boolean;
  browse: (name: string) => void;
  open: (name: string) => void;
  selected: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null),
    input = useRef<HTMLInputElement>(null);
  const [query, search] = useState(""),
    [cursor, move] = useState(0),
    [pins, pin] = useState<string[]>([]),
    [recent, remember] = useState<string[]>([]);
  const [mode, view] = useState<"search" | "compare">("search");
  const [base, save] = useState<Snapshot>(),
    [other, result] = useState<Snapshot>(),
    [target, select] = useState("");
  const [pending, busy] = useState(false),
    [error, warn] = useState(""),
    [only, filter] = useState(true);
  const task = useRef<AbortController | null>(null);
  const available = new Set(tables);
  const baseline = base && available.has(base.table) ? base : undefined;
  useEffect(() => {
    if (selected)
      remember((old) =>
        [selected, ...old.filter((n) => n !== selected)].slice(0, 8),
      );
  }, [selected]);
  function reset() {
    task.current?.abort();
    task.current = null;
    busy(false);
    warn("");
    result(undefined);
  }
  function show(compare = false) {
    if (locked || document.querySelector("dialog[open]")) return;
    reset();
    search("");
    move(0);
    view(compare ? "compare" : "search");
    select(
      baseline?.table ??
        (available.has(selected) ? selected : (tables[0] ?? "")),
    );
    dialog.current?.showModal();
    requestAnimationFrame(() => {
      if (!compare) input.current?.focus();
    });
  }
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (
        (e.ctrlKey || e.metaKey) &&
        e.key.toLowerCase() === "k" &&
        !e.altKey &&
        !e.shiftKey
      ) {
        e.preventDefault();
        e.stopPropagation();
        show();
      }
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  });
  useEffect(() => () => task.current?.abort(), []);
  const ordered = [...new Set([...pins, ...recent, ...tables])].filter((t) =>
    available.has(t),
  );
  const items = [
    ...ordered.map((name) => ({ name, table: true })),
    ...tools.map((name) => ({ name, table: false })),
  ].filter((i) =>
    query
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .every((word) =>
        (i.name + (i.name === "Query" ? " SQL editor" : ""))
          .toLowerCase()
          .includes(word),
      ),
  );
  const visible = items.slice(0, 80);
  function go(i: number) {
    const item = visible[i];
    if (!item || locked || (item.table && !available.has(item.name))) return;
    dialog.current?.close();
    if (item.table) browse(item.name);
    else open(item.name);
  }
  async function read(asBase: boolean) {
    if (!target || pending || locked) return;
    reset();
    const controller = new AbortController();
    task.current = controller;
    busy(true);
    try {
      const schema = await api(
        { op: "describe", table: target },
        controller.signal,
      );
      if (controller.signal.aborted) return;
      const snapshot = describe(target, schema);
      if (asBase) save(snapshot);
      else result(snapshot);
    } catch (e: any) {
      if (!controller.signal.aborted) warn(e.message);
    } finally {
      if (task.current === controller) busy(false);
    }
  }
  const keys =
    baseline && other
      ? [...new Set([...baseline.lines.keys(), ...other.lines.keys()])].sort()
      : [];
  const changes = keys.map((key) => {
    const left = baseline?.lines.get(key),
      right = other?.lines.get(key);
    return {
      key,
      left,
      right,
      state:
        left === undefined
          ? "Added"
          : right === undefined
            ? "Removed"
            : left === right
              ? "Same"
              : "Changed",
    };
  });
  const count = changes.filter((r) => r.state !== "Same").length;
  return (
    <>
      <button
        className="quiet quick-open"
        title="Find tables and tools (Ctrl+K)"
        aria-label="Find tables and tools"
        disabled={locked}
        onClick={() => show()}
      >
        <Search />
        <span>Find</span>
        <kbd>Ctrl K</kbd>
      </button>
      <button
        className="quiet quick-open"
        title="Compare schemas"
        aria-label="Compare schemas"
        disabled={locked || !tables.length}
        onClick={() => show(true)}
      >
        <Columns2 />
        <span>Compare schemas</span>
      </button>
      <dialog
        aria-label={
          mode === "search" ? "Find tables and tools" : "Compare schemas"
        }
        className="finder"
        ref={dialog}
        onClose={reset}
      >
        <div className="finder-head">
          <h2>
            {mode === "search" ? "Find tables and tools" : "Compare schemas"}
          </h2>
          <div className="spacer" />
          <button
            className="icon"
            title="Close finder"
            onClick={() => dialog.current?.close()}
          >
            <X />
          </button>
        </div>
        {mode === "search" ? (
          <>
            <input
              ref={input}
              aria-label="Search tables and tools"
              placeholder="Type a database, table or tool name…"
              value={query}
              onChange={(e) => {
                search(e.target.value);
                move(0);
                dialog.current?.querySelector(".finder-list")?.scrollTo(0, 0);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  go(cursor);
                }
                if (
                  ["ArrowDown", "ArrowUp"].includes(e.key) &&
                  visible.length
                ) {
                  e.preventDefault();
                  const n =
                    (cursor +
                      (e.key === "ArrowDown" ? 1 : -1) +
                      visible.length) %
                    visible.length;
                  move(n);
                  dialog.current
                    ?.querySelectorAll(".finder-item")
                    [n]?.scrollIntoView({ block: "nearest" });
                }
              }}
            />
            <div className="finder-list">
              {visible.map(({ name, table }, i) => (
                <div
                  className={"finder-item" + (cursor === i ? " chosen" : "")}
                  key={name}
                >
                  <button onClick={() => go(i)} onFocus={() => move(i)}>
                    {table ? <Table2 /> : <ArrowRight />}
                    {name}
                    <small>
                      {!table
                        ? "Tool"
                        : pins.includes(name)
                          ? "Pinned"
                          : recent.includes(name)
                            ? "Recent"
                            : "Table"}
                    </small>
                  </button>
                  {table && (
                    <button
                      aria-label={"Pin " + name}
                      title={
                        pins.includes(name) ? "Unpin" : "Pin for this workspace"
                      }
                      aria-pressed={pins.includes(name)}
                      onClick={() => {
                        pin((old) =>
                          old.includes(name)
                            ? old.filter((x) => x !== name)
                            : [name, ...old],
                        );
                        move(0);
                        input.current?.focus();
                      }}
                    >
                      <Pin />
                    </button>
                  )}
                </div>
              ))}
            </div>
            <small>
              {items.length > 80
                ? "First 80 of " + items.length
                : items.length + " matches"}{" "}
              · ↑ ↓ navigate · Enter opens · Pins last until sign-out
            </small>
          </>
        ) : (
          <>
            <p>
              Save a baseline, then check the same table after a migration or
              select another table. Only visible column definitions and key
              relationships are compared.
            </p>
            <div className="finder-actions">
              <select
                aria-label="Table to compare"
                value={target}
                disabled={pending}
                onChange={(e) => {
                  select(e.target.value);
                  result(undefined);
                  warn("");
                }}
              >
                {tables.map((t) => (
                  <option key={t}>{t}</option>
                ))}
              </select>
              <button disabled={pending || locked} onClick={() => read(true)}>
                {baseline ? "Replace baseline" : "Save baseline"}
              </button>
              <button
                disabled={pending || locked || !baseline}
                onClick={() => read(false)}
              >
                Compare now
              </button>
            </div>
            {error && <p role="alert">{error}</p>}
            {pending && <p>Reading schema…</p>}
            {baseline && (
              <div className="finder-actions">
                <span>
                  Baseline · <strong>{baseline.table}</strong> · {baseline.at}
                </span>
                <button
                  className="quiet"
                  disabled={pending}
                  onClick={() => {
                    save(undefined);
                    result(undefined);
                  }}
                >
                  Clear baseline
                </button>
              </div>
            )}
            {baseline && other && (
              <>
                <div className="finder-actions">
                  <strong className={count ? "gold" : "mint"}>
                    {count} differences
                  </strong>
                  <small>Checked {other.at}</small>
                  <label>
                    <input
                      type="checkbox"
                      checked={only}
                      onChange={(e) => filter(e.target.checked)}
                    />{" "}
                    Differences only
                  </label>
                </div>
                <div className="finder-list">
                  <table>
                    <thead>
                      <tr>
                        <th>Property</th>
                        <th>Baseline · {baseline.table}</th>
                        <th>Current · {other.table}</th>
                        <th>Result</th>
                      </tr>
                    </thead>
                    <tbody>
                      {changes
                        .filter((r) => !only || r.state !== "Same")
                        .map((r) => (
                          <tr key={r.key}>
                            <td>{r.key}</td>
                            <td>{r.left ?? "—"}</td>
                            <td>{r.right ?? "—"}</td>
                            <td
                              className={
                                r.state === "Removed"
                                  ? "delete-text"
                                  : r.state === "Added"
                                    ? "mint"
                                    : r.state === "Changed"
                                      ? "gold"
                                      : ""
                              }
                            >
                              {r.state}
                            </td>
                          </tr>
                        ))}
                    </tbody>
                  </table>
                </div>
              </>
            )}
            <small>
              Session only · No data rows read. Defaults, check expressions,
              index definitions and permissions are outside this comparison.
            </small>
          </>
        )}
      </dialog>
    </>
  );
}

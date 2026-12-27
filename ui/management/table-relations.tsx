import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  Code2,
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  FileCode2,
  GitFork,
  RefreshCw,
  Search,
  Table2,
  Workflow,
  X,
} from "lucide-react";
import { Api, Schema } from "./schema";

export type TablePoint = {
  table: string;
  origin: HTMLButtonElement;
  x: number;
  y: number;
};
type Actions = {
  browse: (name: string) => void;
  diagram: (name: string) => void;
  close: () => void;
};
type Edge = Schema["foreign"][number] & { child: string };

export async function visibleEdges(
  api: Api,
  current: string,
  signal: AbortSignal,
  report: (message: string) => void,
) {
  const names: string[] = await api({ op: "list" }, signal);
  if (!names.includes(current))
    throw Error("Table no longer visible. Refresh the navigator.");
  const found: Edge[] = [];
  for (const [i, child] of names.entries()) {
    signal.throwIfAborted();
    if (i % 10 === 0)
      report("Reading schema · Table " + (i + 1) + " of " + names.length);
    const schema: Schema = await api({ op: "describe", table: child }, signal);
    for (const key of schema.foreign) found.push({ ...key, child });
  }
  return found;
}

export function TableMenu({
  point,
  browse,
  diagram,
  inspect,
  integrate,
  prepare,
  close,
}: Actions & {
  point: TablePoint;
  inspect: () => void;
  integrate: () => void;
  prepare: (sql: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const { table, origin, x, y } = point;
  useLayoutEffect(() => {
    const menu = ref.current!;
    menu.style.left =
      Math.max(5, Math.min(x, innerWidth - menu.offsetWidth - 6)) + "px";
    menu.style.top =
      Math.max(5, Math.min(y, innerHeight - menu.offsetHeight - 6)) + "px";
    menu.querySelector("button")?.focus({ preventScroll: true });
    const dismiss = (e: Event) => {
      if (!menu.contains(e.target as Node)) close();
    };
    const hide = () => close();
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("scroll", dismiss, true);
    window.addEventListener("resize", hide);
    window.addEventListener("blur", hide);
    return () => {
      document.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("scroll", dismiss, true);
      window.removeEventListener("resize", hide);
      window.removeEventListener("blur", hide);
    };
  }, [point]);
  function act(fn: () => void) {
    close();
    origin.focus({ preventScroll: true });
    fn();
  }
  return (
    <div
      ref={ref}
      className="fk-menu table-menu"
      role="menu"
      aria-label="Table actions"
      onKeyDown={(e) => {
        const buttons = Array.from(e.currentTarget.querySelectorAll("button"));
        if (e.key === "Escape" || e.key === "Tab") {
          e.preventDefault();
          act(() => {});
        } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          const i = buttons.indexOf(
            document.activeElement as HTMLButtonElement,
          );
          buttons[
            (i + buttons.length + (e.key === "ArrowDown" ? 1 : -1)) %
              buttons.length
          ].focus();
        }
      }}
    >
      <div>
        <Table2 />
        {table}
      </div>
      <button role="menuitem" onClick={() => act(inspect)}>
        <GitFork />
        Dependencies &amp; relations
      </button>
      <button role="menuitem" onClick={() => act(() => diagram(table))}>
        <Workflow />
        Show in ER diagram
      </button>
      <button role="menuitem" onClick={() => act(() => browse(table))}>
        <Table2 />
        View data
      </button>
      <button
        role="menuitem"
        onClick={() =>
          act(() => prepare("SELECT * FROM " + table + " LIMIT 100;"))
        }
      >
        <FileCode2 />
        Generate SELECT
      </button>
      <button role="menuitem" onClick={() => act(integrate)}>
        <Code2 />
        Integration builder
      </button>
    </div>
  );
}

export function TableRelations({
  table,
  api,
  browse,
  diagram,
  close,
}: Actions & { table: string; api: Api }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [trail, move] = useState([table]);
  const current = trail[trail.length - 1];
  const [filter, search] = useState("");
  const [edges, setEdges] = useState<Edge[]>([]);
  const [revision, reload] = useState(0);
  const [progress, report] = useState("Reading visible tables…");
  const [error, warn] = useState("");
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    warn("");
    setEdges([]);
    report("Reading visible tables…");
    // A reference can point outside the current database. Read the session's
    // visible metadata once per dialog, independent of the navigator filter.
    (async () => {
      const found = await visibleEdges(api, current, signal, report);
      if (!signal.aborted) {
        setEdges(found);
        report("");
      }
    })().catch((e) => {
      if (!signal.aborted) {
        warn((e as Error).message);
        report("");
      }
    });
    return () => controller.abort();
  }, [revision]);
  function visit(path: string[]) {
    search("");
    move(path);
  }
  function section(incoming: boolean) {
    const related = edges.filter(
      (f) => (incoming ? f.parent : f.child) === current,
    );
    const matches = related.filter((f) =>
      [f.child, f.parent, f.name, f.col, f.target, f.action]
        .join(" ")
        .toLowerCase()
        .includes(filter.trim().toLowerCase()),
    );
    const label = incoming ? "Referenced by" : "References";
    return (
      <section aria-label={label}>
        <h3>
          {incoming ? <ArrowDownLeft /> : <ArrowUpRight />}
          {label} <span>{matches.length}</span>
        </h3>
        <p>
          {incoming
            ? "Child tables that depend on this table"
            : "Parent tables this table depends on"}
        </p>
        {!matches.length && (
          <div className="relation-empty">
            {related.length ? "No matching keys" : "No visible foreign keys"}
          </div>
        )}
        {matches.map((edge, index) => {
          const other = incoming ? edge.child : edge.parent;
          const targets = edge.target.split(",");
          return (
            <div className="relation-card" key={index}>
              <div className="relation-title">
                <Table2 />
                {other === current ? (
                  <strong>{other} · Self-reference</strong>
                ) : (
                  <button
                    className="quiet"
                    title={"Explore " + other}
                    onClick={() => visit([...trail, other])}
                  >
                    {other}
                  </button>
                )}
                <button
                  className="icon"
                  title={"View data in " + other}
                  onClick={() => {
                    close();
                    browse(other);
                  }}
                >
                  <ArrowUpRight />
                </button>
              </div>
              {edge.name && <small>{edge.name}</small>}
              {edge.col.split(",").map((col, i) => (
                <code key={i}>
                  {edge.child.split(".")[1]}.{col} → {edge.parent.split(".")[1]}
                  .{targets[i]}
                </code>
              ))}
              <div className="relation-rules">
                Delete{" "}
                <b data-action={edge.action}>{edge.action.toUpperCase()}</b>
                Update{" "}
                <b data-action={edge.update_cascade ? "cascade" : ""}>
                  {edge.update_cascade ? "CASCADE" : "RESTRICT"}
                </b>
              </div>
            </div>
          );
        })}
      </section>
    );
  }
  return (
    <dialog
      className="visual-dialog table-relations"
      ref={ref}
      aria-label="Dependencies and relations"
      onCancel={close}
    >
      <div className="relation-head">
        <GitFork />
        Dependencies &amp; relations
        <div className="spacer" />
        <button
          className="icon"
          title="Refresh dependencies"
          disabled={!!progress}
          onClick={() => reload((v) => v + 1)}
        >
          <RefreshCw />
        </button>
        <button className="icon" title="Close dependencies" onClick={close}>
          <X />
        </button>
      </div>
      <div className="relation-root">
        {trail.length > 1 && (
          <button
            className="icon"
            title={"Back to " + trail[trail.length - 2]}
            onClick={() => visit(trail.slice(0, -1))}
          >
            <ArrowLeft />
          </button>
        )}
        <Table2 />
        <h2>{current}</h2>
        <div className="spacer" />
        <button
          onClick={() => {
            close();
            diagram(current);
          }}
        >
          <Workflow />
          ER diagram
        </button>
        <button
          onClick={() => {
            close();
            browse(current);
          }}
        >
          View data
        </button>
      </div>
      <div className="searchbox">
        <Search />
        <input
          aria-label="Filter relationships"
          placeholder="Filter by table, column or constraint"
          value={filter}
          onChange={(e) => search(e.target.value)}
        />
      </div>
      {error ? (
        <p role="alert">{error}</p>
      ) : progress ? (
        <p role="status">{progress}</p>
      ) : (
        <div className="relation-columns" key={current}>
          {section(false)}
          {section(true)}
        </div>
      )}
      <small>
        Only declared foreign keys visible to your account are shown. Select a
        related table to explore its dependencies.
      </small>
    </dialog>
  );
}

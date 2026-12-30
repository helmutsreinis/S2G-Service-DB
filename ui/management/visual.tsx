import React, { useEffect, useMemo, useRef, useState } from "react";
import { Database, RefreshCw, Workflow, ListFilter } from "lucide-react";
import { Api, Catalog, OpenQuery } from "./schema";
import { Diagram } from "./diagram";
import { Builder } from "./builder";
import type { ViewAction } from "./save-view";

export function visualPage(page: string) {
  return page === "ER Diagram" || page === "Query Builder";
}

export function Visual({
  viewAction,
  diagramTarget,
  tables,
  page,
  api,
  selected,
  browse,
  navigate,
  prepare,
}: {
  diagramTarget?: { table: string };
  viewAction: ViewAction;
  tables: string[];
  page: string;
  api: Api;
  selected: string;
  browse: (s: string) => void;
  navigate: (s: string) => void;
  prepare: OpenQuery;
}) {
  const active = visualPage(page);
  const databases = useMemo(() => {
    const counts = new Map<string, number>();
    for (const t of tables) {
      const db = t.split(".")[0];
      counts.set(db, (counts.get(db) ?? 0) + 1);
    }
    return [...counts.keys()].sort((a, b) => counts.get(b)! - counts.get(a)!);
  }, [tables]);
  const [db, choose] = useState(""),
    [focus, select] = useState(""),
    [seed, build] = useState("");
  const [schema, load] = useState<Catalog>({}),
    [error, warn] = useState(""),
    [loading, wait] = useState(false),
    [revision, reload] = useState(0);
  const prev = useRef("");
  const lastTarget = useRef<typeof diagramTarget>(undefined);
  const [related, setRelated] = useState(false);
  const [instance, reset] = useState(0);
  const current = databases.includes(db) ? db : (databases[0] ?? "");
  useEffect(() => {
    if (!active) return;
    if (diagramTarget && lastTarget.current !== diagramTarget) {
      lastTarget.current = diagramTarget;
      const name = diagramTarget.table;
      choose(name.split(".")[0]);
      select(name);
      build(name);
      setRelated(true);
      reload((v) => v + 1);
      reset((v) => v + 1);
    } else if (selected && prev.current !== selected) {
      setRelated(false);
      choose(selected.split(".")[0]);
      select(selected);
      build(selected);
      reset((v) => v + 1);
    }
    prev.current = selected;
  }, [active, selected, diagramTarget]);
  const list = tables.filter((t) => t.startsWith(current + ".")).join(",");
  // The server filters both tables and foreign keys by caller permissions.
  // Issue descriptions serially to avoid competing with the session lock.
  useEffect(() => {
    if (!active || !list) return;
    const controller = new AbortController();
    const signal = controller.signal;
    wait(true);
    warn("");
    const next: Catalog = {};
    (async () => {
      try {
        for (const name of list.split(",")) {
          if (signal.aborted) return;
          next[name] = await api({ op: "describe", table: name }, signal);
        }
        if (!signal.aborted) load(next);
      } catch (e) {
        if (!signal.aborted) warn((e as Error).message);
      } finally {
        if (!signal.aborted) wait(false);
      }
    })();
    return () => controller.abort();
  }, [active, list, revision]);
  const diagram = page === "ER Diagram";
  const names = Object.keys(schema);
  const ready = list && names.join(",") === list && !error;
  const initial = schema[seed] ? seed : schema[focus] ? focus : names[0];
  return (
    <div hidden={!active} className="visual">
      <div className="visual-title">
        {diagram ? <Workflow /> : <ListFilter />}
        <h2>{page}</h2>
        <div className="divider" />
        <Database />
        <select
          value={current}
          aria-label="Diagram or builder database"
          onChange={(e) => {
            setRelated(false);
            choose(e.target.value);
            select("");
            build("");
          }}
        >
          {databases.map((d) => (
            <option key={d}>{d}</option>
          ))}
        </select>
        <button
          className="icon"
          title="Reload schema"
          disabled={loading}
          onClick={() => reload(revision + 1)}
        >
          <RefreshCw />
        </button>
        <span>
          {loading
            ? "Reading schema…"
            : list
              ? names.length + " tables"
              : "No tables"}
        </span>
      </div>
      {!list ? (
        <p className="empty">No visible tables in this session.</p>
      ) : error ? (
        <p role="alert">{error}</p>
      ) : (
        ready && (
          <div className="visual-body" key={list + "-" + revision}>
            <Diagram
              active={diagram}
              related={related}
              schema={schema}
              focus={focus}
              select={select}
              browse={browse}
              build={(name) => {
                build(name);
                reset(instance + 1);
                navigate("Query Builder");
              }}
            />
            <Builder
              viewAction={viewAction}
              key={instance}
              active={page === "Query Builder"}
              schema={schema}
              initial={initial}
              prepare={prepare}
            />
          </div>
        )
      )}
    </div>
  );
}

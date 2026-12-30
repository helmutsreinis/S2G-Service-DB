import React, {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  Activity,
  ArrowLeft,
  ArrowRight,
  ChevronRight,
  Clock,
  Database,
  List,
  Network,
  Orbit,
  Pause,
  Play,
  RefreshCw,
  Search,
  ShieldCheck,
  Table2,
  Terminal,
  X,
} from "lucide-react";
import { Api, Schema } from "./schema";
import {
  Card,
  Extra,
  Link,
  OrbitEvent,
  OrbitFeed,
  OrbitLogin,
  Selection,
  count,
  eventTitle,
  expand,
  fmt,
  label,
  ms,
  peer,
  queryCards,
  relationships,
  short,
  statement,
  withExtras,
} from "./orbit-model";
import { OrbitCanvas } from "./orbit-canvas";

export function OrbitButton({ open }: { open: () => void }) {
  return (
    <button
      className="orbit-launch"
      data-guide="mcp-orbit"
      title="Watch an MCP login in a separate window"
      onClick={open}
    >
      <Orbit />
      Open Orbit
    </button>
  );
}

// A portal keeps authentication, polling, theme and lifetime in the original
// workspace. The child needs neither a token nor its own copy of the app.
export function useOrbit(api: Api, metadata: Api) {
  const [target, setTarget] = useState<Window | null>(null);
  const [body, mount] = useState<HTMLElement | null>(null);
  const calls = useRef({ api, metadata });
  calls.current = { api, metadata };
  const open = () => {
    if (target && !target.closed) {
      target.focus();
      return;
    }
    const child = window.open(
      "",
      "PulseOrbit-" + crypto.randomUUID(),
      "popup,width=1450,height=920,resizable=yes",
    );
    setTarget(child ?? window);
  };
  function close() {
    setTarget(null);
    mount(null);
  }
  useEffect(() => {
    if (!target) return;
    if (target === window) {
      mount(document.body);
      return;
    }
    let ready = false;
    const sync = () => {
      target.document.documentElement.dataset.theme =
        document.documentElement.dataset.theme || "dark";
    };
    const observer = new MutationObserver(sync);
    const setup = () => {
      const doc = target.document;
      if (!doc.body || ready) return;
      ready = true;
      doc.title = "MCP Orbit · PulseDB Studio";
      const css = doc.createElement("link");
      css.rel = "stylesheet";
      css.href = new URL("/style.css", location.origin).href;
      doc.head.append(css);
      const icon = doc.createElement("link");
      icon.rel = "icon";
      icon.href = new URL("/flash.svg", location.origin).href;
      doc.head.append(icon);
      sync();
      observer.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-theme"],
      });
      mount(doc.body);
    };
    const dispose = () => {
      if (!target.closed) target.close();
    };
    const check = window.setInterval(() => {
      if (target.closed) close();
      else if (!ready) setup();
    }, 300);
    setup();
    window.addEventListener("pagehide", dispose);
    window.addEventListener("studio-disconnect", dispose);
    return () => {
      window.clearInterval(check);
      observer.disconnect();
      window.removeEventListener("pagehide", dispose);
      window.removeEventListener("studio-disconnect", dispose);
      dispose();
    };
  }, [target]);
  return {
    open,
    view:
      target && body
        ? createPortal(
            <Monitor
              calls={calls}
              close={close}
              embedded={target === window}
            />,
            body,
          )
        : null,
  };
}

type Calls = React.RefObject<{ api: Api; metadata: Api }>;
function useFeed(calls: Calls) {
  const [session, choose] = useState<number>();
  const [sessions, list] = useState<OrbitLogin[]>([]);
  const [events, setEvents] = useState<OrbitEvent[]>([]);
  const [status, setStatus] = useState("Connecting");
  const [error, warn] = useState("");
  const [retry, again] = useState(0);
  const [truncated, limit] = useState(false);
  useEffect(() => {
    let stopped = false,
      timer: number,
      controller: AbortController,
      revision: number | undefined;
    setEvents([]);
    warn("");
    setStatus("Connecting");
    async function poll() {
      controller = new AbortController();
      const abort = window.setTimeout(() => controller.abort(), 9000);
      try {
        const reply: OrbitFeed = await calls.current.api(
          { op: "sessions", orbit: true, session, revision },
          controller.signal,
        );
        if (stopped) return;
        if (!Array.isArray(reply.sessions) || !("revision" in reply)) {
          list([]);
          setStatus("Unavailable");
          warn("Update the PulseDB server to a build with MCP Orbit.");
          return;
        }
        const items = reply.sessions;
        // Avoid reconciling a large catalog every time an idle login is polled.
        list((old) =>
          old.length === items.length &&
          old.every(
            (s, i) =>
              s.id === items[i].id &&
              s.calls === items[i].calls &&
              s.login === items[i].login,
          )
            ? old
            : items,
        );
        limit(reply.truncated);
        warn("");
        if (!session && items.length) {
          choose(items.reduce((a, b) => (a.last >= b.last ? a : b)).id);
          return;
        }
        if (!session || !items.some((s) => s.id === session)) {
          setEvents((old) => (old.length ? [] : old));
          revision = undefined;
          setStatus(session ? "Login ended" : "Listening");
        } else {
          if (reply.events) setEvents(reply.events);
          revision = reply.revision ?? undefined;
          setStatus("Live");
        }
      } catch (e: any) {
        if (stopped) return;
        setStatus("Unavailable");
        // Discard the previous snapshot on access loss, including any pinned item.
        setEvents([]);
        list([]);
        revision = undefined;
        warn(
          e.code === "DENIED"
            ? "MCP Orbit requires an administrator signed in to Studio."
            : controller.signal.aborted
              ? "Session monitoring timed out."
              : e.message,
        );
        if (["DENIED", "HTTP_401", "INVALID"].includes(e.code)) return;
      } finally {
        window.clearTimeout(abort);
      }
      if (!stopped) timer = window.setTimeout(poll, session ? 750 : 1200);
    }
    void poll();
    return () => {
      stopped = true;
      controller?.abort();
      window.clearTimeout(timer);
    };
  }, [session, retry]);
  return {
    session,
    select: (id?: number) => {
      if (session !== id) {
        setEvents([]);
        choose(id);
      }
    },
    sessions,
    events,
    status,
    error,
    truncated,
    reload: () => again((i) => i + 1),
  };
}

type TableInfo = { fields: string[]; links: Link[] };
function useCatalog(calls: Calls, scope: string, refresh: number) {
  const [data, load] = useState<Record<string, TableInfo>>({});
  const [error, warn] = useState("");
  const [pending, wait] = useState(false);
  useEffect(() => {
    load({});
    warn("");
    wait(false);
    if (!scope) return;
    const controller = new AbortController(),
      signal = controller.signal;
    const api = (q: object) => calls.current.metadata(q, signal);
    wait(true);
    (async () => {
      try {
        const tables: string[] = await api({ op: "list" });
        if (signal.aborted) return;
        const visible = tables.filter((t) =>
          scope.split(",").includes(t.split(".")[0]),
        );
        const next: Record<string, TableInfo> = {};
        for (const table of visible) next[table] = { fields: [], links: [] };
        load({ ...next });
        // Like the ER diagram, only read authorized metadata, sequentially.
        for (const [i, table] of visible.entries()) {
          if (signal.aborted) return;
          const schema: Schema = await api({ op: "describe", table });
          if (signal.aborted) return;
          next[table] = {
            fields: Object.keys(schema.fields),
            links: schema.foreign.map((l) => ({ ...l, child: table })),
          };
          if (i % 16 === 15) load({ ...next });
        }
        if (!signal.aborted) load(next);
      } catch (e: any) {
        if (!signal.aborted) {
          warn(e.message);
          load({});
        }
      } finally {
        if (!signal.aborted) wait(false);
      }
    })();
    return () => controller.abort();
  }, [scope, refresh]);
  const links = useMemo(
    () => Object.values(data).flatMap((d) => d.links),
    [data],
  );
  const byTable = useMemo(() => relationships(links), [links]);
  return { data, links, byTable, error, pending };
}
type Catalog = ReturnType<typeof useCatalog>;

function Monitor({
  calls,
  close,
  embedded,
}: {
  calls: Calls;
  close: () => void;
  embedded: boolean;
}) {
  const feed = useFeed(calls);
  const [pin, select] = useState<OrbitEvent>();
  const [paused, pause] = useState(
    () => matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  const [pane, toggle] = useState("");
  const [refresh, update] = useState(0);
  const [search, filter] = useState("");
  const login = feed.sessions.find((s) => s.id === feed.session);
  const latest = feed.events[0];
  const current =
    latest && pin ? (feed.events.find((e) => e.id === pin.id) ?? pin) : latest;
  const scope = [...new Set(current?.sources.map((s) => s.table.split(".")[0]))]
    .sort()
    .join(",");
  const catalog = useCatalog(calls, scope, refresh);
  useEffect(() => {
    if (!latest) select(undefined);
  }, [latest?.id]);
  useEffect(() => {
    filter("");
  }, [scope]);
  const title = !latest
    ? feed.status === "Login ended"
      ? "This MCP login has ended"
      : feed.status === "Connecting"
        ? "Connecting to Studio…"
        : "Waiting for an MCP call"
    : null;
  return (
    <div
      className={
        "orbit-view" + (paused ? " still" : "") + (embedded ? " embedded" : "")
      }
      data-pane={pane}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          if (pane) toggle("");
          else if (embedded) close();
        }
      }}
    >
      <div className="oc-header">
        <h2>
          <Orbit />
          MCP Orbit
        </h2>
        <span className="oc-status" data-live={!!login && !feed.error}>
          {feed.status}
        </span>
        <select
          aria-label="MCP session"
          value={login?.id ?? ""}
          onChange={(e) => {
            select(undefined);
            feed.select(+e.target.value || undefined);
          }}
        >
          {!login && (
            <option value="">
              {feed.session ? "Choose another login" : "Waiting for a session"}
            </option>
          )}
          {feed.sessions.map((s) => (
            <option key={s.id} value={s.id}>
              {s.user} · #{s.id} ·{" "}
              {new Date(s.login * 1000).toLocaleTimeString()}
            </option>
          ))}
        </select>
        <div className="spacer" />
        {pin && (
          <button className="primary" onClick={() => select(undefined)}>
            <Play />
            Follow live
          </button>
        )}
        <button
          className="oc-drawer"
          onClick={() => toggle(pane === "tables" ? "" : "tables")}
        >
          <Database />
          Tables
        </button>
        <button
          className="oc-drawer"
          onClick={() => toggle(pane === "activity" ? "" : "activity")}
        >
          <List />
          Activity
        </button>
        <button
          className="icon"
          title={paused ? "Animate paths" : "Pause motion"}
          onClick={() => pause(!paused)}
        >
          {paused ? <Play /> : <Pause />}
        </button>
        <button
          className="icon"
          title="Refresh session and schema"
          onClick={() => {
            feed.reload();
            update((i) => i + 1);
            select(undefined);
          }}
        >
          <RefreshCw />
        </button>
        <button className="icon" title="Close Orbit" onClick={close}>
          <X />
        </button>
      </div>
      {current && login ? (
        <SessionView
          key={login.id + ":" + current.id}
          event={current}
          pinned={!!pin}
          events={feed.events}
          select={(event) => {
            select(event);
            toggle("");
          }}
          catalog={catalog}
          scope={scope}
          search={search}
          filter={filter}
          hide={() => toggle("")}
        />
      ) : (
        <div className="oc-wait">
          <div>
            <Network />
            <h2>{feed.error || title}</h2>
            {!feed.error && (
              <p>
                {feed.session
                  ? "Select another active MCP login above, or listen for the next one."
                  : "Connect your MCP client to this Studio workspace. Run a SELECT or list tables to see the first call here."}
              </p>
            )}
            {feed.session && !login && (
              <button onClick={() => feed.select(undefined)}>
                Listen for a session
              </button>
            )}
            {feed.error && <button onClick={feed.reload}>Retry</button>}
          </div>
        </div>
      )}
      <div className="oc-foot">
        <span>
          <ShieldCheck />
          Admin · Read-only monitor
        </span>
        <span>
          {feed.truncated
            ? "Session list limited"
            : pin
              ? "Inspecting a past call · New activity still arrives"
              : "Following this login · Latest 64 calls"}
        </span>
        <div className="spacer" />
        <span>SQL values masked · No result records</span>
      </div>
    </div>
  );
}

type SessionProps = {
  event: OrbitEvent;
  pinned: boolean;
  events: OrbitEvent[];
  select: (e?: OrbitEvent) => void;
  catalog: Catalog;
  scope: string;
  search: string;
  filter: (s: string) => void;
  hide: () => void;
};
function SessionView({
  event: e,
  pinned,
  events,
  select,
  catalog,
  scope,
  search,
  filter,
  hide,
}: SessionProps) {
  const query = useMemo(() => queryCards(e.sources), [e.sources]);
  const [extras, setExtras] = useState<Extra[]>([]);
  const [target, setTarget] = useState<Selection | undefined>(query.cards[0]);
  const [tip, hint] = useState("");
  const diagram = useMemo(
    () => withExtras(query, extras, catalog.byTable),
    [query, extras, catalog.byTable],
  );
  const card = diagram.cards.find((n) => n.id === target?.id);
  const source = card?.source;
  const active = target?.table || "";
  const related = catalog.byTable.get(active) ?? [];
  const tableInfo = catalog.data[active];
  const views = query.cards
    .map((c) => c.table)
    .filter((t) => !Object.hasOwn(catalog.data, t));
  const tables = Array.from(
    new Set([...Object.keys(catalog.data), ...views]),
  ).sort();
  const q = search.toLowerCase().trim();
  const filtered = tables.filter(
    (t) =>
      !q || t.includes(q) || catalog.data[t]?.fields.some((f) => f.includes(q)),
  );
  const choose = (selection: Selection) => {
    setTarget(
      selection.id
        ? selection
        : (diagram.cards.find((n) => n.table === selection.table) ?? selection),
    );
    hint("");
  };
  const add = (selection: Selection, d: -1 | 1) => {
    choose(selection);
    const more = expand(diagram.cards, catalog.byTable, selection, d);
    if (!more.length) {
      hint(
        catalog.pending
          ? "Still reading relationships…"
          : selection.id
            ? "No additional related tables"
            : "No declared path to this table",
      );
      return;
    }
    setExtras((old) => old.concat(more));
    if (!selection.id) setTarget({ ...selection, id: "x:" + selection.table });
    hint(
      count(more.length, "table") +
        " added " +
        (d < 0 ? "left" : "right") +
        " · SQL unchanged",
    );
    hide();
  };
  const loading = e.state === "running",
    failed = e.state === "failed";
  const rows =
    e.total != null
      ? count(e.total, "row") + " counted"
      : e.rows != null
        ? count(e.rows, e.op === "list_tables" ? "table" : "result row")
        : null;
  const meta = e.sql
    ? null
    : eventTitle(e) + (e.sources.length ? " · " + e.sources[0].table : "");
  return (
    <div className="oc-work">
      <div className="oc-catalog">
        <div className="oc-label">
          <Database />
          Tables <span>{filtered.length}</span>
          <button className="oc-drawer icon" title="Hide tables" onClick={hide}>
            <X />
          </button>
        </div>
        <label className="oc-search">
          <Search />
          <input
            placeholder="Find tables or columns"
            aria-label="Find tables or columns"
            type="search"
            value={search}
            onChange={(ev) => filter(ev.target.value)}
          />
        </label>
        <div className="oc-list">
          {filtered.map((t) => (
            <button
              key={t}
              title={t}
              aria-pressed={t === active}
              data-query={query.cards.some((n) => n.table === t)}
              onClick={() => choose({ table: t })}
            >
              <Table2 />
              <span>{scope.includes(",") ? t : short(t)}</span>
              <small>{catalog.data[t]?.fields.length || "·"}</small>
            </button>
          ))}
          {!filtered.length && (
            <p>{q ? "No matching tables" : "No tables in this request"}</p>
          )}
        </div>
        <div className="oc-selection">
          <strong>{active ? short(active) : "Select a table"}</strong>
          <div>
            {tableInfo
              ? count(tableInfo.fields.length, "column") +
                " · " +
                count(related.length, "link")
              : active || "Waiting for a statement"}
          </div>
          {target && (
            <div className="oc-actions">
              <button
                title="Expand to the left"
                disabled={!related.length}
                onClick={() => add(target, -1)}
              >
                <ArrowLeft />
              </button>
              <button disabled={!related.length} onClick={() => add(target, 1)}>
                {card ? "Explore links" : "Show connection"}
                <ArrowRight />
              </button>
            </div>
          )}
          {catalog.error && <p role="alert">{catalog.error}</p>}
        </div>
      </div>
      <div className="oc-center">
        <div className="oc-overview">
          <Network />
          <strong>{eventTitle(e)}</strong>
          <span>
            {scope || "MCP"} · {count(e.sources.length, "source")}
          </span>
          <div className="spacer" />
          {pinned && <strong>Paused on call #{e.id}</strong>}
          <span className="oc-legend">
            <i />
            Inner
            <i />
            Left
            <i />
            No match
            <i />
            Schema only
          </span>
        </div>
        {query.cards.length ? (
          <OrbitCanvas
            query={query}
            diagram={diagram}
            selected={card?.id}
            tip={tip}
            inspect={choose}
            add={add}
            total={e.total}
            reading={loading}
            sql={!!e.sql}
            clear={() => {
              setExtras([]);
              choose(query.cards[0]);
            }}
          />
        ) : (
          <div className="oc-wait">
            <div>
              <Activity />
              <h2>{meta || "No mapped tables"}</h2>
              <p>
                {e.op === "list_tables"
                  ? "The client requested the catalog. A query will draw its table relationships here."
                  : "This call has no visible table references."}
              </p>
            </div>
          </div>
        )}
        <SQL event={e} selected={card} meta={meta} />
        <div className="oc-result" aria-live="polite">
          <strong data-state={e.state}>
            {failed ? "Failed" : loading ? "Running" : rows || "Completed"}
          </strong>
          {e.total != null &&
            e.sources
              .filter((s) => s.matches !== null)
              .map((s) => (
                <span key={s.alias}>
                  {s.alias} · {fmt(s.matches!)} matched
                </span>
              ))}
          {e.partial && <span>Partial map · See SQL for all sources</span>}
          <div className="spacer" />
          <Clock />
          {ms(e.ms)}
        </div>
      </div>
      <div className="oc-side">
        <div className="oc-label">
          <Activity />
          Session activity<span>{events.length}</span>
          <button
            className="oc-drawer icon"
            title="Hide activity"
            onClick={hide}
          >
            <X />
          </button>
        </div>
        <div className="oc-events">
          {events.map((item) => (
            <button
              key={item.id}
              aria-pressed={item.id === e.id}
              data-state={item.state}
              onClick={() => select(item === events[0] ? undefined : item)}
            >
              <span>
                <strong>{eventTitle(item)}</strong>
                <time>{new Date(item.at).toLocaleTimeString()}</time>
              </span>
              <span>
                {item.sources.length
                  ? short(item.sources[0].table) +
                    (item.sources.length > 1
                      ? " + " + (item.sources.length - 1)
                      : "")
                  : "MCP"}{" "}
                ·{" "}
                {item.state === "done"
                  ? item.total != null
                    ? count(item.total, "row") + " counted"
                    : item.rows != null
                      ? count(item.rows, "row")
                      : "Completed"
                  : item.state}
              </span>
            </button>
          ))}
        </div>
        <div className="oc-detail">
          <div className="oc-label">
            <Table2 />
            {source ? "In this statement" : "Schema only"}
          </div>
          {target && (
            <>
              <strong>{active}</strong>
              <p>
                {!source
                  ? "Extra tables do not change the query or its result."
                  : !e.sql
                    ? "This tool references the selected table."
                    : !source.on
                      ? "The FROM clause starts here. Follow the lines to see which tables the query joins."
                      : source.left
                        ? "LEFT JOIN keeps rows from the left. Columns on this side are null where there is no match."
                        : "INNER JOIN keeps only combinations that match both sides."}
              </p>
              {source?.matches != null && (
                <div className="oc-highlight">
                  {fmt(source.matches)} matched{" "}
                  {e.total != null && e.total >= source.matches
                    ? " · " + fmt(e.total - source.matches) + " null"
                    : ""}
                </div>
              )}
              {source &&
                query.edges
                  .filter((l) => l.from === card?.id || l.to === card?.id)
                  .map((l) => (
                    <div key={l.to} className="oc-condition">
                      {l.label}
                    </div>
                  ))}
              <h3>
                {catalog.pending
                  ? "Reading links…"
                  : count(related.length, "declared link")}
              </h3>
              {related.map((link, i) => (
                <button
                  key={i}
                  title={"On delete · " + link.action}
                  onClick={() => choose({ table: peer(link, active) })}
                >
                  {label(link)}
                  <ChevronRight />
                </button>
              ))}
            </>
          )}
        </div>
      </div>
    </div>
  );
}

function SQL({
  event,
  selected,
  meta,
}: {
  event: OrbitEvent;
  selected?: Card;
  meta: string | null;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const lines = event.sql
    ? statement(event.sql)
    : [meta || "No SQL preview available"];
  let index = -1;
  useLayoutEffect(() => {
    const box = ref.current!;
    const line =
      box.querySelector<HTMLElement>(
        selected?.index === 0 ? ".oc-filter" : ".oc-selected",
      ) ?? box.querySelector<HTMLElement>(".oc-selected");
    if (line) line.scrollIntoView({ block: "nearest" });
  }, [event.id, selected?.id]);
  return (
    <div className="oc-sql">
      <div className="oc-label">
        <Terminal />
        {event.sql ? "Statement" : "Tool call"}
        <span>
          {event.sql?.endsWith("…")
            ? "Preview shortened"
            : event.sql
              ? "Values masked"
              : "MCP"}
        </span>
      </div>
      <div ref={ref} className="oc-lines" tabIndex={0}>
        {lines.map((l, i) => {
          const from = /^(FROM|(?:INNER |LEFT )?JOIN) /.test(l);
          if (from) index++;
          const active = from && index === selected?.index;
          return (
            <div
              key={i}
              className={
                active
                  ? "oc-selected"
                  : l.startsWith("WHERE ")
                    ? "oc-filter"
                    : ""
              }
            >
              <span>{i + 1}</span>
              <span>{l}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

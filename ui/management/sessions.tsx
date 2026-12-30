import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  CirclePause,
  Clock,
  Database,
  Network,
  Play,
  RefreshCw,
  Search,
  Users,
  X,
} from "lucide-react";
import { Api } from "./schema";
import { OrbitButton } from "./orbit";

type Query = {
  id: number;
  operation: string;
  sql?: string;
  elapsed_ms: number;
  agent?: boolean;
  cancellable?: boolean;
  wait?: { kind: string; ms: number; blocker?: [number, number] };
};
export type Session = {
  id: number;
  user: string;
  database: string;
  source: string;
  login: number;
  self: boolean;
  commands: number;
  requests: Query[];
  last_query?: Query & { ended: number; success: boolean };
  idle_ms: number | null;
  transaction_ms: number | null;
  rollback_required: boolean;
};
type Report = { sessions: Session[]; truncated: boolean };

function duration(ms: number | null) {
  if (ms === null) return "—";
  if (ms < 1000) return ms + " ms";
  if (ms < 60000) return (ms / 1000).toFixed(1) + " s";
  return Math.floor(ms / 60000) + "m " + Math.floor((ms % 60000) / 1000) + "s";
}
const status = (s: Session) =>
  s.requests.length
    ? "Running"
    : s.rollback_required
      ? "Rollback required"
      : s.transaction_ms !== null
        ? "Idle in transaction"
        : "Idle";
function preview(s: Session) {
  const current = s.requests[0];
  return current ? current.sql || current.operation : s.last_query?.sql;
}
const localTime = (s: number) => new Date(s * 1000).toLocaleTimeString();

export function Sessions({ api, close, orbit }: { api: Api; close?: () => void; orbit: () => void }) {
  const [history, record] = useState<
    { at: string; running: number; waiting: number; idleTx: number }[]
  >([]);
  const [threshold, limit] = useState(30);
  const [diagnostics, capture] = useState("");
  const [report, set] = useState<Report>(),
    [stamp, time] = useState("");
  const [paused, pause] = useState(false),
    [hidden, hide] = useState(document.hidden);
  const [interval, rate] = useState(2),
    [reload, retry] = useState(0),
    [error, warn] = useState("");
  const [filter, search] = useState(""),
    [mode, choose] = useState("All"),
    [selected, select] = useState<number>();
  const poll = useRef(api);
  poll.current = api;
  useEffect(() => {
    const onVisibility = () => hide(document.hidden);
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);
  useEffect(() => {
    if (hidden || paused) return;
    let stopped = false,
      timer: number,
      controller: AbortController;
    async function tick() {
      controller = new AbortController();
      const timeout = window.setTimeout(() => controller.abort(), 10000);
      try {
        const data: Report = await poll.current(
          { op: "sessions" },
          controller.signal,
        );
        if (stopped) return;
        if (!Array.isArray(data?.sessions))
          throw Error("Update the server to enable sessions.");
        set(data);
        const at = new Date();
        record((old) => [
          ...old.slice(-59),
          {
            at: at.toISOString(),
            running: data.sessions.reduce((n, s) => n + s.requests.length, 0),
            waiting: data.sessions.reduce(
              (n, s) => n + s.requests.filter((q) => q.wait).length,
              0,
            ),
            idleTx: data.sessions.filter(
              (s) => s.transaction_ms !== null && !s.requests.length,
            ).length,
          },
        ]);
        time(at.toLocaleTimeString());
        warn("");
      } catch (e) {
        if (stopped) return;
        const failure = e as Error & { code?: string };
        if (
          failure.code === "DENIED" ||
          failure.code === "HTTP_401" ||
          failure.code === "INVALID"
        ) {
          set(undefined);
          record([]);
          capture("");
          time("");
          pause(true);
          warn(
            failure.code === "DENIED"
              ? "Session activity requires administrator access and a server with session monitoring enabled."
              : failure.message,
          );
          return;
        }
        warn(
          controller.signal.aborted ? "Request timed out." : failure.message,
        );
      } finally {
        clearTimeout(timeout);
      }
      if (!stopped) timer = window.setTimeout(tick, interval * 1000);
    }
    void tick();
    return () => {
      stopped = true;
      clearTimeout(timer);
      controller?.abort();
    };
  }, [paused, hidden, interval, reload]);
  const sessions = report?.sessions ?? [];
  const slow = (s: Session) =>
    s.requests.some((q) => q.elapsed_ms >= threshold * 1000);
  const held = (s: Session) => s.transaction_ms !== null && !s.requests.length;
  const peak = Math.max(1, ...history.map((p) => p.running + p.idleTx));
  const rows = sessions
    .filter(
      (s) =>
        (mode === "All" ||
          (mode === "Long running" && slow(s)) ||
          (mode === "Idle in transaction" && held(s)) ||
          (mode === "Rollback required" && s.rollback_required) ||
          (mode === "Waiting" && s.requests.some((q) => q.wait)) ||
          (mode === "Blocking" &&
            sessions.some((x) =>
              x.requests.some((q) => q.wait?.blocker?.[0] === s.id),
            )) ||
          (mode === "Running" && s.requests.length) ||
          (mode === "Transactions" && s.transaction_ms !== null) ||
          (mode === "Idle" && !s.requests.length)) &&
        [
          s.id,
          s.user,
          s.source,
          s.database,
          preview(s),
          ...s.requests.map((q) => q.sql),
        ]
          .join(" ")
          .toLowerCase()
          .includes(filter.trim().toLowerCase()),
    )
    .sort(
      (a, b) =>
        (mode === "Idle in transaction" || mode === "Transactions"
          ? (b.transaction_ms ?? 0) - (a.transaction_ms ?? 0)
          : 0) ||
        Number(!!b.requests.length) - Number(!!a.requests.length) ||
        (b.requests[0]?.elapsed_ms ?? 0) - (a.requests[0]?.elapsed_ms ?? 0) ||
        a.id - b.id,
    );
  const [notice, notify] = useState(""),
    [pending, busy] = useState(false);
  async function intervene(s: Session, q?: Query) {
    if (
      pending ||
      s.self ||
      !window.confirm(
        `${q ? "Kill query " + q.id + " on" : "Disconnect"} session #${s.id} (${s.user})? Uncommitted work can be lost. Writes already admitted to persistence will finish.`,
      )
    )
      return;
    busy(true);
    notify("");
    try {
      const r = await api({
        op: q ? "kill_query" : "disconnect_session",
        session: s.id,
        query: q?.id,
      });
      notify(
        q
          ? r.cancelled
            ? "Cancellation accepted."
            : "Already finished or past cancellation."
          : "Session disconnected.",
      );
      pause(false);
      retry((i) => i + 1);
    } catch (e: any) {
      notify(e.message);
    } finally {
      busy(false);
    }
  }
  function jump(id: number) {
    search("");
    choose("All");
    select(id);
  }
  function snapshot() {
    // Explicit allowlist keeps SQL, parameter values and future response fields out of support exports.
    capture(
      JSON.stringify(
        {
          captured: history.at(-1)?.at,
          truncated: report?.truncated,
          scope: "filtered sessions, global samples",
          history,
          sessions: rows.map((s) => ({
            id: s.id,
            user: s.user,
            source: s.source,
            database: s.database,
            login: s.login,
            transaction_ms: s.transaction_ms,
            idle_ms: s.idle_ms,
            rollback_required: s.rollback_required,
            requests: s.requests.map((q) => ({
              id: q.id,
              operation: q.operation,
              elapsed_ms: q.elapsed_ms,
              wait: q.wait,
            })),
          })),
        },
        null,
        2,
      ),
    );
  }
  const focus = rows.find((s) => s.id === selected) ?? rows[0];
  return (
    <div className={"sessions" + (close ? " dock" : "")}>
      <div className="session-head">
        <h2>
          <Activity />
          Live sessions
        </h2>
        <OrbitButton open={orbit}/>
        <span className={!paused && !error && !hidden ? "mint" : ""}>
          {error
            ? "Unavailable"
            : paused || hidden
              ? "Paused"
              : report
                ? "Live"
                : "Connecting…"}{" "}
          {stamp}
        </span>
        <div className="spacer" />
        <select
          aria-label="Session interval"
          value={interval}
          onChange={(e) => rate(+e.target.value)}
        >
          {[1, 2, 5, 10].map((n) => (
            <option key={n} value={n}>
              {n} s
            </option>
          ))}
        </select>
        <button
          className="icon"
          title={paused ? "Resume sessions" : "Pause sessions"}
          onClick={() => pause(!paused)}
        >
          {paused ? <Play /> : <CirclePause />}
        </button>
        <button
          className="icon"
          title="Refresh sessions"
          onClick={() => {
            pause(false);
            retry((n) => n + 1);
          }}
        >
          <RefreshCw />
        </button>
        {close && (
          <button className="icon" title="Close live sessions" onClick={close}>
            <X />
          </button>
        )}
      </div>
      {error && (
        <p role="alert">
          {error} {stamp && "Showing the last successful sample."}
        </p>
      )}
      {report && (
        <>
          <div className="session-counts">
            <span>
              <Users />
              Logins<b>{sessions.length}</b>
            </span>
            <span>
              <Network />
              Users<b>{new Set(sessions.map((s) => s.user)).size}</b>
            </span>
            <span>
              <Activity />
              Running
              <b>{sessions.reduce((n, s) => n + s.requests.length, 0)}</b>
            </span>
            <span>
              <Database />
              Open transactions
              <b>{sessions.filter((s) => s.transaction_ms !== null).length}</b>
            </span>
          </div>
          {report.truncated && <p>Showing only the first 512 sessions.</p>}
          {!close && (
            <div className="session-trend">
              <div className="trend-label">
                <strong>Recent activity</strong>
                <small>{history.length} / 60 samples</small>
              </div>
              <div className="trend-bars" aria-label="Recent activity samples">
                {history
                  .slice()
                  .reverse()
                  .map((p) => (
                    <div
                      key={p.at}
                      title={
                        new Date(p.at).toLocaleTimeString() +
                        " · " +
                        p.running +
                        " running · " +
                        p.waiting +
                        " waiting · " +
                        p.idleTx +
                        " idle in transaction"
                      }
                    >
                      <i
                        style={{
                          height: ((p.running - p.waiting) * 100) / peak + "%",
                        }}
                      />
                      <i style={{ height: (p.waiting * 100) / peak + "%" }} />
                      <i style={{ height: (p.idleTx * 100) / peak + "%" }} />
                    </div>
                  ))}
              </div>
              <div className="trend-legend">
                <span>Running</span>
                <span>Waiting</span>
                <span>Idle transaction</span>
              </div>
            </div>
          )}
          <div className="session-filter">
            <div className="searchbox">
              <Search />
              <input
                placeholder="Filter user, database or SQL"
                aria-label="Filter sessions"
                value={filter}
                onChange={(e) => search(e.target.value)}
              />
            </div>
            <select
              aria-label="Session state"
              value={mode}
              onChange={(e) => choose(e.target.value)}
            >
              {[
                "All",
                "Running",
                "Long running",
                "Idle in transaction",
                "Rollback required",
                "Waiting",
                "Blocking",
                "Idle",
                "Transactions",
              ].map((m) => (
                <option key={m}>{m}</option>
              ))}
            </select>
            <select
              aria-label="Slow query threshold"
              title="Long running threshold"
              value={threshold}
              onChange={(e) => limit(+e.target.value)}
            >
              {[1, 5, 10, 30, 60, 300].map((t) => (
                <option value={t} key={t}>
                  Slow ≥ {t}s
                </option>
              ))}
            </select>
            <button
              className="quiet"
              onClick={() =>
                choose(mode === "Long running" ? "All" : "Long running")
              }
            >
              Slow · {sessions.filter(slow).length}
            </button>
            <button
              className="quiet"
              onClick={() =>
                choose(
                  mode === "Idle in transaction"
                    ? "All"
                    : "Idle in transaction",
                )
              }
            >
              Idle transactions · {sessions.filter(held).length}
            </button>
            <button onClick={snapshot}>Capture diagnostics</button>
          </div>
          {diagnostics && (
            <div className="session-capture">
              <strong>Frozen snapshot</strong> · Filtered logins and recent
              totals. Includes usernames and database names. SQL text omitted.
              <textarea
                readOnly
                aria-label="Session diagnostics"
                value={diagnostics}
                onFocus={(e) => e.target.select()}
              />
              <button
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(diagnostics);
                    notify("Diagnostics copied.");
                  } catch {
                    notify("Select the snapshot text and press Ctrl+C.");
                  }
                }}
              >
                Copy JSON
              </button>
              <button className="quiet" onClick={() => capture("")}>
                Dismiss snapshot
              </button>
            </div>
          )}
          <div className="session-table">
            <table>
              <thead>
                <tr>
                  {[
                    "ID",
                    "Login",
                    "State",
                    "Elapsed",
                    "Transaction age",
                    "Database",
                    "Client",
                    "Current / last SQL",
                  ].map((h) => (
                    <th key={h}>{h}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.map((s) => (
                  <tr
                    key={s.id}
                    aria-selected={s.id === focus?.id}
                    onClick={() => select(s.id)}
                  >
                    <td>{s.id}</td>
                    <td>
                      <button className="quiet" onFocus={() => select(s.id)}>
                        {s.user}
                        {s.self && <small>You</small>}
                      </button>
                    </td>
                    <td
                      className={
                        s.requests.length
                          ? "mint"
                          : s.transaction_ms !== null
                            ? "gold"
                            : ""
                      }
                    >
                      {s.requests.some((q) => q.wait) ? "Waiting" : status(s)}
                      {s.requests
                        .filter((q) => q.wait?.blocker)
                        .map((q) => (
                          <small key={q.id}> by #{q.wait!.blocker![0]}</small>
                        ))}
                    </td>
                    <td className={slow(s) ? "gold" : ""}>
                      {duration(s.requests[0]?.elapsed_ms ?? s.idle_ms)}
                      {slow(s) && " · Slow"}
                    </td>
                    <td className={held(s) ? "gold" : ""}>
                      {duration(s.transaction_ms)}
                    </td>
                    <td>{s.database || "—"}</td>
                    <td>{s.source}</td>
                    <td>
                      <code>{preview(s) || "—"}</code>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!rows.length && <p>No matching sessions</p>}
          </div>
          {notice && <p role="status">{notice}</p>}
          {focus && (
            <div className="session-detail">
              <h3>
                #{focus.id} · {focus.user}{" "}
                <small>
                  {focus.source} · {focus.database || "No default database"}
                </small>
              </h3>
              <div>
                {!focus.self && (
                  <button
                    disabled={pending}
                    className="delete-text"
                    onClick={() => intervene(focus)}
                  >
                    Disconnect session
                  </button>
                )}
                <Clock />
                Signed in {new Date(focus.login * 1000).toLocaleString()} ·{" "}
                {focus.commands} commands
                {focus.transaction_ms !== null && (
                  <span className="gold">
                    Transaction · {duration(focus.transaction_ms)}
                  </span>
                )}
              </div>
              {focus.requests.map((q) => (
                <React.Fragment key={q.id}>
                  <h4 className="mint">
                    Running · {q.operation} · {duration(q.elapsed_ms)}{" "}
                    {q.agent ? " · Agent" : ""}
                    {!focus.self && q.cancellable && (
                      <button
                        className="delete-text"
                        disabled={pending}
                        onClick={() => intervene(focus, q)}
                      >
                        Kill query #{q.id}
                      </button>
                    )}
                  </h4>
                  {q.wait && (
                    <div className="gold">
                      {q.wait.kind} · {duration(q.wait.ms)}{" "}
                      {q.wait.blocker && (
                        <button onClick={() => jump(q.wait!.blocker![0])}>
                          Waiting for #{q.wait.blocker[0]} · query{" "}
                          {q.wait.blocker[1]}
                        </button>
                      )}
                    </div>
                  )}
                  {sessions.flatMap((s) =>
                    s.requests
                      .filter(
                        (r) =>
                          r.wait?.blocker?.[0] === focus.id &&
                          r.wait.blocker[1] === q.id,
                      )
                      .map((r) => (
                        <button
                          key={s.id + "." + r.id}
                          onClick={() => jump(s.id)}
                        >
                          Blocking #{s.id} · query {r.id}
                        </button>
                      )),
                  )}
                  <pre>{q.sql || "No SQL preview for this operation"}</pre>
                </React.Fragment>
              ))}
              {focus.last_query && (
                <>
                  <h4>
                    Last SQL ·{" "}
                    {focus.last_query.success ? "Completed" : "Failed"} at{" "}
                    {localTime(focus.last_query.ended)} ·{" "}
                    {duration(focus.last_query.elapsed_ms)}
                  </h4>
                  <pre>{focus.last_query.sql}</pre>
                </>
              )}
              {!focus.requests.length && !focus.last_query && (
                <p>No SQL preview available for this login.</p>
              )}
            </div>
          )}
          <small>
            Waits cover group commits and migrations. SQL previews mask values.
            Short requests can finish between samples.
          </small>
        </>
      )}
    </div>
  );
}

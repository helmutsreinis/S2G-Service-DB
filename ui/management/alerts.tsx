import React, { useEffect, useRef, useState } from "react";
import { Bell, BellRing, X } from "lucide-react";
import type { Api } from "./schema";
import type { Session } from "./sessions";

// Stored as enabled/threshold pairs. Append new rules to preserve existing settings.
const rules = [
  ["Slow query", "s", 30, "Sessions"],
  ["Blocked request", "s", 5, "Sessions"],
  ["Idle transaction", "s", 60, "Sessions"],
  ["Mean sync time", "ms", 10, "Monitor"],
  ["Writer queue", "waiting", 5, "Monitor"],
  ["Active WAL", "MiB", 512, "Monitor"],
  ["Webhook backlog", "pending", 100, "Monitor"],
] as const;
const defaults = rules.flatMap((r) => [0, r[2]]);
const valid = (v: unknown): v is number[] =>
  Array.isArray(v) &&
  v.length % 2 === 0 &&
  v.length <= defaults.length &&
  v.every(
    (n, i) =>
      Number.isInteger(n) &&
      (i % 2 ? n > 0 && n <= 1000000000 : n === 0 || n === 1),
  );
async function settings(user: string, save?: number[]) {
  let raw;
  if (document.querySelector("meta[name=studio-user]")) {
    const headers = new Headers({
      "X-Studio-Account": encodeURIComponent(user),
    });
    if (save) headers.set("X-Studio-Rules", JSON.stringify(save));
    const r = await fetch("/studio-alerts", { method: "POST", headers });
    if (!r.ok) throw Error();
    raw = await r.json();
  } else {
    const key = "studio-alerts:v1:" + user;
    if (save) localStorage.setItem(key, JSON.stringify(save));
    raw = JSON.parse(localStorage.getItem(key) ?? "null");
  }
  if (raw === null) return defaults;
  if (!valid(raw)) throw Error();
  return [...raw, ...defaults.slice(raw.length)];
}
type Hit = { rule: number; value: number; detail: string };
type Incident = Hit & {
  start: number;
  ack: boolean;
  peak: number;
  end?: number;
};
type Source = "Monitor" | "Sessions";
type Snapshot = {
  active: Incident[];
  history: Incident[];
  warnings: Partial<Record<Source, string>>;
  checked: Partial<Record<Source, number>>;
};
const empty: Snapshot = { active: [], history: [], warnings: {}, checked: {} };
const time = (n: number) => new Date(n).toLocaleTimeString();
const format = (n: number) =>
  n.toLocaleString(undefined, { maximumFractionDigits: 2 });
function evaluate(
  config: number[],
  source: Source,
  report: any,
  previous?: { flushes: number; sync_ns: number },
) {
  const hits: Hit[] = [];
  let syncMeasured = false;
  function check(rule: number, value: number, detail = "") {
    if (config[rule * 2] && value >= config[rule * 2 + 1])
      hits.push({ rule, value, detail });
  }
  if (source === "Sessions") {
    for (const s of report.sessions as Session[]) {
      const session = "Session #" + s.id;
      for (const q of s.requests) {
        check(0, q.elapsed_ms / 1000, session + " · request #" + q.id);
        if (q.wait?.blocker)
          check(
            1,
            q.wait.ms / 1000,
            "#" +
              q.wait.blocker[0] +
              " blocking #" +
              s.id +
              " · request #" +
              q.id,
          );
      }
      if (!s.requests.length && s.transaction_ms !== null && s.idle_ms !== null)
        check(2, Math.min(s.transaction_ms, s.idle_ms) / 1000, session);
    }
  } else {
    const w = report.writes;
    if (
      previous &&
      w.flushes > previous.flushes &&
      w.sync_ns >= previous.sync_ns
    ) {
      syncMeasured = true;
      check(
        3,
        (w.sync_ns - previous.sync_ns) / (w.flushes - previous.flushes) / 1e6,
      );
    }
    check(4, report.queue_depth);
    check(5, report.automatic.wal_bytes / 1048576);
    check(6, report.deliveries.pending);
  }
  return { hits, syncMeasured };
}
function update(
  old: Snapshot,
  source: Source,
  { hits, syncMeasured }: ReturnType<typeof evaluate>,
  at: number,
  truncated: boolean,
) {
  const active = old.active.filter((a) => rules[a.rule][3] !== source);
  const history = [...old.history];
  rules.forEach((rule, i) => {
    if (rule[3] !== source) return;
    const prior = old.active.find((a) => a.rule === i);
    const matches = hits
      .filter((h) => h.rule === i)
      .sort((a, b) => b.value - a.value);
    const first = matches[0];
    if (first) {
      active.push({
        ...first,
        detail:
          first.detail +
          (matches.length > 1 ? " · +" + (matches.length - 1) + " more" : ""),
        start: prior?.start ?? at,
        peak: Math.max(prior?.peak ?? 0, first.value),
        ack: prior?.ack ?? false,
      });
    } else if (prior) {
      if (i === 3 && !syncMeasured)
        active.push({ ...prior, detail: "Last reading · awaiting a flush" });
      else if (truncated) active.push(prior);
      else
        history.unshift({
          ...prior,
          detail: i === 3 ? "" : prior.detail,
          end: at,
        });
    }
  });
  return {
    active: active.sort((a, b) => a.rule - b.rule),
    history: history.slice(0, 50),
    warnings: {
      ...old.warnings,
      [source]: truncated
        ? "Session list truncated. Some sessions may be missing."
        : "",
    },
    checked: { ...old.checked, [source]: at },
  };
}
export function Alerts({
  api,
  username,
  navigate,
  locked,
}: {
  api: Api;
  username: string;
  navigate: (page: string) => void;
  locked: boolean;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const poll = useRef(api);
  poll.current = api;
  const [config, configure] = useState<number[]>(defaults);
  const [draft, edit] = useState<number[]>(defaults);
  const [status, message] = useState("Loading rules…");
  const [busy, working] = useState(true);
  const [state, set] = useState(empty);
  const [hidden, hide] = useState(document.hidden);
  const [background, setBackground] = useState(
    document.body.dataset.tray === "on",
  );
  useEffect(() => {
    const change = () => setBackground(document.body.dataset.tray === "on");
    window.addEventListener("studio-tray", change);
    return () => window.removeEventListener("studio-tray", change);
  }, []);
  const [until, mute] = useState(0);
  const [open, show] = useState(false);
  const [tab, select] = useState("Rules");
  const enabled = rules.filter((_, i) => config[2 * i]);
  useEffect(() => {
    let stopped = false;
    settings(username)
      .then((value) => {
        if (!stopped) {
          edit(value);
          configure(value);
          message("");
        }
      })
      .catch(() => {
        if (!stopped) message("Cannot load settings. Alerts are off.");
      })
      .finally(() => {
        if (!stopped) working(false);
      });
    const change = () => hide(document.hidden);
    document.addEventListener("visibilitychange", change);
    return () => {
      stopped = true;
      document.removeEventListener("visibilitychange", change);
    };
  }, [username]);
  useEffect(() => {
    if (!until) return;
    const timer = setTimeout(() => mute(0), Math.max(0, until - Date.now()));
    return () => clearTimeout(timer);
  }, [until]);
  useEffect(() => {
    if (hidden && !background) return;
    let stopped = false;
    const cleanups = [
      ...new Set(rules.filter((_, i) => config[2 * i]).map((r) => r[3])),
    ].map((source) => {
      let timer: number,
        controller: AbortController,
        previous: { flushes: number; sync_ns: number } | undefined;
      let running = false,
        blocked = false;
      async function check() {
        if (stopped || running || blocked) return;
        running = true;
        controller = new AbortController();
        const timeout = setTimeout(() => controller.abort(), 10000);
        try {
          const report = await poll.current(
            { op: source.toLowerCase() },
            controller.signal,
          );
          if (stopped) return;
          const hits = evaluate(config, source, report, previous);
          previous = report.writes;
          const at = Date.now();
          set((old) =>
            update(
              old,
              source,
              hits,
              at,
              source === "Sessions" && !!report.truncated,
            ),
          );
        } catch (e) {
          if (stopped) return;
          previous = undefined;
          const denied = ["DENIED", "HTTP_401", "HTTP_403", "INVALID"].includes(
            (e as any).code,
          );
          const warning = denied
            ? "Access unavailable. Check permissions and reapply rules."
            : "Check failed. Last values may be stale. Retrying…";
          set((old) => ({
            ...old,
            warnings: { ...old.warnings, [source]: warning },
          }));
          if (denied) {
            blocked = true;
            return;
          }
        } finally {
          running = false;
          clearTimeout(timeout);
        }
        if (!stopped && !background) timer = window.setTimeout(check, 5000);
      }
      if (background) window.addEventListener("studio-check", check);
      void check();
      return () => {
        window.removeEventListener("studio-check", check);
        clearTimeout(timer);
        controller.abort();
      };
    });
    return () => {
      stopped = true;
      cleanups.forEach((f) => f());
    };
  }, [config, hidden && !background, background]);
  async function save() {
    if (!valid(draft)) return;
    working(true);
    try {
      const next = await settings(username, draft);
      set((old) => ({
        ...empty,
        history: old.history,
        active: old.active.filter(
          ({ rule }) =>
            next[2 * rule] && next[2 * rule + 1] === config[2 * rule + 1],
        ),
      }));
      configure(next);
      message("Rules saved");
      select("Incidents");
    } catch {
      message("Could not save. Previous rules remain in effect.");
    } finally {
      working(false);
    }
  }
  const pending = state.active.filter((a) => !a.ack);
  const warning = Object.values(state.warnings).some(Boolean);
  const ringing = !until && pending.length > 0;
  // Only rule IDs cross the tray boundary. Never expose query text or credentials.
  useEffect(() => {
    if (!background) return;
    document.body.dataset.alerts = JSON.stringify(
      until ? [] : [...pending.map((a) => a.rule), ...(warning ? [7] : [])],
    );
    return () => {
      delete document.body.dataset.alerts;
    };
  }, [background, state, until]);
  function launch(next: string) {
    edit(config);
    if (status === "Rules saved") message("");
    select(next);
    show(true);
    dialog.current?.showModal();
  }
  function change(index: number, value: number) {
    edit((old) => old.map((n, i) => (i === index ? value : n)));
    message("");
  }
  const label =
    open && tab === "Rules" && draft.some((v, i) => v !== config[i])
      ? "Unsaved changes"
      : enabled.length === 0
        ? "Off"
        : hidden && !background
          ? "Paused"
          : warning
            ? "Check required"
            : until
              ? "Muted until " + time(until)
              : enabled.length + " enabled";
  function row(a: Incident) {
    const [name, unit, , source] = rules[a.rule];
    return (
      <article key={a.rule + "-" + a.start}>
        <div>
          <strong>{name}</strong>{" "}
          {a.end
            ? "· Cleared " + time(a.end)
            : a.ack
              ? "· Acknowledged"
              : "· Active"}
          <div>{a.detail}</div>
          <small>
            Since {time(a.start)} · Peak {format(a.peak)} {unit}
          </small>
        </div>
        {!a.end && (
          <>
            <b>
              {format(a.value)} {unit}
            </b>
            {!a.ack && (
              <button
                onClick={() =>
                  set((old) => ({
                    ...old,
                    active: old.active.map((x) =>
                      x.rule === a.rule ? { ...x, ack: true } : x,
                    ),
                  }))
                }
              >
                Acknowledge
              </button>
            )}
            <button
              disabled={locked}
              onClick={() => {
                dialog.current?.close();
                navigate(source);
              }}
            >
              Open {source}
            </button>
          </>
        )}
      </article>
    );
  }
  return (
    <>
      <button
        className={"icon alert-bell" + (ringing || warning ? " attention" : "")}
        aria-label="Alert center"
        title={"Alerts · " + label + " · " + state.active.length + " active"}
        onClick={() => launch(enabled.length ? "Incidents" : "Rules")}
      >
        {ringing ? <BellRing /> : <Bell />}
        {(ringing || warning) && <b>{ringing ? pending.length : "!"}</b>}
      </button>
      {ringing && !open && (
        <aside className="alert-toast" role="status">
          <BellRing size={16} />
          <button onClick={() => launch("Incidents")}>
            {rules[pending[0].rule][0]} · {format(pending[0].value)}{" "}
            {rules[pending[0].rule][1]}
            {pending.length > 1 ? " · +" + (pending.length - 1) + " more" : ""}
          </button>
          <button
            aria-label="Mute alerts for 15 minutes"
            onClick={() => mute(Date.now() + 900000)}
          >
            <X />
          </button>
        </aside>
      )}
      <dialog
        ref={dialog}
        className="visual-dialog alert-center"
        aria-label="Alert center"
        onClose={() => show(false)}
      >
        <div className="alert-line">
          <Bell size={17} />
          <h2>Alert center</h2>
          <span>{label}</span>
          <div className="spacer" />
          <button
            className="icon"
            aria-label="Close alerts"
            onClick={() => dialog.current?.close()}
          >
            <X />
          </button>
        </div>
        <div className="alert-line">
          {["Rules", "Incidents", "History"].map((t) => (
            <button
              key={t}
              aria-pressed={tab === t}
              className="quiet"
              onClick={() => select(t)}
            >
              {t}
              {t === "Incidents" ? " (" + state.active.length + ")" : ""}
            </button>
          ))}
        </div>
        {tab === "Rules" ? (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <p>
              Check every 5 seconds{" "}
              {background
                ? "including in the Windows tray"
                : "while this workspace is visible"}
              . Alert at or above each threshold.
            </p>
            {rules.map(([name, unit, , source], i) => (
              <React.Fragment key={name}>
                {rules[i - 1]?.[3] !== source && (
                  <h3>
                    {source}
                    {i === 0 ? " · Admin access" : ""}
                  </h3>
                )}
                <div className="alert-rule">
                  <label>
                    <input
                      type="checkbox"
                      checked={!!draft[i * 2]}
                      onChange={(e) => change(i * 2, Number(e.target.checked))}
                    />
                    {name}
                  </label>
                  <input
                    aria-label={name + " threshold"}
                    type="number"
                    min={1}
                    max={1000000000}
                    required
                    value={draft[i * 2 + 1] || ""}
                    onChange={(e) => change(i * 2 + 1, Number(e.target.value))}
                  />
                  <span>{unit}</span>
                </div>
              </React.Fragment>
            ))}
            <div className="alert-line">
              <button
                type="button"
                onClick={() => {
                  edit(defaults);
                  message("");
                }}
              >
                Reset defaults
              </button>
              <div className="spacer" />
              <button type="submit" className="primary" disabled={busy}>
                Save rules
              </button>
            </div>
          </form>
        ) : tab === "Incidents" ? (
          <>
            <div className="alert-line">
              <span>
                {state.active.length
                  ? "Highest value per rule"
                  : warning
                    ? "Some checks are incomplete"
                    : enabled.some((r) => !state.checked[r[3]])
                      ? "Checking…"
                      : "No active incidents"}
              </span>
              <div className="spacer" />
              <button onClick={() => mute(until ? 0 : Date.now() + 900000)}>
                {until ? "Unmute" : "Mute 15 min"}
              </button>
            </div>
            {state.active.map(row)}
            {Object.entries(state.checked).map(([source, at]) => (
              <small key={source}>
                {source} checked {time(at!)}{" "}
              </small>
            ))}
          </>
        ) : (
          <>
            <p>
              Last 50 cleared incidents in this workspace. No SQL text is
              recorded.
            </p>
            {state.history.map(row)}
            {state.history.length ? (
              <button onClick={() => set((old) => ({ ...old, history: [] }))}>
                Clear history
              </button>
            ) : (
              <span>No cleared incidents</span>
            )}
          </>
        )}
        {Object.entries(state.warnings).map(
          ([source, w]) =>
            w && (
              <p role="alert" key={source}>
                {source} · {w}
              </p>
            ),
        )}
        {status && <div role="status">{status}</div>}
      </dialog>
    </>
  );
}

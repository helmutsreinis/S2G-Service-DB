import React, {
  createContext,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import { Activity, Download, Minus, Square, X } from "lucide-react";
import { download } from "./editor";
import type { Api, Row } from "./schema";
import { differences, Entry, Snapshot, Target } from "./trace";

import { library, pack, type Task, type Meta } from "./trace-library";
import { runTrace } from "./trace-run";
import { TraceComparison } from "./trace-compare";
const Context = createContext<{
  start: (t: Target) => void;
  task?: Task;
  running?: number;
  show: () => void;
}>({ start: () => {}, show: () => {} });
export function useTrace() {
  return useContext(Context);
}
export function TraceButton() {
  const { task, show, running } = useTrace();

  return (
    <button
      className="quiet trace-toggle"
      title="Open related changes"
      onClick={show}
    >
      <Activity />
      {running && running > 1
        ? "Traces · " + running
        : task
          ? "Trace · " +
            (task.phase === "Ready" ? task.entries.length : task.phase)
          : "Traces"}
    </button>
  );
}
function label(t: Target) {
  return t.table + " · " + JSON.stringify(t.key);
}
function changeCount(n: number) {
  return n + (n === 1 ? " change" : " changes");
}
function time(s: string) {
  return new Date(s).toLocaleTimeString();
}
function rowCount(count: number) {
  return count + (count === 1 ? " row" : " rows");
}
function value(r: Row | undefined, k: string, missing: string) {
  if (!r) return missing;
  if (!Object.hasOwn(r, k)) return "—";
  return JSON.stringify(r[k]);
}
function Diff({ event: e }: { event: Entry }) {
  const fields = differences(e.before, e.after);
  return (
    <details className="trace-event">
      <summary>
        <span>{e.eventId ? "#" + e.seq : "By #" + e.seq}</span>
        <b data-op={e.operation}>{e.operation}</b>
        <strong>{label(e)}</strong>
        <span>
          {e.uncertain
            ? "Incomplete"
            : fields.length === 1
              ? "1 field"
              : fields.length + " fields"}
        </span>
        <time title={"Observed " + e.observed}>{time(e.observed)}</time>
      </summary>
      {e.uncertain && (
        <p>
          Some values or relationship changes were not observed. Exact
          intermediate values are unknown.
        </p>
      )}
      <table>
        <thead>
          <tr>
            <th>Field</th>
            <th>Before</th>
            <th>After</th>
          </tr>
        </thead>
        <tbody>
          {fields.map((k) => (
            <tr key={k}>
              <th>{k}</th>
              <td>
                {value(
                  e.before,
                  k,
                  e.operation === "INSERT" ? "Absent" : "Unknown",
                )}
              </td>
              <td>
                {value(
                  e.after,
                  k,
                  e.operation === "DELETE" ? "Deleted" : "Unknown",
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </details>
  );
}
function Records({ rows, tables }: { rows: Snapshot; tables: string[] }) {
  return (
    <>
      {tables.map((table) => {
        const values = [...rows.values()].filter((r) => r.table === table);
        return (
          <details className="trace-table" key={table}>
            <summary>
              {table} · {rowCount(values.length)}
            </summary>
            {values.map((r) => (
              <details key={label(r)}>
                <summary>{label(r)}</summary>
                <pre>{JSON.stringify(r.row, null, 2)}</pre>
              </details>
            ))}
          </details>
        );
      })}
    </>
  );
}
export function TraceProvider({
  children,
  api,
  username,
}: {
  children: React.ReactNode;
  api: Api;
  username: string;
}) {
  const [runs, setRuns] = useState<Task[]>([]);
  const [selected, select] = useState("");
  const [panel, switchPanel] = useState<"library" | "run" | "compare">(
    "library",
  );
  const [saved, store] = useState<Meta[]>([]);
  const [title, name] = useState("");
  const [message, tell] = useState("");
  const [error, warn] = useState("");
  const [waiting, wait] = useState(false);
  const [left, setLeft] = useState("");
  const [right, setRight] = useState("");
  const [pair, comparePair] = useState<[Task, Task]>();
  const [tab, view] = useState("Timeline");
  const [filter, search] = useState("");
  const modal = useRef<HTMLDialogElement>(null);
  const controls = useRef(new Map<string, ReturnType<typeof runTrace>>());
  const currentApi = useRef(api);
  currentApi.current = api;
  const local = React.useMemo(() => library(username), [username]);
  const task = runs.find((t) => t.id === selected);
  const running = runs.filter((t) => t.phase !== "Stopped").length;
  const definitions = saved.filter((t) => t.kind === "task");
  const archives = saved.filter((t) => t.kind === "run");
  const completed = [
    ...archives,
    ...runs
      .filter(
        (t) => t.phase === "Stopped" && !archives.some((m) => m.id === t.id),
      )
      .map((t) => meta(t, t.name)),
  ];
  const idA = completed.some((m) => m.id === left) ? left : completed[0]?.id;
  const idB = completed.some((m) => m.id === right)
    ? right
    : completed.find((t) => t.id !== idA)?.id;
  function meta(t: Task, name: string): Meta {
    return {
      kind: "run",
      id: t.id,
      target: t.target,
      name,
      at: t.started!,
      count: t.entries.length,
    };
  }
  function update(t: Task) {
    setRuns((old) =>
      old.some((item) => item.id === t.id)
        ? old.map((item) =>
            item.id === t.id ? { ...t, name: item.name } : item,
          )
        : [t, ...old],
    );
  }
  async function refresh() {
    const { summaries, damaged } = await local.list();
    store(summaries.sort((a, b) => b.at.localeCompare(a.at)));
    if (damaged) warn("Some saved traces could not be read.");
  }
  async function action(fn: () => Promise<void>) {
    if (waiting) return;
    wait(true);
    warn("");
    tell("");
    try {
      await fn();
    } catch (e) {
      warn((e as Error).message);
    } finally {
      wait(false);
    }
  }
  useEffect(
    () => () => {
      controls.current.forEach((r) => r.cancel());
      controls.current.clear();
    },
    [],
  );
  function show() {
    if (!modal.current?.open) {
      modal.current?.showModal();
      void action(refresh);
    }
  }
  function focus(t: Task) {
    select(t.id);
    name(t.name);
    view("Timeline");
    search("");
    switchPanel("run");
    tell("");
    comparePair(undefined);
  }
  // Share a connection fairly. Each run queues one read at a time, retaining its
  // own snapshot and high-water mark, even if a different trace is in view.
  const queue = useRef(Promise.resolve());
  const read: Api = (q, signal) => {
    const next = queue.current.then(() => {
      signal?.throwIfAborted();
      return currentApi.current(q, signal);
    });
    queue.current = next.then(
      () => {},
      () => {},
    );
    return next;
  };
  function start(target: Target, taskName = label(target)) {
    const id = crypto.randomUUID();
    show();
    const control = runTrace(id, taskName, target, read, (t) => {
      update(t);
      if (t.phase === "Stopped") controls.current.delete(t.id);
    });
    controls.current.set(id, control);
    select(id);
    name(taskName);
    view("Timeline");
    search("");
    switchPanel("run");
    tell("");
    comparePair(undefined);
  }
  function discard() {
    controls.current.get(selected)?.cancel();
    controls.current.delete(selected);
    setRuns((old) => old.filter((t) => t.id !== selected));
    select("");
    switchPanel("library");
    tell("");
  }
  async function persist(kind: "task" | "run") {
    if (!task || !title.trim()) return;
    const display = title.trim();
    if (kind === "task") {
      const item: Meta = {
        kind,
        id: crypto.randomUUID(),
        target: task.target,
        name: display,
        at: new Date().toISOString(),
      };
      await local.save(item);
    } else {
      if (task.phase !== "Stopped") return;
      if (
        !confirm(
          "Save the full snapshots and timeline on this device? Captured values may contain sensitive data.",
        )
      )
        return;
      const item = meta(task, display);
      const renamed = { ...task, name: display };
      await local.save(item, renamed);
      update(renamed);
    }
    await refresh();
    tell(kind === "task" ? "Task saved locally" : "Execution saved locally");
  }
  async function remove(item: Meta) {
    if (
      !confirm(
        "Delete the saved " +
          (item.kind === "task" ? "task" : "execution") +
          " “" +
          item.name +
          "” from this device?",
      )
    )
      return;
    await local.remove(item.id);
    await refresh();
    tell("Removed from local storage");
  }
  async function load(id: string) {
    const open = runs.find((t) => t.id === id);
    if (open) return open;
    const item = archives.find((t) => t.id === id);
    if (!item) throw Error("Select a completed execution.");
    return local.load(item);
  }
  function caption(t: Meta) {
    return (
      t.name +
      " · " +
      new Date(t.at).toLocaleString() +
      " · " +
      changeCount(t.count ?? 0)
    );
  }
  function manager() {
    comparePair(undefined);
    switchPanel("library");
    tell("");
    void action(refresh);
  }
  function selector(side: string, id: string, change: (value: string) => void) {
    return (
      <label>
        Execution {side}
        <select
          aria-label={"Execution " + side}
          value={id}
          onChange={(e) => change(e.target.value)}
        >
          {completed.map((t, i) => (
            <option key={t.id} value={t.id}>
              {i + 1}. {caption(t)}
            </option>
          ))}
        </select>
      </label>
    );
  }
  const entries =
    task?.entries.filter((e) =>
      (label(e) + " " + e.operation + " " + e.seq)
        .toLowerCase()
        .includes(filter.toLowerCase()),
    ) ?? [];
  return (
    <Context.Provider value={{ start, task, show, running }}>
      {children}
      <dialog
        ref={modal}
        aria-label="Trace related changes"
        className="visual-dialog trace-dialog"
      >
        {error && <p role="alert">{error}</p>}
        {message && (
          <div className="trace-message" role="status">
            {message}
          </div>
        )}
        {panel !== "run" && (
          <div className="trace-head">
            <Activity />
            <h2>
              {panel === "compare" ? "Compare executions" : "Trace manager"}
            </h2>
            {running > 0 && <strong>{running} active</strong>}
            <div className="spacer" />
            {panel === "compare" && (
              <button onClick={manager}>All traces</button>
            )}
            <button
              aria-label="Minimize trace"
              className="icon"
              onClick={() => modal.current?.close()}
            >
              <Minus />
            </button>
          </div>
        )}
        {panel === "library" && (
          <>
            <div className="trace-picker">
              {completed.length >= 2 ? (
                <>
                  {selector("A", idA, setLeft)}
                  {selector("B", idB!, setRight)}
                  <button
                    className="primary"
                    disabled={waiting || !idA || !idB || idA === idB}
                    onClick={() =>
                      action(async () => {
                        const a = await load(idA);
                        const b = await load(idB!);
                        comparePair([a, b]);
                        switchPanel("compare");
                      })
                    }
                  >
                    Compare executions
                  </button>
                </>
              ) : (
                <span>
                  Stop two runs to compare their events and snapshots. Saved
                  executions are available after reopening Studio.
                </span>
              )}
            </div>
            <div className="trace-library">
              <h3>Workspace · {runs.length}</h3>
              {!runs.length && (
                <p>
                  Right-click a keyed result row and choose Trace related
                  changes, or run a saved task below.
                </p>
              )}
              {runs.map((t) => (
                <div className="trace-item" key={t.id}>
                  <button className="trace-name" onClick={() => focus(t)}>
                    <b>{t.name}</b>
                    <small>
                      {label(t.target)} ·{" "}
                      {t.started
                        ? new Date(t.started).toLocaleString()
                        : "Starting…"}
                    </small>
                  </button>
                  <span>
                    {t.phase} · {changeCount(t.entries.length)}
                  </span>
                  {t.phase === "Ready" && (
                    <button onClick={() => controls.current.get(t.id)?.stop()}>
                      Stop
                    </button>
                  )}
                  <button onClick={() => focus(t)}>Open</button>
                </div>
              ))}
              <h3>Saved tasks · {definitions.length}</h3>
              {!definitions.length && (
                <p>
                  Save a task from its timeline to reuse the starting table and
                  key.
                </p>
              )}
              {definitions.map((t) => (
                <div key={t.id} className="trace-item">
                  <div className="trace-name">
                    <b>{t.name}</b>
                    <small>{label(t.target)}</small>
                  </div>
                  <button onClick={() => start(t.target, t.name)}>
                    Run task
                  </button>
                  <button
                    disabled={waiting}
                    onClick={() => action(() => remove(t))}
                  >
                    Delete
                  </button>
                </div>
              ))}
              <h3>Saved executions · {archives.length}</h3>
              {!archives.length && (
                <p>
                  Use Save execution after stopping a run to keep its snapshots
                  and timeline on this device.
                </p>
              )}
              {archives.map((t) => (
                <div key={t.id} className="trace-item">
                  <div className="trace-name">
                    <b>{t.name}</b>
                    <small>
                      {label(t.target)} · {new Date(t.at).toLocaleString()} ·{" "}
                      {changeCount(t.count ?? 0)}
                    </small>
                  </div>
                  <button
                    disabled={waiting}
                    onClick={() =>
                      action(async () => {
                        const restored = await load(t.id);
                        update(restored);
                        focus(restored);
                      })
                    }
                  >
                    Review
                  </button>
                  <button
                    disabled={waiting}
                    onClick={() => action(() => remove(t))}
                  >
                    Delete
                  </button>
                </div>
              ))}
            </div>
          </>
        )}
        {panel === "compare" && pair && (
          <>
            <div className="trace-pair">
              {pair.map((t, i) => (
                <div key={t.id}>
                  <b>
                    {i ? "B" : "A"} · {t.name}
                  </b>
                  <small>
                    {label(t.target)} · {new Date(t.started!).toLocaleString()}{" "}
                    · {changeCount(t.entries.length)}
                  </small>
                </div>
              ))}
            </div>
            <TraceComparison a={pair[0]} b={pair[1]} />
          </>
        )}
        {panel === "run" && task && (
          <>
            <div className="trace-head">
              <Activity />
              <h2>Trace related changes</h2>
              <strong>{task.phase}</strong>
              <button onClick={manager}>All traces · {runs.length}</button>
              <div className="spacer" />
              <button
                title="Minimize trace"
                aria-label="Minimize trace"
                className="icon"
                onClick={() => modal.current?.close()}
              >
                <Minus />
              </button>
              <button
                title="Discard trace"
                aria-label="Discard trace"
                className="icon"
                onClick={() => {
                  if (
                    confirm(
                      "Remove this run from the workspace? Any saved copy will remain on this device.",
                    )
                  )
                    discard();
                }}
              >
                <X />
              </button>
            </div>
            <div className="trace-actions">
              <span>{label(task.target)}</span>
              <input
                aria-label="Trace name"
                maxLength={100}
                value={title}
                onChange={(e) => {
                  const value = e.target.value;
                  name(value);
                  if (value.trim())
                    setRuns((old) =>
                      old.map((r) =>
                        r.id === task.id ? { ...r, name: value.trim() } : r,
                      ),
                    );
                  tell("");
                }}
              />
              <button
                disabled={waiting || !title.trim()}
                title="Save the starting table and key only"
                onClick={() => action(() => persist("task"))}
              >
                Save task
              </button>
              {task.phase === "Stopped" && (
                <>
                  <button
                    disabled={
                      waiting ||
                      !title.trim() ||
                      archives.some((a) => a.id === task.id)
                    }
                    onClick={() => action(() => persist("run"))}
                  >
                    {archives.some((a) => a.id === task.id)
                      ? "Saved locally"
                      : "Save execution"}
                  </button>
                  <button
                    onClick={() =>
                      start(task.target, title.trim() || task.name)
                    }
                  >
                    Run again
                  </button>
                </>
              )}
            </div>
            {task.error && <p role="alert">{task.error}</p>}
            {task.baseline ? (
              <>
                <div className="trace-facts">
                  <span>
                    Baseline <b>{rowCount(task.baseline.size)}</b>
                  </span>
                  <span>
                    Current <b>{rowCount(task.latest!.size)}</b>
                  </span>
                  <span>
                    Changes <b>{task.entries.length}</b>
                  </span>
                  <span>
                    Tables <b>{task.tables.length}</b>
                  </span>
                </div>
                <div className="trace-head">
                  {["Timeline", "Baseline", "Current"].map((t) => (
                    <button
                      key={t}
                      className="quiet"
                      aria-pressed={tab === t}
                      onClick={() => view(t)}
                    >
                      {t}
                    </button>
                  ))}
                  <div className="spacer" />
                  {tab === "Timeline" && (
                    <input
                      aria-label="Filter trace"
                      placeholder="Table, key or operation"
                      value={filter}
                      onChange={(e) => search(e.target.value)}
                    />
                  )}
                </div>
                {task.retries > 0 && (
                  <p>
                    Concurrent changes detected. Retried snapshot reads{" "}
                    {task.retries} {task.retries === 1 ? "time" : "times"}. The
                    baseline starts at the first verified capture.
                  </p>
                )}
                {task.unresolved > 0 && (
                  <p>
                    Multiple events for {task.unresolved} unlinked row(s)
                    between checks. Their relationship to this record could not
                    be verified.
                  </p>
                )}
                <div className="trace-body">
                  {tab === "Timeline" ? (
                    entries.length ? (
                      entries.map((e) => (
                        <Diff key={e.eventId ?? e.seq + label(e)} event={e} />
                      ))
                    ) : (
                      <p>
                        {filter
                          ? "No matching changes."
                          : task.phase === "Ready"
                            ? "Baseline captured. Run your workflow now. You can minimize this trace and continue in Studio."
                            : "No changes captured."}
                      </p>
                    )
                  ) : (
                    <Records
                      key={tab}
                      rows={tab === "Baseline" ? task.baseline : task.latest!}
                      tables={task.tables}
                    />
                  )}
                </div>
                <small>
                  Sequence #{task.start} – #{task.seq} · Last checked{" "}
                  {time(task.checked!)} · Times show when Studio observed
                  changes. Matching sequences share a commit.
                </small>
              </>
            ) : (
              <p>
                {task.phase === "Capturing baseline"
                  ? "Reading the selected row and its dependent records. Wait for Ready before starting your test."
                  : "Baseline unavailable."}
              </p>
            )}
            <div className="trace-head trace-bottom">
              {task.baseline && (
                <button
                  onClick={() =>
                    download(
                      JSON.stringify(pack(task), null, 2),
                      "trace-" + task.start + ".json",
                      "application/json",
                    )
                  }
                >
                  <Download />
                  Export JSON
                </button>
              )}
              <div className="spacer" />
              {task.phase === "Ready" && (
                <>
                  <button
                    onClick={() => controls.current.get(task.id)?.check()}
                  >
                    Check now
                  </button>
                  <button
                    onClick={() => {
                      controls.current.get(task.id)?.stop();
                    }}
                  >
                    <Square />
                    Stop trace
                  </button>
                </>
              )}
              {task.phase === "Interrupted" && (
                <button onClick={() => controls.current.get(task.id)?.check()}>
                  Retry
                </button>
              )}
              <button
                className="primary"
                onClick={() => modal.current?.close()}
              >
                Return to Studio
              </button>
            </div>
          </>
        )}
      </dialog>
    </Context.Provider>
  );
}

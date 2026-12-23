import type { Api } from "./schema";
import { TraceReader, compare, type Target } from "./trace";
import type { Task } from "./trace-library";
export function runTrace(
  id: string,
  name: string,
  target: Target,
  api: Api,
  set: (task: Task) => void,
) {
  const controller = new AbortController();
  let timer: number | undefined,
    stopRequested = false;
  const { signal } = controller;
  const reader = new TraceReader(async (q) => {
    signal.throwIfAborted();
    const result = await api(
      q,
      AbortSignal.any([signal, AbortSignal.timeout(15000)]),
    );
    signal.throwIfAborted();
    return result;
  }, target);
  let state: Task = {
    id,
    name,
    target,
    phase: "Capturing baseline",
    tables: [],
    entries: [],
    retries: 0,
    unresolved: 0,
  };
  set(state);
  let busy = false,
    historySize = 0;
  async function tick() {
    if (busy || signal.aborted || state.phase === "Stopped") return;
    busy = true;
    const finalCheck = stopRequested;
    clearTimeout(timer);
    try {
      if (!state.baseline) await reader.discover();
      const sample = await reader.capture(state.seq);
      if (signal.aborted) return;
      const at = new Date().toISOString();
      if (!state.baseline && !sample.rows?.size)
        throw Error("Selected row no longer exists. Refresh the grid.");
      const delta =
        sample.rows && state.latest
          ? compare(state.latest, sample.rows, sample.events, sample.seq)
          : { entries: [], unresolved: 0 };
      const size = JSON.stringify(delta.entries).length;
      if (
        state.entries.length + delta.entries.length > 2000 ||
        historySize + size > 16000000
      )
        throw Error(
          "Local history limit reached. Export this trace and start a new one.",
        );
      historySize += size;
      state = {
        ...state,
        phase: finalCheck ? "Stopped" : "Ready",
        tables: reader.tables,
        checked: at,
        started: state.started ?? at,
        start: state.start ?? sample.seq,
        seq: sample.seq,
        baseline: state.baseline ?? sample.rows,
        latest: sample.rows ?? state.latest,
        entries: state.entries.concat(delta.entries),
        retries: state.retries + sample.retries,
        unresolved: state.unresolved + delta.unresolved,
        error: undefined,
      };
      set(state);
      if (!finalCheck)
        timer = window.setTimeout(tick, stopRequested ? 0 : 2000);
    } catch (e) {
      if (signal.aborted) return;
      const err = e as Error & { code?: string };
      if (err.code === "TRACE_WAIT") {
        state = { ...state, phase: "Paused", error: err.message };
        set(state);
        timer = window.setTimeout(tick, 2000);
        return;
      }
      state = {
        ...state,
        phase: "Interrupted",
        error:
          err.code === "CURSOR_EXPIRED"
            ? "Change history expired. A gap cannot be recovered. Start a new trace."
            : err.message,
      };
      set(state);
    } finally {
      busy = false;
    }
  }

  void tick();
  return {
    check: () => void tick(),
    stop: () => {
      stopRequested = true;
      void tick();
    },
    cancel: () => {
      controller.abort();
      clearTimeout(timer);
    },
  };
}

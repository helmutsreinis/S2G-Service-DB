import React, { useEffect, useRef, useState } from "react";
import { Activity, CheckCircle2, X } from "lucide-react";

const phases = {
  opening: "Starting local server",
  checkpoint: "Loading checkpoint",
  replay: "Replaying transaction log",
  finalize: "Finalizing recovery",
  services: "Starting database services",
  health: "Checking server health",
  ready: "Server ready",
  failed: "Startup failed",
};
type Phase = keyof typeof phases;
export type Startup = {
  stage: Phase;
  elapsedMs: number;
  timings: Partial<Record<Phase, number>>;
  bytes: number;
  total: number;
  frames: number;
  checkpoint: boolean | null;
  checkpointMiB: number;
  failure: string | null;
};

const initial: Startup = {
  stage: "opening",
  elapsedMs: 0,
  timings: {},
  bytes: 0,
  total: 0,
  frames: 0,
  checkpoint: null,
  checkpointMiB: 0,
  failure: null,
};

// Only the Windows host intercepts this request. A browser or attached
// connection has no startup channel and retains the normal login flow.
const managed = !!document.querySelector(
  "meta[name=studio-startup][content=managed]",
);
export function useStartup() {
  const [state, update] = useState<Startup | undefined>(
    managed ? initial : undefined,
  );
  useEffect(() => {
    if (!managed) return;
    const controller = new AbortController();
    const { signal } = controller;
    let timer: number | undefined;
    async function read() {
      try {
        const response = await fetch("/studio-startup", {
          signal,
          cache: "no-store",
        });
        if (!response.ok) throw Error();
        const snapshot: Startup = await response.json();
        if (!Object.hasOwn(phases, snapshot.stage)) throw Error();
        if (signal.aborted) return;
        update(snapshot);
        if (snapshot.stage !== "ready" && snapshot.stage !== "failed")
          timer = window.setTimeout(read, 250);
      } catch {
        if (!signal.aborted)
          update({
            ...initial,
            stage: "failed",
            failure:
              "Startup information is unavailable. Disconnect and reopen this workspace.",
          });
      }
    }
    void read();
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, []);
  return state;
}

function time(ms: number) {
  return ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(1) + " s";
}
function size(bytes: number) {
  if (bytes < 1024) return bytes + " B";
  if (bytes < 1048576) return (bytes / 1024).toFixed(1) + " KiB";
  return (bytes / 1048576).toFixed(1) + " MiB";
}

function explanation(s: Startup, slow?: Phase) {
  if (s.failure) return s.failure;
  if (s.stage !== "ready")
    return "You can type your credentials now. Sign-in will be available after the health check.";
  if (s.elapsedMs < 2000 || !slow)
    return "The local server passed its health check.";
  if (slow === "replay") {
    const reason = s.checkpoint
      ? "Studio replayed changes since the last checkpoint."
      : "There was no checkpoint, so Studio replayed the full transaction log.";
    if (!s.checkpointMiB)
      return (
        reason +
        " Create a checkpoint under Operations → Writes to shorten the next startup."
      );
    if (s.total >= s.checkpointMiB * 1048576)
      return (
        reason +
        " The log reached your automatic checkpoint threshold. Check progress under Operations → Writes."
      );
    return reason + " Consider a smaller checkpoint threshold in Connections.";
  }
  if (slow === "checkpoint")
    return "Loading the store and checkpoint took the most time. Check local disk activity if this persists.";
  if (slow === "services")
    return "Starting local services took the most time. This phase includes recovery of interrupted schema jobs.";
  if (slow === "health")
    return "Waiting for the local server’s health response took the most time.";
  return phases[slow] + " took the most time.";
}

export function StartupPanel({ state: s }: { state: Startup }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const ready = s.stage === "ready";
  const failed = s.stage === "failed";
  const replay = s.stage === "replay" && s.total > 0;
  const fraction = replay ? Math.min(1, s.bytes / s.total) : 0;
  const rows = Object.entries(s.timings) as [Phase, number][];
  const slow = rows.slice().sort((a, b) => b[1] - a[1])[0]?.[0];
  return (
    <section
      className="startup-panel"
      data-stage={s.stage}
      aria-label="Local server startup"
    >
      <div className="startup-line">
        <strong role="status">
          {ready && <CheckCircle2 />}
          {phases[s.stage]}
        </strong>
        <span>{time(s.elapsedMs)}</span>
      </div>
      {!ready && !failed && (
        <progress
          aria-label={phases[s.stage]}
          value={replay ? fraction : undefined}
          max={1}
        />
      )}
      {failed && <p role="alert">{s.failure}</p>}
      <div className="startup-line">
        {replay ? (
          <span>
            {Math.floor(fraction * 100)}% · {size(s.bytes)} of {size(s.total)}
          </span>
        ) : (
          <span>
            {ready
              ? size(s.bytes) + " replayed"
              : failed
                ? ""
                : "Sign in when ready"}
          </span>
        )}
        <button
          type="button"
          className="quiet"
          onClick={() => dialog.current?.showModal()}
        >
          <Activity /> Startup diagnostics
        </button>
      </div>
      <dialog
        ref={dialog}
        className="visual-dialog startup-report"
        aria-label="Startup diagnostics"
      >
        <div className="startup-line">
          <h2>Startup diagnostics</h2>
          <button
            type="button"
            className="icon"
            title="Close diagnostics"
            onClick={() => dialog.current?.close()}
          >
            <X />
          </button>
        </div>
        <div className="startup-line">
          <strong>{phases[s.stage]}</strong>
          <b>{time(s.elapsedMs)}</b>
        </div>
        {rows.map(([stage, ms]) => (
          <div key={stage} className="startup-phase">
            <span>{phases[stage]}</span>
            <progress
              value={ms}
              max={Math.max(1, s.elapsedMs)}
              aria-label={phases[stage] + " duration"}
            />
            <span>{time(ms)}</span>
          </div>
        ))}
        <div className="startup-facts">
          <div>
            Checkpoint at open{" "}
            <strong>
              {s.checkpoint === null ? "—" : s.checkpoint ? "Loaded" : "None"}
            </strong>
          </div>
          <div>
            Automatic checkpoint{" "}
            <strong>
              {s.checkpointMiB
                ? s.checkpointMiB.toLocaleString() + " MiB"
                : "Manual"}
            </strong>
          </div>
          <div>
            Log replayed{" "}
            <strong>
              {size(s.bytes)} / {size(s.total)}
            </strong>
          </div>
          <div>
            Transactions replayed <strong>{s.frames.toLocaleString()}</strong>
          </div>
        </div>
        <p>{explanation(s, slow)}</p>
      </dialog>
    </section>
  );
}

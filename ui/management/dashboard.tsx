import React, { useEffect, useState } from "react";
import { Activity, Download, Pause, Play, RotateCcw } from "lucide-react";
import { download } from "./editor";

type Report = Record<string, any>;
const metrics = [
  ["WAL throughput", "frames/s", "var(--teal, #57e4bb)"],
  ["Disk flushes", "flushes/s", "var(--blue, #72b5ff)"],
  ["Mean sync time", "ms/flush", "var(--violet,#deb1ff)"],
  ["Writer queue", "waiting", "var(--amber, #ffc783)"],
  ["Active WAL", "MiB", "var(--blue, #75e0f8)"],
  ["Webhook backlog", "pending", "var(--red, #f597ad)"],
];
function sample(report: Report, previous?: Sample): Sample {
  const time = performance.now(),
    w = report.writes,
    p = previous?.report.writes;
  const gap =
    !previous ||
    w.frames < p.frames ||
    w.flushes < p.flushes ||
    w.sync_ns < p.sync_ns;
  const elapsed = gap ? 0 : (time - previous!.time) / 1000;
  const flushes = gap ? 0 : w.flushes - p.flushes;
  const date = new Date();
  return {
    time,
    stamp: date.toLocaleTimeString(),
    utc: date.toISOString(),
    report,
    gap,
    values: [
      elapsed ? (w.frames - p.frames) / elapsed : null,
      elapsed ? flushes / elapsed : null,
      flushes ? (w.sync_ns - p.sync_ns) / flushes / 1e6 : null,
      report.queue_depth,
      report.automatic.wal_bytes / 1048576,
      report.deliveries.pending,
    ],
  };
}
type Sample = {
  time: number;
  utc: string;
  stamp: string;
  report: Report;
  gap: boolean;
  values: (number | null)[];
};
function exportSamples(points: Sample[]) {
  const rows = points.map((p) =>
    [p.utc, Number(p.gap), ...p.values, Number(!!p.report.halted)].join(","),
  );
  const header =
    "timestamp_utc,series_start,frames_per_second,flushes_per_second,mean_sync_ms,waiting_writers,active_wal_mib,pending_webhooks,writes_halted";
  download(
    [header, ...rows, ""].join("\r\n"),
    "monitor-" + points.at(-1)!.utc.replace(/[:.]/g, "-") + ".csv",
    "text/csv;charset=utf-8",
  );
}
const fmt = (n: number | null) =>
  n === null ? "—" : n.toLocaleString(undefined, { maximumFractionDigits: 3 });
function Chart({
  points,
  index,
  span,
  cursor,
  preview,
  pin,
}: {
  points: Sample[];
  index: number;
  span: number;
  cursor?: Sample;
  preview: (p?: Sample) => void;
  pin: (p: Sample) => void;
}) {
  const [label, unit, color] = metrics[index];
  const last = points.at(-1)!;
  const measured = points.flatMap((p) =>
    p.values[index] === null ? [] : [p.values[index]],
  );
  const max = measured.length ? Math.max(...measured) : null;
  const selected = cursor ?? last;
  function nearest(e: React.MouseEvent<SVGSVGElement>) {
    const rect = e.currentTarget.getBoundingClientRect();
    const time = last.time - (span * (rect.right - e.clientX)) / rect.width;
    return points.reduce((a, b) =>
      Math.abs(a.time - time) < Math.abs(b.time - time) ? a : b,
    );
  }
  const x = (p: Sample) => 600 * (1 - (last.time - p.time) / span);
  const y = (n: number) => 80 - (70 * n) / (max || 1);
  let path = "",
    move = true;
  return (
    <div className="trend" aria-label={label}>
      <div>
        <strong>{label}</strong>
        <span>{cursor ? selected.stamp : "Peak " + fmt(max)}</span>
      </div>
      <div>
        <output style={{ color }}>{fmt(selected.values[index])}</output> {unit}
      </div>
      <svg
        viewBox="0 0 600 86"
        preserveAspectRatio="none"
        onMouseLeave={() => preview()}
        onMouseMove={(e) => preview(nearest(e))}
        onClick={(e) => pin(nearest(e))}
      >
        <path
          d="M0 6H600M0 43H600M0 80H600M150 0V80M300 0V80M450 0V80"
          stroke="var(--rule,#293443)"
          strokeDasharray="4 4"
        />
        {points.map((p) => {
          const n = p.values[index];
          if (n === null) {
            move = true;
            return null;
          }
          path += (p.gap || move ? "M" : "L") + x(p) + " " + y(n);
          move = false;
          return (
            <circle
              key={p.time}
              cx={x(p)}
              cy={y(n)}
              r={p === selected ? 4 : 1.75}
              fill={color}
            />
          );
        })}
        <path
          d={path}
          fill="none"
          stroke={color}
          strokeWidth="1.7"
          vectorEffect="non-scaling-stroke"
        />
        <path d={"M" + x(selected) + " 0v86"} stroke={color} opacity=".45" />
      </svg>
      <div>
        <span>−{span / 1000}s</span>
        <span>{last.stamp}</span>
      </div>
    </div>
  );
}
export function Dashboard({
  initial,
  api,
  details,
}: {
  initial: Report;
  api: (q: Report, signal: AbortSignal) => Promise<Report>;
  details: (r: Report) => React.ReactNode;
}) {
  const [points, record] = useState(() => [sample(initial)]);
  const [paused, pause] = useState(false),
    [hidden, hide] = useState(document.hidden);
  const [interval, rate] = useState(2),
    [span, windowSize] = useState(60000);
  const [error, warn] = useState("");
  const latest = points.at(-1)!;
  useEffect(() => {
    const change = () => hide(document.hidden);
    document.addEventListener("visibilitychange", change);
    return () => document.removeEventListener("visibilitychange", change);
  }, []);
  const poll = React.useRef(api);
  poll.current = api;
  const first = React.useRef(true);
  useEffect(() => {
    if (paused || hidden) return;
    let stopped = false,
      timer: number,
      controller: AbortController;
    let gap = !first.current;
    first.current = false;
    async function tick() {
      controller = new AbortController();
      const timeout = window.setTimeout(() => controller.abort(), 10000);
      try {
        const report = await poll.current({ op: "monitor" }, controller.signal);
        if (stopped) return;
        const reset = gap;
        record((rows) => {
          const next = sample(report, reset ? undefined : rows.at(-1));
          return [...rows.filter((r) => next.time - r.time <= 300000), next];
        });
        warn("");
        gap = false;
      } catch (e) {
        if (!stopped)
          warn(
            controller.signal.aborted
              ? "Monitor request timed out"
              : (e as Error).message,
          );
        gap = true;
      } finally {
        clearTimeout(timeout);
        if (!stopped) timer = window.setTimeout(tick, interval * 1000);
      }
    }
    timer = window.setTimeout(tick, gap ? 0 : interval * 1000);
    return () => {
      stopped = true;
      clearTimeout(timer);
      controller?.abort();
    };
  }, [paused, hidden, interval]);
  const visible = points.filter((p) => latest.time - p.time <= span);
  const [hover, preview] = useState<Sample>();
  const [pinned, pin] = useState<Sample>();
  useEffect(() => {
    if (pinned && latest.time - pinned.time > span) pin(undefined);
  }, [latest, pinned, span]);
  const cursor = visible.find((p) => p === (pinned ?? hover));
  // Grow the time axis as samples arrive, up to the selected history window.
  const range = Math.min(
    span,
    Math.max(10000, Math.ceil((latest.time - visible[0].time) / 1000) * 1000),
  );
  return (
    <div className="dashboard">
      <div className="telemetry">
        <strong>
          <Activity size={17} />
          {paused || hidden ? "Paused" : error ? "Retrying" : "Live"}
        </strong>
        <span>Last sample {latest.stamp}</span>
        <div className="spacer" />
        <label>
          Interval{" "}
          <select value={interval} onChange={(e) => rate(+e.target.value)}>
            {[1, 2, 5, 10].map((s) => (
              <option key={s} value={s}>
                {s} s
              </option>
            ))}
          </select>
        </label>
        <label>
          History{" "}
          <select value={span} onChange={(e) => windowSize(+e.target.value)}>
            {[30, 60, 300].map((s) => (
              <option key={s} value={s * 1000}>
                {s < 60 ? s + " s" : s / 60 + " min"}
              </option>
            ))}
          </select>
        </label>
        <button onClick={() => pause(!paused)}>
          {paused ? <Play /> : <Pause />}
          {paused ? "Resume" : "Pause"}
        </button>
        <button
          title="Clear chart history"
          aria-label="Clear chart history"
          onClick={() => {
            record([latest]);
            pin(undefined);
            preview(undefined);
          }}
        >
          <RotateCcw />
        </button>
        <button
          title="Download visible monitor samples"
          onClick={() => exportSamples(visible)}
        >
          <Download /> Export CSV
        </button>
      </div>
      {error && <p role="alert">Showing the last successful sample. {error}</p>}
      {latest.report.halted && (
        <p role="alert">
          Writes halted. Verify uncertain commits before retrying.
        </p>
      )}
      <div className="telemetry timeline">
        <span>
          {pinned ? "Pinned" : "Inspect"} · {(cursor ?? latest).stamp}
        </span>
        <input
          type="range"
          aria-label="Inspect monitor sample"
          min={0}
          max={visible.length - 1}
          disabled={visible.length < 2}
          value={visible.indexOf(cursor ?? latest)}
          aria-valuetext={(cursor ?? latest).stamp}
          onChange={(e) => pin(visible[e.target.valueAsNumber])}
        />
        {pinned ? (
          <button
            onClick={() => {
              pin(undefined);
              preview(undefined);
            }}
          >
            Unpin
          </button>
        ) : (
          <span>Click a chart to pin</span>
        )}
      </div>
      <div className="trends">
        {metrics.map(([label], i) => (
          <Chart
            key={label}
            points={visible}
            index={i}
            span={range}
            cursor={cursor}
            preview={preview}
            pin={pin}
          />
        ))}
      </div>
      <p>
        Server-wide counters · Rates use consecutive samples. Mean sync time
        requires a disk flush in the interval.
      </p>
      {details(latest.report)}
    </div>
  );
}

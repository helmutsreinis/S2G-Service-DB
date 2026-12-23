import React, { useMemo, useState } from "react";
import type { Task } from "./trace-library";
import { differences, type Target, type Entry } from "./trace";
import type { Row } from "./schema";

type Point = Target & {
  operation: string;
  before?: Row;
  after?: Row;
  position?: number;
  uncertain?: boolean;
  group?: number;
};
function align(task: Task, mode: string) {
  const points = new Map<string, Point>();
  if (mode === "Events") {
    const occurrences = new Map<string, number>();
    let group = 0,
      last: number | undefined;
    task.entries.forEach((entry: Entry, index) => {
      if (entry.seq !== last) {
        last = entry.seq;
        group++;
      }
      const key = JSON.stringify([entry.table, entry.key]);
      const n = occurrences.get(key) ?? 0;
      occurrences.set(key, n + 1);
      points.set(key + ":" + n, { ...entry, position: index + 1, group });
    });
  } else {
    for (const key of new Set([
      ...task.baseline!.keys(),
      ...task.latest!.keys(),
    ])) {
      const initial = task.baseline!.get(key),
        final = task.latest!.get(key);
      const { table, key: id } = (initial ?? final)!;
      const before = initial?.row,
        after = final?.row;
      if ((mode === "Baseline" && !initial) || (mode === "Final" && !final))
        continue;
      if (
        mode === "Net changes" &&
        !differences(before, after).length &&
        initial &&
        final
      )
        continue;
      points.set(key, {
        table,
        key: id,
        before: mode === "Net changes" ? before : undefined,
        after: mode === "Baseline" ? before : after,
        operation:
          mode !== "Net changes"
            ? "Present"
            : !initial
              ? "Added"
              : !final
                ? "Removed"
                : "Changed",
      });
    }
  }
  return points;
}
function equal(a: Point, b: Point) {
  return (
    a.operation === b.operation &&
    a.position === b.position &&
    a.group === b.group &&
    !!a.before === !!b.before &&
    !!a.after === !!b.after &&
    !differences(a.before, b.before).length &&
    !differences(a.after, b.after).length
  );
}
function rows(a: Task, b: Task, mode: string) {
  const left = align(a, mode),
    right = align(b, mode);
  return [...new Set([...left.keys(), ...right.keys()])].map((id) => {
    const x = left.get(id),
      y = right.get(id),
      record = (x ?? y)!;
    const result = !x
      ? "Only B"
      : !y
        ? "Only A"
        : x.uncertain || y.uncertain
          ? "Incomplete"
          : equal(x, y)
            ? "Same"
            : "Different";
    return {
      id,
      x,
      y,
      result,
      title: record.table + " · " + JSON.stringify(record.key),
    };
  });
}
function brief(p?: Point) {
  return p
    ? (p.position ? "#" + p.position + " · " : "") +
        p.operation +
        (p.uncertain ? " · incomplete" : "") +
        (p.group ? " · commit " + p.group : "")
    : "—";
}
function field(row: Row | undefined, key: string, absent: string) {
  if (!row) return absent;
  return Object.hasOwn(row, key) ? JSON.stringify(row[key]) : "—";
}
function values(p: Point | undefined, key: string, mode: string) {
  if (!p) return "—";
  if (mode === "Final" || mode === "Baseline") return field(p.after, key, "—");
  return (
    field(
      p.before,
      key,
      p.operation === "INSERT" || p.operation === "Added"
        ? "Absent"
        : "Unknown",
    ) +
    " → " +
    field(
      p.after,
      key,
      p.operation === "DELETE" || p.operation === "Removed"
        ? "Deleted"
        : "Unknown",
    )
  );
}
export function TraceComparison({ a, b }: { a: Task; b: Task }) {
  const [mode, setMode] = useState("Events"),
    [query, search] = useState(""),
    [only, toggle] = useState(true),
    [limit, more] = useState(100);
  const all = useMemo(() => rows(a, b, mode), [a, b, mode]);
  const filtered = all.filter(
    (r) =>
      (!only || r.result !== "Same") &&
      (r.title + " " + r.result + " " + brief(r.x) + " " + brief(r.y))
        .toLowerCase()
        .includes(query.toLowerCase()),
  );
  return (
    <>
      <div className="trace-facts">
        {["Different", "Only A", "Only B", "Incomplete", "Same"].map(
          (result) => (
            <span key={result}>
              {result}
              <b>{all.filter((r) => r.result === result).length}</b>
            </span>
          ),
        )}
      </div>
      <div className="trace-head">
        {["Events", "Net changes", "Baseline", "Final"].map((t) => (
          <button
            key={t}
            aria-pressed={t === mode}
            className="quiet"
            onClick={() => setMode(t)}
          >
            {t}
          </button>
        ))}
        <div className="spacer" />
        <label>
          <input
            type="checkbox"
            checked={only}
            onChange={() => toggle(!only)}
          />{" "}
          Differences only
        </label>
        <input
          placeholder="Table, key or change"
          aria-label="Filter comparison"
          value={query}
          onChange={(e) => search(e.target.value)}
        />
      </div>
      <div className="trace-body trace-comparison">
        <div className="match-row">
          <b>Record</b>
          <b>Execution A</b>
          <b>Execution B</b>
          <b>Result</b>
        </div>
        {filtered.slice(0, limit).map(({ id, x, y, title, result }) => {
          const keys = new Set([
            ...differences(x?.before, y?.before),
            ...differences(x?.after, y?.after),
            ...differences(x?.before, x?.after),
            ...differences(y?.before, y?.after),
          ]);
          return (
            <details key={mode + id}>
              <summary className="match-row">
                <strong>{title}</strong>
                <span>{brief(x)}</span>
                <span>{brief(y)}</span>
                <b data-match={result}>{result}</b>
              </summary>
              <table>
                <thead>
                  <tr>
                    <th>Field</th>
                    <th>A</th>
                    <th>B</th>
                  </tr>
                </thead>
                <tbody>
                  {[...keys].map((k) => (
                    <tr key={k}>
                      <th>{k}</th>
                      <td>{values(x, k, mode)}</td>
                      <td>{values(y, k, mode)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </details>
          );
        })}
        {!filtered.length && (
          <p>
            {query
              ? "No records match this filter."
              : only
                ? "No differences in the recorded data for this view."
                : "No records in this view."}
          </p>
        )}
        {limit < filtered.length && (
          <button onClick={() => more(limit + 100)}>Show more</button>
        )}
      </div>
      <small>
        {mode === "Events"
          ? "Events match by table, primary key and occurrence. Positions and commit groups are relative to each run."
          : "Records match by table and primary key. Net changes compare each baseline with its final snapshot."}{" "}
        {(a.unresolved + b.unresolved > 0 ||
          a.entries.some((e) => e.uncertain) ||
          b.entries.some((e) => e.uncertain)) &&
          "Some activity was incomplete. Missing values cannot be verified."}
      </small>
    </>
  );
}

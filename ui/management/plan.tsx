import React, { useState } from "react";
import {
  ArrowDown,
  Braces,
  Database,
  GitMerge,
  Layers,
  LucideIcon,
  Network,
  ScanLine,
  Table2,
  ArrowDownWideNarrow,
  Search,
} from "lucide-react";
import { Row } from "./schema";

type Stage = {
  label: string;
  detail: string;
  icon: LucideIcon;
  properties: Row;
  branch?: string;
};
function show(value: any): string {
  if (typeof value === "number") return value.toLocaleString();
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}
function human(value: string) {
  return value.replaceAll("_", " ").replace(/^./, (s) => s.toUpperCase());
}
function stages(p: Row) {
  const pick = (...fields: string[]) =>
    Object.fromEntries(
      fields.filter((k) => p[k] != null).map((k) => [k, p[k]]),
    );
  const result: Stage[] = [];
  if (p.subquery)
    result.push({
      label: "Subquery",
      detail: "Membership input",
      icon: Layers,
      properties: pick("subquery"),
    });
  const access = Array.isArray(p.access) ? p.access.join(", ") : p.access;
  result.push({
    label: p.method === "scan" ? "Table scan" : human(p.method || "access"),
    detail:
      [p.join_outer, access, p.covering ? "Covering" : ""]
        .filter(Boolean)
        .join(" · ") || "Base relation",
    icon: p.method === "scan" ? ScanLine : Search,
    properties: pick(
      "method",
      "access",
      "covering",
      "spans",
      "probes",
      "statistics_available",
      "visited",
      "pushed_filters",
      "filtered_inputs",
    ),
  });
  if (p.join) {
    const steps: Row[] = p.join_steps?.length
      ? p.join_steps
      : [{ method: p.join_method, column: p.join_access, from: p.join_outer }];
    for (const s of steps)
      result.push({
        label: (s.left ? "Left · " : "") + human(s.method || "join") + " join",
        detail: [s.from, s.to].filter(Boolean).join(" → ") || "Join inputs",
        icon: GitMerge,
        branch: [s.to, s.column].filter(Boolean).join(" · ") || "Inner input",
        properties: {
          ...s,
          ...pick(
            "join_outer",
            "join_method",
            "join_access",
            "join_cost",
            "join_candidates",
            "hash_partitions",
          ),
        },
      });
  }
  if (p.group?.length)
    result.push({
      label: "Group",
      detail: p.group.join(", "),
      icon: Layers,
      properties: pick("group"),
    });
  if (p.sort)
    result.push({
      label: p.sort === "merge" ? "Merge sort" : "Ordered access",
      detail: human(p.sort),
      icon: ArrowDownWideNarrow,
      properties: pick("sort", "order_index", "rank_filtered", "spill_runs"),
    });
  result.push({
    label: "Result",
    detail: p.actual_rows == null ? "Plan only" : show(p.actual_rows) + " rows",
    icon: Table2,
    properties: pick(
      "actual_rows",
      "elapsed_us",
      "estimated_cost",
      "estimated_rows",
      "spill_runs",
    ),
  });
  return result;
}
export function Plan({
  value,
  analyze,
  busy,
}: {
  value: Row;
  analyze: () => void;
  busy: boolean;
}) {
  const [raw, toggle] = useState(false),
    [selected, select] = useState(0);
  const nodes = stages(value),
    node = nodes[selected];
  return (
    <div className="plan">
      <div className="plan-head">
        <Network />
        Execution plan
        {value.actual_rows != null ? (
          <span>Analyzed</span>
        ) : (
          <button
            className="quiet"
            disabled={busy}
            onClick={analyze}
            title="Execute the SELECT and collect real measurements"
          >
            Analyze query
          </button>
        )}
        <div className="spacer" />
        <button className="quiet" onClick={() => toggle(!raw)}>
          {raw ? (
            <>
              <Network />
              Graph
            </>
          ) : (
            <>
              <Braces />
              Raw JSON
            </>
          )}
        </button>
      </div>
      {raw ? (
        <pre className="raw">{JSON.stringify(value, null, 2)}</pre>
      ) : (
        <>
          <div className="plan-metrics">
            {[
              "estimated_rows",
              "estimated_cost",
              "visited",
              "actual_rows",
              "elapsed_us",
            ]
              .filter((k) => value[k] != null)
              .map((k) => (
                <div key={k}>
                  <small>
                    {k === "elapsed_us"
                      ? "Execution time"
                      : k === "estimated_rows"
                        ? "Estimated input rows"
                        : k === "actual_rows"
                          ? "Output rows"
                          : human(k)}
                  </small>
                  <strong>
                    {show(value[k])}
                    {k === "elapsed_us" ? " µs" : ""}
                  </strong>
                </div>
              ))}
          </div>
          <div className="plan-body">
            <div className="plan-flow">
              {nodes.map(({ label, detail, icon: Icon, branch }, i) => (
                <React.Fragment key={i}>
                  {i > 0 && <ArrowDown />}
                  <div className="plan-step">
                    <button
                      aria-pressed={i === selected}
                      onClick={() => select(i)}
                    >
                      <Icon />
                      <span>
                        {label}
                        <small>{detail}</small>
                      </span>
                      <i>{i + 1}</i>
                    </button>
                    {branch && (
                      <div className="plan-branch">
                        <Database />
                        {branch}
                      </div>
                    )}
                  </div>
                </React.Fragment>
              ))}
            </div>
            <div className="plan-info">
              <h3>{node.label}</h3>
              {Object.entries(node.properties).map(
                ([k, v]) =>
                  v != null && (
                    <div key={k}>
                      <span>{human(k)}</span>
                      <code>{show(v)}</code>
                    </div>
                  ),
              )}
              <p>
                Costs are relative work estimates. Timing and join counters
                describe the full query.
              </p>
            </div>
          </div>
        </>
      )}
    </div>
  );
}

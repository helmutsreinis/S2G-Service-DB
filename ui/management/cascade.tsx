import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Clock,
  Eye,
  GitFork,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import { Api, Row } from "./schema";

type Plan = {
  plan: string;
  requester: string;
  approved?: string;
  expires: number;
  used?: boolean;
  table: string;
  id: unknown;
  deleted: number;
  updated: number;
};
type Change = { table: string; row: Row; patch: Row | null };
type Snapshot = {
  admin: boolean;
  actor: string;
  now: number;
  table: string;
  id: unknown;
  rows: Change[];
  deleted: number;
  updated: number;
  plan?: Plan;
  fingerprint: string;
};
const label = (v: unknown) => (typeof v === "string" ? v : JSON.stringify(v));
const waitText = (s: number) =>
  Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");

export function CascadeReview({
  target,
  api,
  close,
}: {
  target: Row;
  api: Api;
  close: (changed: boolean, executed: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [snapshot, show] = useState<Snapshot>(),
    [busy, wait] = useState(true),
    [failure, warn] = useState("");
  const [notice, notify] = useState(""),
    [selected, select] = useState(""),
    [filter, search] = useState("");
  const [confirmed, confirm] = useState(false),
    [typed, type] = useState(""),
    [executed, done] = useState(false);
  const [changed, change] = useState(false),
    [remaining, seconds] = useState(0);
  const plan = snapshot?.plan;
  useEffect(() => {
    const box = dialog.current!;
    box.showModal();
    void load();
    return () => box.close();
  }, []);
  useEffect(() => {
    if (!plan || !snapshot) return;
    const start = performance.now();
    const tick = () =>
      seconds(
        Math.max(
          0,
          plan.expires -
            snapshot.now -
            Math.floor((performance.now() - start) / 1000),
        ),
      );
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [snapshot]);
  async function load(code?: string) {
    wait(true);
    warn("");
    confirm(false);
    type("");
    show(undefined);
    search("");
    select("");
    try {
      const data: Snapshot = await api({
        op: "cascade_preview",
        ...(code ? { plan: code } : target),
      });
      if (
        !Array.isArray(data.rows) ||
        data.rows.length !== data.deleted + data.updated
      )
        throw Error(
          "Complete preview unavailable. Update the server before continuing.",
        );
      show(data);
    } catch (e) {
      warn((e as Error).message);
    } finally {
      wait(false);
    }
  }
  async function perform(action: "submit" | "approve" | "execute") {
    if (!snapshot || busy) return;
    wait(true);
    warn("");
    notify("");
    try {
      const result = await api(
        action === "submit"
          ? {
              op: action,
              table: snapshot.table,
              id: snapshot.id,
              expected_fingerprint: snapshot.fingerprint,
            }
          : action === "approve"
            ? {
                op: action,
                plan: plan!.plan,
                expected_fingerprint: snapshot.fingerprint,
              }
            : { op: action, plan: plan!.plan },
      );
      change(true);
      if (action === "execute") {
        done(true);
        notify(
          "Committed · " +
            result.deleted +
            " deleted · " +
            result.updated +
            " updated",
        );
      } else {
        notify(
          action === "submit"
            ? "Request submitted. Another administrator must approve it."
            : "Approved. Only the requester can execute this plan.",
        );
        await load(action === "submit" ? result.plan : plan!.plan);
      }
    } catch (e) {
      show(undefined);
      change(true);
      warn(
        (e as Error).message +
          " Check the plan status and current data before retrying.",
      );
    } finally {
      wait(false);
    }
  }
  const groups = new Map<string, number>();
  for (const item of snapshot?.rows ?? [])
    groups.set(item.table, (groups.get(item.table) ?? 0) + 1);
  const table = selected || snapshot?.table || "";
  const rows = snapshot?.rows.filter((v) => v.table === table) ?? [];
  const columns = Array.from(new Set(rows.flatMap((r) => Object.keys(r.row))));
  const filtered = rows.filter((v) =>
    JSON.stringify(v.row).toLowerCase().includes(filter.toLowerCase()),
  );
  const own = plan?.requester === snapshot?.actor;
  const canApprove = !!plan && !own && !plan.approved && snapshot?.admin;
  const canExecute = !!plan && own && !!plan.approved;
  const dismiss = () => {
    if (!busy) close(changed, executed);
  };
  return (
    <dialog
      ref={dialog}
      className="cascade"
      aria-label="Cascade delete preview"
      onCancel={(e) => {
        e.preventDefault();
        dismiss();
      }}
    >
      <div className="cascade-title">
        <GitFork />
        <h2>Cascade delete</h2>
        <span>
          <Eye />
          Read-only preview
        </span>
        <div className="spacer" />
        {!executed && (
          <button
            disabled={busy}
            className="quiet"
            onClick={() => {
              notify("");
              void load(plan?.plan);
            }}
          >
            <RefreshCw />
            Recheck
          </button>
        )}
        <button
          disabled={busy}
          title="Close cascade preview"
          className="icon"
          onClick={dismiss}
        >
          <X />
        </button>
      </div>
      {busy && <p role="status">Waiting for the server…</p>}
      {failure && <p role="alert">{failure}</p>}
      {notice && (
        <p className="mint" role="status">
          {notice}
        </p>
      )}
      {snapshot && (
        <>
          <div className="impact-summary">
            <span>
              Root record
              <strong>
                {snapshot.table} · {label(snapshot.id)}
              </strong>
            </span>
            <span>
              Delete<strong>{snapshot.deleted} rows</strong>
            </span>
            <span>
              Set null<strong>{snapshot.updated} rows</strong>
            </span>
            <span>
              Tables<strong>{groups.size}</strong>
            </span>
          </div>
          <div className="impact-body">
            <div className="impact-tables">
              {Array.from(groups)
                .sort(([a], [b]) =>
                  a === snapshot.table
                    ? -1
                    : b === snapshot.table
                      ? 1
                      : a.localeCompare(b),
                )
                .map(([key, n]) => (
                  <button
                    key={key}
                    aria-pressed={key === table}
                    onClick={() => {
                      select(key);
                      search("");
                    }}
                  >
                    {key}
                    <b>{n}</b>
                  </button>
                ))}
            </div>
            <div className="impact-data">
              <div className="bar">
                <strong>{table}</strong>
                <input
                  aria-label="Filter preview rows"
                  placeholder="Filter preview rows"
                  value={filter}
                  onChange={(e) => search(e.target.value)}
                />
              </div>
              <div className="impact-scroll">
                <table>
                  <thead>
                    <tr>
                      <th>Effect</th>
                      {columns.map((c) => (
                        <th key={c}>{c}</th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {filtered.map(({ row, patch }, i) => (
                      <tr key={i}>
                        <td className={patch ? "gold" : "delete-text"}>
                          {patch ? "Set null" : "Delete"}
                        </td>
                        {columns.map((k) => (
                          <td key={k}>
                            <span>
                              {Object.hasOwn(row, k) ? label(row[k]) : "—"}
                            </span>
                            {patch && Object.hasOwn(patch, k) && (
                              <strong className="gold"> → NULL</strong>
                            )}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
                {!filtered.length && <p>No matching rows.</p>}
              </div>
            </div>
          </div>
          {!executed && (
            <div className="approval-line">
              {plan ? (
                <>
                  <span>
                    <Clock />{" "}
                    {remaining ? waitText(remaining) + " left" : "Expired"} ·
                    Requested by {plan.requester} ·{" "}
                    {plan.approved
                      ? "Approved by " + plan.approved
                      : "Awaiting approval"}
                  </span>
                  {canApprove && (
                    <button
                      disabled={busy || !remaining}
                      onClick={() => perform("approve")}
                    >
                      <ShieldCheck />
                      Approve reviewed plan
                    </button>
                  )}
                  {canExecute && !confirmed && (
                    <button
                      disabled={busy || !remaining}
                      className="danger"
                      onClick={() => confirm(true)}
                    >
                      Execute approved plan…
                    </button>
                  )}
                  {canExecute && confirmed && (
                    <>
                      <label>
                        Type DELETE{" "}
                        <input
                          aria-label="Type DELETE"
                          autoComplete="off"
                          value={typed}
                          onChange={(e) => type(e.target.value)}
                        />
                      </label>
                      <button
                        disabled={busy || !remaining || typed !== "DELETE"}
                        className="danger"
                        onClick={() => perform("execute")}
                      >
                        Confirm cascade delete
                      </button>
                    </>
                  )}
                </>
              ) : (
                <>
                  <span>
                    <AlertTriangle />A different administrator must approve
                    within five minutes.{" "}
                    {snapshot.admin
                      ? "Use a non-admin operator to request a plan you can approve."
                      : ""}
                  </span>
                  <button disabled={busy} onClick={() => perform("submit")}>
                    Request approval
                  </button>
                </>
              )}
            </div>
          )}
          {executed && (
            <div className="approval-line">
              <span>
                <CheckCircle2 />
                The preview above shows the original rows. Refresh other open
                results before editing.
              </span>
              <button onClick={dismiss}>Done</button>
            </div>
          )}
        </>
      )}
    </dialog>
  );
}

export function Approvals({
  report,
  api,
  reload,
}: {
  report: { plans: Plan[]; actor: string; admin: boolean; now: number };
  api: Api;
  reload: () => void;
}) {
  const [selected, open] = useState<Plan>();
  const [all, toggle] = useState(false);
  const [now, clock] = useState(report.now);
  useEffect(() => {
    const start = performance.now();
    clock(report.now);
    const timer = setInterval(
      () => clock(report.now + Math.floor((performance.now() - start) / 1000)),
      1000,
    );
    return () => clearInterval(timer);
  }, [report]);
  const plans = report.plans
    .filter((p) => all || (!p.used && p.expires > now))
    .sort((a, b) => b.expires - a.expires);
  return (
    <div className="approval-list">
      <div className="bar">
        <h3>{report.admin ? "Cascade requests" : "My cascade requests"}</h3>
        <label>
          <input
            type="checkbox"
            checked={all}
            onChange={(e) => toggle(e.target.checked)}
          />
          Include used and expired
        </label>
      </div>
      <p>
        Review the exact rows before approval. Only the requester can run an
        approved plan. A change to the affected data or permissions invalidates
        the plan.
      </p>
      {!plans.length && (
        <p>
          No matching requests. Right-click a result row to preview a cascade.
        </p>
      )}
      {plans.map((p) => (
        <div key={p.plan} className="approval-line">
          <strong>
            {p.table} · {label(p.id)}
          </strong>
          <span>
            {p.deleted} deletes · {p.updated} updates · {p.requester}
          </span>
          <span>
            {p.used
              ? "Executed"
              : p.expires <= now
                ? "Expired"
                : (p.approved
                    ? "Approved by " + p.approved
                    : "Awaiting approval") +
                  " · " +
                  waitText(p.expires - now)}
          </span>
          <button disabled={p.used || p.expires <= now} onClick={() => open(p)}>
            Review rows
          </button>
        </div>
      ))}
      {selected && (
        <CascadeReview
          api={api}
          target={{ plan: selected.plan }}
          close={(changed) => {
            open(undefined);
            if (changed) reload();
          }}
        />
      )}
    </div>
  );
}

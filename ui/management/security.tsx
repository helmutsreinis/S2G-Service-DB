import React, { useState } from "react";

type Data = Record<string, any>;
type Props = {
  users: Data[];
  tables: string[];
  busy: boolean;
  work: (f: () => Promise<void>) => void;
  api: (q: Data) => Promise<Data>;
  reload: () => Promise<void>;
};

function verbs(mask: number) {
  return (
    ["Read", "Insert", "Update", "Delete"]
      .filter((_, i) => mask & (1 << i))
      .join(", ") || "None"
  );
}
function pair(bits: number[]) {
  return "Database · " + verbs(bits[0]) + " / Table · " + verbs(bits[1]);
}
const actions: Record<string, string> = {
  preview_access: "Set table access",
  protect_table: "Protect a table by tenant",
  set_tenant: "Assign a tenant",
  set_columns: "Restrict columns",
  set_auditor: "Manage audit access",
  set_monitor: "Manage monitoring access",
  revoke_sessions: "End account sessions",
};
function columns(input: FormDataEntryValue | null) {
  return String(input || "")
    .split(",")
    .map((x) => x.trim().toLowerCase())
    .filter(Boolean);
}
export function Security({ users, tables, api, work, busy, reload }: Props) {
  const accounts = users.filter((u) => !u.role && u.name !== "admin");
  const [op, choose] = useState("preview_access");
  const [account, pick] = useState(accounts[0]?.name || "");
  const [table, target] = useState(tables[0] || "");
  const [review, show] = useState<Data | null>(null);
  const [notice, notify] = useState("");
  const profile = accounts.find((u) => u.name === account)?.restrictions;
  const fields = profile?.columns[table];
  const useAccount = op !== "protect_table";
  const useTable = ["protect_table", "set_columns", "preview_access"].includes(
    op,
  );
  const disabled = (useAccount && !account) || (useTable && !table);
  function reset() {
    show(null);
    notify("");
  }
  function preview(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const q: Data = { op };
    if (useAccount) q.user = account;
    if (useTable) q.table = table;
    if (op === "preview_access") q.level = data.get("level");
    if (op === "protect_table") q.column = data.get("column");
    if (op === "set_tenant") q.tenant = data.get("tenant");
    if (op === "set_auditor") q.enabled = data.get("auditor") === "yes";
    if (op === "set_monitor") q.enabled = data.get("monitor") === "yes";
    if (op === "set_columns") {
      q.read = columns(data.get("read"));
      q.write = columns(data.get("write"));
    }
    reset();
    work(async () => {
      if (op === "preview_access") {
        const plan = await api(q);
        show({
          plan,
          q: { ...q, op: "apply_access", fingerprint: plan.fingerprint },
        });
      } else {
        const policy = await api({ op: "security_policy" });
        if (op !== "revoke_sessions") q.revision = policy.revision;
        if (op === "protect_table" && policy.tables[table]) {
          throw Error("Table already protected by " + policy.tables[table]);
        }
        show({ q, prior: policy.accounts[account] });
      }
    });
  }
  function apply() {
    if (!review) return;
    work(async () => {
      show(null);
      await api(review.q);
      notify(
        "Saved · " +
          actions[op] +
          " · " +
          [review.q.user, review.q.table].filter(Boolean).join(" / "),
      );
      await reload();
    });
  }
  const p = review?.plan;
  return (
    <div className="entry security">
      <h3>Access and tenant policies</h3>
      <form onSubmit={preview} onChange={reset}>
        <fieldset disabled={busy}>
          <div className="security-fields">
            <label>
              Change
              <select value={op} onChange={(e) => choose(e.target.value)}>
                {Object.entries(actions).map(([v, title]) => (
                  <option key={v} value={v}>
                    {title}
                  </option>
                ))}
              </select>
            </label>
            {useAccount && (
              <label>
                Account
                <select
                  required
                  value={account}
                  onChange={(e) => pick(e.target.value)}
                >
                  {!accounts.length && <option value="">No accounts</option>}
                  {accounts.map((u) => (
                    <option key={u.name} value={u.name}>
                      {u.name}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {useTable && (
              <label>
                Table
                <select
                  required
                  value={table}
                  onChange={(e) => target(e.target.value)}
                >
                  {tables.map((t) => (
                    <option key={t}>{t}</option>
                  ))}
                </select>
              </label>
            )}
            {op === "preview_access" && (
              <label>
                Target access
                <select name="level">
                  <option value="R">Read only</option>
                  <option value="RW">Read and write</option>
                  <option value="none">No access</option>
                </select>
              </label>
            )}
            {op === "protect_table" && (
              <label>
                Tenant column
                <input
                  name="column"
                  required
                  placeholder="tenant_id"
                  pattern="[A-Za-z0-9_]{1,100}"
                />
              </label>
            )}
            {op === "set_tenant" && (
              <label>
                Tenant ID
                <input
                  name="tenant"
                  required
                  maxLength={100}
                  placeholder="north"
                />
              </label>
            )}
            {op === "set_monitor" && (
              <label>
                Monitoring access
                <select name="monitor">
                  <option value="no">Revoke</option>
                  <option value="yes">Grant</option>
                </select>
              </label>
            )}
            {op === "set_auditor" && (
              <label>
                Audit access
                <select name="auditor">
                  <option value="no">Revoke</option>
                  <option value="yes">Grant</option>
                </select>
              </label>
            )}
            {op === "set_columns" && (
              <React.Fragment key={account + table}>
                <label>
                  Readable columns
                  <input
                    name="read"
                    required
                    defaultValue={fields?.read.join(", ")}
                    placeholder="id, name"
                  />
                </label>
                <label>
                  Writable columns
                  <input
                    name="write"
                    defaultValue={fields?.write.join(", ")}
                    placeholder="name"
                  />
                </label>
              </React.Fragment>
            )}
          </div>
          {op === "set_columns" && (
            <p>
              Separate fields with commas. Include the primary key in readable
              columns. Only readable fields can be writable. Column restrictions
              block delete plans.
            </p>
          )}
          {op === "protect_table" && (
            <p>
              Permanent binding. All rows need a valid tenant ID. Unassigned
              accounts lose access and webhook routes must be retired first.
            </p>
          )}
          {op === "set_tenant" && (
            <p>
              Assignment closes existing sessions and limits this account to
              protected tables. Tenant IDs are case sensitive.
            </p>
          )}
          {op === "set_auditor" && (
            <p>
              Audit readers can inspect redacted records across all tenants.
              Only unassigned human accounts qualify.
            </p>
          )}
          {op === "set_monitor" && (
            <p>Monitor shows store-wide health totals. Only unassigned human accounts qualify. Changing access ends current sessions.</p>
          )}
          <button disabled={disabled}>Review change</button>
        </fieldset>
      </form>
      {review && (
        <div className="security-preview">
          {p ? (
            <>
              <h3>
                {p.user} · {p.table}
              </h3>
              <p>
                Effective access · {verbs(p.before)} → {verbs(p.after)}
              </p>
              <p>
                Inherited grants · {pair(p.inherited)}
                <br />
                Inherited denials · {pair(p.role_deny)}
              </p>
              <p>
                Direct grants · {pair(p.direct)}
                <br />
                Direct denials · {pair(p.direct_deny)}
              </p>
              <p>
                Replace table grants with {verbs(p.grant)}. Deny {verbs(p.deny)}
                .
              </p>
              {p.restrictions && (
                <p>
                  Tenant · {p.restrictions.tenant || "Unassigned"} · Existing
                  column and service limits still apply.
                </p>
              )}
              {!p.applicable && (
                <p role="alert">
                  The requested access is blocked by other restrictions.
                </p>
              )}
            </>
          ) : (
            <>
              <h3>
                {actions[op]} ·{" "}
                {[review.q.user, review.q.table].filter(Boolean).join(" / ")}
              </h3>
              {op === "set_tenant" && (
                <p>
                  {review.prior?.tenant || "Unassigned"} → {review.q.tenant}
                </p>
              )}
              {op === "set_columns" && (
                <p>
                  Read · {review.q.read.join(", ")}
                  <br />
                  Write · {review.q.write.join(", ") || "None"}
                </p>
              )}
              {op === "protect_table" && (
                <p>Use {review.q.column} as the permanent tenant column.</p>
              )}
              {op === "set_monitor" && (
                <p>{review.q.enabled ? "Grant" : "Revoke"} store-wide monitoring access and end active sessions.</p>
              )}
              {op === "set_auditor" && (
                <p>
                  {review.q.enabled ? "Grant" : "Revoke"} global audit access
                </p>
              )}
            </>
          )}
          <div className="bar">
            <button
              className="primary"
              disabled={busy || p?.applicable === false}
              onClick={apply}
            >
              Confirm change
            </button>
            <button disabled={busy} onClick={reset}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {notice && <p role="status">{notice}</p>}
    </div>
  );
}

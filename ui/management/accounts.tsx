import React, { useEffect, useState } from "react";
import { UserPlus, ShieldCheck, Check, Minus } from "lucide-react";
import { Api, Row } from "./schema";

const verbs = ["read", "insert", "update", "delete"];
export function Accounts({
  users,
  api,
  busy,
  work,
  reload,
}: {
  users: Row[];
  api: Api;
  busy: boolean;
  work: (fn: () => Promise<void>) => void;
  reload: () => Promise<void>;
}) {
  const accounts = users.filter((u) => !u.role);
  const [creating, create] = useState(false),
    [view, inspect] = useState(false);
  const [name, choose] = useState(""),
    [peer, compare] = useState(""),
    [filter, search] = useState(""),
    [diff, only] = useState(false);
  const [first, load] = useState<Row>(),
    [second, other] = useState<Row>(),
    [error, warn] = useState(""),
    [notice, tell] = useState("");
  const user = name || accounts[0]?.name;
  const get = React.useRef(api);
  get.current = api;
  useEffect(() => {
    if (!view || !user) return;
    const stop = new AbortController();
    const rights = (id: string) =>
      get.current({ op: "grants", user: id }, stop.signal);
    load(undefined);
    other(undefined);
    warn("");
    Promise.all([rights(user), peer ? rights(peer) : undefined])
      .then(([a, b]) => {
        if (!stop.signal.aborted) {
          load(a);
          other(b);
        }
      })
      .catch((e) => {
        if (!stop.signal.aborted) warn(e.message);
      });
    return () => stop.abort();
  }, [user, peer, view, users]);
  const entries = Object.keys(first?.effective ?? {}).filter(
    (t) =>
      t.toLowerCase().includes(filter.trim().toLowerCase()) &&
      (!second ||
        !diff ||
        verbs.some(
          (k) => first?.effective[t]?.[k] !== second.effective[t]?.[k],
        )),
  );
  function submit(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const form = e.currentTarget,
      fields = new FormData(form);
    const account = String(fields.get("account")).trim().toLowerCase();
    const password = String(fields.get("password"));
    const length = new TextEncoder().encode(password).length;
    if (length < 12 || length > 256 || password !== fields.get("confirm")) {
      tell("Enter matching passwords of 12 to 256 UTF-8 bytes.");
      return;
    }
    work(async () => {
      form.reset();
      await api({ op: "user", user: account, password });
      create(false);
      choose(account);
      compare("");
      inspect(true);
      tell(
        "Created " +
          account +
          ". Assign table access below before the operator signs in.",
      );
      await reload();
    });
  }
  const options = accounts.map((u) => (
    <option key={u.name} value={u.name}>
      {u.name}
      {!u.active ? " (disabled)" : ""}
    </option>
  ));
  return (
    <div className="accounts">
      <div className="bar">
        <button
          disabled={busy}
          onClick={() => {
            create(!creating);
            tell("");
          }}
        >
          <UserPlus />
          New operator
        </button>
        <button
          disabled={busy}
          onClick={() => inspect(!view)}
          aria-pressed={view}
        >
          <ShieldCheck />
          Effective access
        </button>
        {notice && <span role="status">{notice}</span>}
      </div>
      {creating && (
        <form onSubmit={submit}>
          <p>
            Creates a non-admin login with no table grants. Use a separate
            account to request cascade approvals.
          </p>
          <div className="bar">
            <label>
              Operator name
              <input
                required
                name="account"
                autoComplete="off"
                maxLength={100}
                pattern="[A-Za-z0-9_]+"
              />
            </label>
            <label>
              Password
              <input
                required
                name="password"
                autoComplete="new-password"
                type="password"
              />
            </label>
            <label>
              Repeat password
              <input
                required
                name="confirm"
                type="password"
                autoComplete="new-password"
              />
            </label>
            <button className="primary" disabled={busy}>
              Create operator
            </button>
          </div>
        </form>
      )}
      {view && (
        <div className="access">
          <div className="bar">
            <label>
              Primary login
              <select value={user} onChange={(e) => choose(e.target.value)}>
                {options}
              </select>
            </label>
            <label>
              Compare with
              <select value={peer} onChange={(e) => compare(e.target.value)}>
                <option value="">None</option>
                {options}
              </select>
            </label>
            <input
              placeholder="Filter tables"
              aria-label="Filter effective access"
              value={filter}
              onChange={(e) => search(e.target.value)}
            />
            {peer && (
              <label>
                <input
                  type="checkbox"
                  checked={diff}
                  onChange={(e) => only(e.target.checked)}
                />
                Differences only
              </label>
            )}
          </div>
          {error && <p role="alert">{error}</p>}
          <p>
            Table permissions reported by PulseDB. Column restrictions, tenant
            policies and account status still apply.
          </p>
          {first && (
            <div className="access-list">
              <table>
                <thead>
                  <tr>
                    <th>Table</th>
                    <th>Login</th>
                    {verbs.map((v) => (
                      <th key={v}>{v}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {entries.map((t) => (
                    <React.Fragment key={t}>
                      {(second ? [first, second] : [first]).map((r, i) => (
                        <tr key={i}>
                          <td>{i ? "" : t}</td>
                          <td>{i ? peer : user}</td>
                          {verbs.map((v) => (
                            <td
                              key={v}
                              className={
                                second &&
                                first.effective[t]?.[v] !==
                                  second.effective[t]?.[v]
                                  ? "different"
                                  : ""
                              }
                            >
                              {r.effective[t]?.[v] ? (
                                <Check aria-label="Allowed" className="mint" />
                              ) : (
                                <Minus aria-label="Unavailable" />
                              )}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </React.Fragment>
                  ))}
                </tbody>
              </table>
              {!entries.length && <p>No matching tables</p>}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

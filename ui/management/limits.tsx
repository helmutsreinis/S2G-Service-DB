import React, { useEffect, useState } from "react";
type Data = Record<string, any>;
type Rule = {
  rps: number;
  burst: number;
  failures: number;
  cooldown_ms: number;
};
type Policy = {
  revision: number;
  max_pending: number;
  max_records: number;
  max_bytes: number;
  hosts: Record<string, Rule>;
};
function pretty(n: number) {
  return n.toLocaleString("en-US");
}
function bytes(n: number) {
  return n >= 1048576
    ? (n / 1048576).toFixed(1) + " MiB"
    : n >= 1024
      ? (n / 1024).toFixed(1) + " KiB"
      : pretty(n) + " B";
}
function duration(ms: number | null) {
  if (ms == null) return "—";
  if (ms < 1000) return pretty(ms) + " ms";
  if (ms < 60000) return (ms / 1000).toFixed(1) + " s";
  return pretty(Math.floor(ms / 60000)) + " min";
}
function Meter({
  name,
  used,
  total,
  size = false,
}: {
  name: string;
  used: number;
  total: number;
  size?: boolean;
}) {
  const show = size ? bytes : pretty;
  return (
    <div className="wh-meter">
      <div className="wh-line">
        <span>{name}</span>
        <b>
          {show(used)} / {show(total)}
        </b>
      </div>
      <progress
        className={used >= total ? "full" : ""}
        max={total}
        value={used}
        aria-label={name}
      />
    </div>
  );
}
function Status({ data, issuer = false }: { data?: Data; issuer?: boolean }) {
  const state = data?.state || "idle";
  return (
    <div className="wh-health">
      <div className="wh-line">
        <strong>{issuer ? "Token issuer" : "Receiver"} circuit</strong>
        <span
          className={
            "wh-chip " +
            (state === "closed" ? "ok" : state === "idle" ? "" : "warn")
          }
        >
          {state === "closed" ? "Closed · ready" : state}
        </span>
      </div>
      <div className="wh-metrics">
        {[
          ["Starts", pretty(data?.starts || 0)],
          ["Failures", pretty(data?.failures || 0)],
          ["Opened", pretty(data?.opens || 0)],
          ["Wait", duration(data?.wait_ms || 0)],
        ].map(([label, n]) => (
          <div key={label}>
            <small>{label}</small>
            <strong>{n}</strong>
          </div>
        ))}
      </div>
    </div>
  );
}
const fields = [
  ["Requests per second", "rps", 1, 100000],
  ["Burst size", "burst", 1, 10000],
  ["Failures to open", "failures", 1, 100],
  ["Cooldown (ms)", "cooldown_ms", 100, 3600000],
] as const;
const caps = [
  ["Pending events", "max_pending", 1, 1000000],
  ["Total records", "max_records", 1, 1000000],
  ["Reserved bytes", "max_bytes", 4096, 201326592],
] as const;
export default function Limits({
  initial,
  api,
  active,
}: {
  initial: Data;
  api: (q: Data) => Promise<Data>;
  active: boolean;
}) {
  const [host, select] = useState("fixture"),
    [draft, edit] = useState<Policy | null>(null),
    [live, update] = useState(initial);
  const [busy, lock] = useState(false),
    [error, fail] = useState(""),
    [notice, say] = useState("");
  const q = live.queue,
    policy: Policy = draft || q.limits,
    workers = live.workers;
  const hosts = new Set<string>(["fixture", ...Object.keys(policy.hosts)]),
    issuers = new Set<string>();
  for (const entry of initial.endpoints) {
    hosts.add(new URL(entry.url).hostname);
    if (entry.token_url) {
      const name = new URL(entry.token_url).hostname;
      hosts.add(name);
      issuers.add(name);
    }
  }
  const rule = policy.hosts[host] || q.default_host;
  function change(p: Policy) {
    edit(p);
    say("");
    fail("");
  }
  async function refresh() {
    update(await api({ op: "webhook_workspace", workers_only: true }));
  }
  useEffect(() => {
    if (!active) return;
    let live = true;
    api({ op: "webhook_workspace", workers_only: true })
      .then((v) => {
        if (live) update(v);
      })
      .catch((e) => {
        if (live) fail(String(e));
      });
    return () => {
      live = false;
    };
  }, [active]);
  async function run(save: boolean) {
    if (busy) return;
    lock(true);
    fail("");
    say("");
    try {
      if (save) {
        if (
          !confirm(
            "Apply these limits to all hooks in this store? Changes take effect immediately. Existing events are kept. A full queue rejects new matching writes.",
          )
        )
          return;
        const queue = await api({
          op: "set_delivery_policy",
          limits: policy,
          confirm: true,
        });
        update({ ...live, queue });
        edit(null);
        say("Delivery limits saved");
      }
      await refresh();
    } catch (e) {
      fail(e instanceof Error ? e.message : "Unable to update delivery limits");
    } finally {
      lock(false);
    }
  }
  const outdated = draft && draft.revision !== q.limits.revision;
  return (
    <fieldset className="wh-policy" disabled={busy}>
      <div className="wh-heading">
        <h3>Delivery limits</h3>
        <span className="wh-chip">Store policy · {q.limits.revision}</span>
        <div className="spacer" />
        <button onClick={() => run(false)}>Refresh metrics</button>
        {draft && (
          <button
            onClick={() => {
              edit(null);
              fail("");
              say("");
            }}
          >
            Discard edits
          </button>
        )}
        <button
          className="primary"
          disabled={!draft || !!outdated}
          onClick={() => run(true)}
        >
          Save limits
        </button>
      </div>
      {error && <p role="alert">{error}</p>}
      {notice && <p role="status">{notice}</p>}
      {outdated && (
        <p role="alert">
          Another administrator changed the policy. Discard edits to load the
          latest settings.
        </p>
      )}
      <div className="wh-layout wh-policy-grid">
        <section className="wh-card">
          <div className="wh-heading">
            <h3>Destination traffic</h3>
            <div className="spacer" />
            <span className="wh-chip">
              {workers?.per_host} concurrent per host
            </span>
          </div>
          <label>
            Destination host
            <select value={host} onChange={(e) => select(e.target.value)}>
              {[...hosts].map((k) => (
                <option key={k} value={k}>
                  {k === "fixture" ? "Local receiver · fixture" : k}
                </option>
              ))}
            </select>
          </label>
          <p>
            All hooks to this host share one rate limit. A batch uses one
            request.
          </p>
          <div className="wh-grid">
            {fields.map(([title, k, min, max]) => (
              <label key={k}>
                {title}
                <input
                  type="number"
                  min={min}
                  max={max}
                  value={rule[k]}
                  onChange={(e) =>
                    change({
                      ...policy,
                      hosts: {
                        ...policy.hosts,
                        [host]: { ...rule, [k]: Number(e.target.value) },
                      },
                    })
                  }
                />
              </label>
            ))}
          </div>
          <small>
            After consecutive transient failures the circuit opens. One probe
            runs after cooldown. A successful response resumes delivery.
          </small>
          <Status data={workers?.destinations[host]} />
          {issuers.has(host) && (
            <Status issuer data={workers?.destinations["issuer:" + host]} />
          )}
          <div className="wh-line">
            <small>
              HTTP client pools · {workers?.clients.built || 0} built ·{" "}
              {workers?.clients.hits || 0} cache hits
            </small>
            <button
              disabled={!policy.hosts[host]}
              onClick={() => {
                const hosts = { ...policy.hosts };
                delete hosts[host];
                change({ ...policy, hosts });
              }}
            >
              Use defaults
            </button>
          </div>
        </section>
        <section className="wh-card">
          <div className="wh-heading">
            <h3>Queue storage</h3>
            <div className="spacer" />
            <span className="wh-chip">All hooks</span>
          </div>
          <Meter name="Pending" used={q.pending} total={q.limits.max_pending} />
          <Meter
            name="Retained and pending"
            used={q.records}
            total={q.limits.max_records}
          />
          <Meter
            name="Storage reserved"
            used={q.reserved_bytes}
            total={q.limits.max_bytes}
            size
          />
          <div className="wh-line">
            <small>Oldest pending event</small>
            <b>{duration(q.oldest_ms)}</b>
          </div>
          <div className="wh-pairs">
            <h3>Capacity limits</h3>
            <div className="wh-grid">
              {caps.map(([title, k, min, max]) => (
                <label key={k}>
                  {title}
                  <input
                    type="number"
                    min={min}
                    max={max}
                    value={policy[k]}
                    onChange={(e) =>
                      change({ ...policy, [k]: Number(e.target.value) })
                    }
                  />
                </label>
              ))}
            </div>
            <small>
              Pending events reserve space for retries. Completed records count
              until retention removes them. New matching writes fail if they
              would exceed a limit.
            </small>
          </div>
          {q.pending >= q.limits.max_pending ||
          q.records >= q.limits.max_records ||
          q.reserved_bytes >= q.limits.max_bytes ? (
            <p role="alert">
              Queue at capacity. Review pending deliveries and history retention
              before retrying.
            </p>
          ) : null}
        </section>
      </div>
    </fieldset>
  );
}

import React, { useEffect, useRef, useState } from "react";
type Data = Record<string, any>;
type Batch = { rows: Data[]; next: Data | null; bytes: number; budget: number };
type Props = {
  first: Batch;
  query: Data;
  api: (q: Data, signal?: AbortSignal) => Promise<any>;
  busy: boolean;
};
export function Paged({ first, query, api, busy }: Props) {
  const [batch, show] = useState(first);
  const [history, remember] = useState<(Data | null)[]>([null]);
  const [pending, wait] = useState(false);
  const [error, warn] = useState("");
  const start = history.at(-1)?.read ?? 0;
  // Retain only one page ahead and cursor positions for reverse navigation.
  const ahead = useRef<Promise<Batch | Error> | null>(null);
  function load(cursor: Data | null, signal?: AbortSignal): Promise<Batch> {
    return api(
      {
        ...query,
        page: { ...query.page, cursor },
        statement_id: crypto.randomUUID(),
      },
      signal,
    );
  }
  useEffect(() => {
    const controller = new AbortController();
    ahead.current = batch.next
      ? load(batch.next, controller.signal).catch((e) => e)
      : null;
    return () => controller.abort();
  }, [batch]);
  async function go(forward: boolean) {
    wait(true);
    warn("");
    try {
      const next = await (forward
        ? (ahead.current ?? load(batch.next))
        : load(history.at(-2) ?? null));
      if (next instanceof Error) throw next;
      ahead.current = null;
      remember(forward ? [...history, batch.next] : history.slice(0, -1));
      show(next);
    } catch (e) {
      ahead.current = null;
      warn((e as Error).message);
    } finally {
      wait(false);
    }
  }
  return (
    <>
      <div className="pager">
        <strong>
          {batch.rows.length
            ? "Rows " +
              (start + 1).toLocaleString() +
              "–" +
              (start + batch.rows.length).toLocaleString()
            : "No rows returned"}
        </strong>
        <span>
          Page {history.length} ·{" "}
          {Math.ceil(batch.bytes / 1024).toLocaleString()} KiB
        </span>
        <div className="spacer" />
        <button
          disabled={pending || busy || history.length === 1}
          onClick={() => go(false)}
        >
          Previous
        </button>
        <button
          disabled={pending || busy || !batch.next}
          onClick={() => go(true)}
        >
          Next
        </button>
      </div>
      {error && <p role="alert">{error}</p>}
      {batch.rows.length > 0 && (
        <VirtualGrid key={history.length} rows={batch.rows} start={start} />
      )}
    </>
  );
}
export function VirtualGrid({
  rows,
  start = 0,
}: {
  rows: Data[];
  start?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [top, scroll] = useState(0);
  const [cell, inspect] = useState<{
    field: string;
    value: any;
    index: number;
  } | null>(null);
  const fields = React.useMemo(
    () => Array.from(new Set(rows.flatMap((r) => Object.keys(r)))),
    [rows],
  );
  const height = 38,
    from = Math.max(0, Math.floor(top / height) - 5),
    to = Math.min(rows.length, from + 32);
  const spacer = (n: number) =>
    n > 0 ? (
      <tr aria-hidden="true">
        <td
          colSpan={fields.length}
          style={{ height: n * height, padding: 0, border: 0 }}
        />
      </tr>
    ) : null;
  return (
    <>
      <div
        ref={ref}
        className="scroll virtual"
        onScroll={(e) => scroll(e.currentTarget.scrollTop)}
      >
        <table aria-rowcount={rows.length + 1}>
          <thead>
            <tr>
              {fields.map((f) => (
                <th key={f}>{f}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {spacer(from)}
            {rows.slice(from, to).map((row, i) => (
              <tr key={from + i} aria-rowindex={from + i + 2}>
                {fields.map((field) => {
                  const v = row[field];
                  return (
                    <td key={field}>
                      <button
                        className="cell"
                        onClick={() =>
                          inspect({
                            field,
                            value: v,
                            index: start + from + i + 1,
                          })
                        }
                      >
                        {v == null ? (
                          <em>NULL</em>
                        ) : typeof v === "object" ? (
                          Array.isArray(v) ? (
                            "Array · " + v.length
                          ) : (
                            "JSON"
                          )
                        ) : (
                          String(v).slice(0, 240)
                        )}
                      </button>
                    </td>
                  );
                })}
              </tr>
            ))}
            {spacer(rows.length - to)}
          </tbody>
        </table>
      </div>
      {cell && (
        <div className="detail">
          <button onClick={() => inspect(null)}>Close</button>
          <strong>
            Row {cell.index} · {cell.field}
          </strong>
          <pre>
            {typeof cell.value === "string"
              ? cell.value
              : JSON.stringify(cell.value, null, 2)}
          </pre>
        </div>
      )}
    </>
  );
}
export function ExportTable({
  table,
  token,
  busy,
}: {
  table: string;
  token: string;
  busy: boolean;
}) {
  const [status, set] = useState("");
  const [controller, track] = useState<AbortController | null>(null);
  useEffect(() => () => controller?.abort(), [controller]);
  async function save() {
    const stop = new AbortController();
    track(stop);
    set("");
    let sink: FileSystemWritableFileStream | undefined;
    try {
      if (!(window as any).showSaveFilePicker)
        throw Error("Open in Chrome or Edge to stream directly to a file.");
      const handle = await (window as any).showSaveFilePicker({
        suggestedName: table + ".ndjson",
      });
      const r = await fetch("/export", {
        method: "POST",
        headers: {
          Authorization: "Bearer " + token,
          "Content-Type": "application/json",
        },
        body: JSON.stringify({ table }),
        signal: stop.signal,
      });
      if (!r.ok || !r.body)
        throw Error(
          (await r.json().catch(() => ({}))).message ||
            "Export unavailable. Check access and retry.",
        );
      sink = await handle.createWritable();
      let n = 0;
      const reader = r.body.getReader();
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        await sink!.write(value);
        n += value.length;
        set((n / 1048576).toFixed(2) + " MiB written");
      }
      await sink!.close();
      sink = undefined;
      set("Saved " + (n / 1048576).toFixed(2) + " MiB");
    } catch (e) {
      await sink?.abort().catch(() => {});
      set(
        (e as Error).name === "AbortError"
          ? "Export cancelled"
          : "Export incomplete. " + (e as Error).message,
      );
    } finally {
      stop.abort();
      track(null);
    }
  }
  return (
    <>
      <span role="status">{status}</span>
      {controller ? (
        <button onClick={() => controller.abort()}>Cancel export</button>
      ) : (
        <button
          disabled={busy}
          title={
            "All accessible rows of " + table + ", independent of SQL filters"
          }
          onClick={save}
        >
          Export table · NDJSON
        </button>
      )}
    </>
  );
}

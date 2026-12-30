import React, { useEffect, useRef, useState } from "react";
import { GitMerge, RefreshCw } from "lucide-react";
import type { Change, GridConfig } from "./grid-edit";
import { Row, checkSchema, readValue, validateOriginal } from "./schema";

type Choice = "mine" | "database";
type Field = {
  key: string;
  old: unknown;
  mine: unknown;
  live: unknown;
  automatic?: Choice;
};
type Item = {
  index: number;
  key: string;
  live: Row | null;
  kind: Change["kind"];
  fields: Field[];
};
type Choices = Record<string, Choice>;

function same(a: unknown, b: unknown) {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
}

// Work with the returned snapshot, never the displayed sort or filter order.
// Inserts with generated keys can't collide with a specific existing row here.
async function compare(
  config: GridConfig,
  source: Row[],
  changes: Map<number, Change>,
  signal: AbortSignal,
) {
  const { table, schema, api } = config;
  const keys = schema.pk.split(",");
  const lookup = [...changes].flatMap(([index, change]) => {
    const row = change.kind === "insert" ? change.row : source[index];
    if (change.kind === "insert" && keys.some((k) => row[k] == null)) return [];
    validateOriginal(row, schema);
    const id = keys.map((k) => row[k]);
    return [
      {
        index,
        change,
        key: keys.map((k) => k + " = " + readValue(row[k])).join(", "),
        id: id.length === 1 ? id[0] : id,
      },
    ];
  });
  const result: (Row | null)[] = lookup.length
    ? await api({ op: "get_many", table, ids: lookup.map((r) => r.id) }, signal)
    : [];
  if (!Array.isArray(result) || result.length !== lookup.length)
    throw Error("Incomplete comparison. Refresh to try again.");
  await checkSchema(api, table, schema, signal);
  const items: Item[] = [];
  for (const [i, { index, change, key }] of lookup.entries()) {
    const live = result[i];
    if (live !== null) validateOriginal(live, schema);
    const old = source[index];
    if (change.kind === "insert" && !live) continue;
    const fields: Field[] = [];
    let stale = false;
    for (const k of Object.keys(schema.fields)) {
      const before = old?.[k];
      const current = live?.[k];
      const edited = Object.hasOwn(change.row, k);
      const mine = edited ? change.row[k] : before;
      const changed = !same(before, current);
      if (changed) stale = true;
      if (live && old && !changed && !edited) continue;
      if (!old && !edited) continue;
      const automatic =
        !edited || same(mine, current)
          ? "database"
          : !changed
            ? "mine"
            : undefined;
      fields.push({ key: k, old: before, mine, live: current, automatic });
    }
    if (!live || !old || stale)
      items.push({ index, key, live, kind: change.kind, fields });
  }
  return items;
}

function resolveDraft(
  source: Row[],
  changes: Map<number, Change>,
  items: Item[],
  choices: Choices,
) {
  const remaining = new Map(changes);
  const fresh = new Map<number, Row | null>();
  for (const { index, kind, live, fields } of items) {
    if (kind !== "insert") fresh.set(index, live);
    if (!live || kind === "insert" || kind === "delete") {
      if (choices[index] === "database") remaining.delete(index);
      continue;
    }
    // Send only chosen deltas. The normal commit guards use the new baseline.
    const patch = Object.fromEntries(
      fields
        .filter((f) => (f.automatic ?? choices[index + "." + f.key]) === "mine")
        .map((f) => [f.key, f.mine]),
    );
    if (Object.keys(patch).length)
      remaining.set(index, { kind: "update", row: patch });
    else remaining.delete(index);
  }
  const next: Row[] = [];
  const indices = new Map<number, number>();
  source.forEach((row, i) => {
    const current = fresh.has(i) ? fresh.get(i) : row;
    if (current) {
      indices.set(i, next.length);
      next.push(current);
    }
  });
  const draft = new Map<number, Change>();
  let inserted = 0;
  for (const [i, change] of remaining) {
    const index =
      change.kind === "insert" ? next.length + inserted++ : indices.get(i)!;
    draft.set(index, change);
  }
  return { next, draft };
}

export function ConflictReview({
  config,
  source,
  changes,
  close,
  apply,
}: {
  config: GridConfig;
  source: Row[];
  changes: Map<number, Change>;
  close: () => void;
  apply: (source: Row[], changes: Map<number, Change>) => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [items, setItems] = useState<Item[]>();
  const [error, warn] = useState("");
  const [choices, choose] = useState<Choices>({});
  const [revision, refresh] = useState(0);
  useEffect(() => {
    ref.current?.showModal();
    const controller = new AbortController();
    const { signal } = controller;
    compare(config, source, changes, signal)
      .then((rows) => {
        if (!signal.aborted) setItems(rows);
      })
      .catch((e) => {
        if (!signal.aborted) warn(e.message);
      });
    return () => controller.abort();
  }, [revision]);
  const pending = (items ?? []).reduce(
    (n, item) =>
      n +
      (item.kind === "update" && item.live
        ? item.fields.filter(
            (f) => !f.automatic && !choices[item.index + "." + f.key],
          ).length
        : choices[item.index]
          ? 0
          : 1),
    0,
  );
  function option(id: string, value: Choice, label: string) {
    return (
      <button
        className="quiet"
        aria-pressed={choices[id] === value}
        onClick={() => choose({ ...choices, [id]: value })}
      >
        {label}
      </button>
    );
  }
  return (
    <dialog
      ref={ref}
      className="draft-dialog visual-dialog"
      aria-labelledby="conflict-heading"
      onCancel={close}
    >
      <header>
        <h2 id="conflict-heading">
          <GitMerge /> Resolve conflicts
        </h2>
        <button
          className="quiet"
          disabled={!items && !error}
          onClick={() => {
            setItems(undefined);
            warn("");
            choose({});
            refresh(revision + 1);
          }}
        >
          <RefreshCw /> Refresh
        </button>
      </header>
      <p>
        <strong>{config.table}</strong> · {changes.size} staged · Edits to
        different fields merge automatically. Applying updates your draft only.
      </p>
      {error && <p role="alert">{error}</p>}
      {!items && !error && <p role="status">Reading current values…</p>}
      {items && !items.length && (
        <p role="status">
          No conflicting primary keys or changed rows found. Check unique values
          in your draft, then retry.
        </p>
      )}
      <div className="draft-body">
        {items?.map(({ index, key, kind, live, fields }) => {
          const merge = live && kind === "update";
          return (
            <section key={index} className="draft-section">
              <h3>
                <span>{kind}</span> {key}
              </h3>
              {!live && (
                <p>
                  This row was deleted or is no longer visible. Discard its
                  draft or cancel to keep your work.
                </p>
              )}
              {kind === "insert" && (
                <p>
                  This primary key is already in use. Discard the insert or
                  cancel and edit its key.
                </p>
              )}
              {live && kind === "delete" && (
                <p>
                  The row has changed. Deleting the latest version may also
                  delete related records.
                </p>
              )}
              <div className="draft-scroll">
                <table>
                  <thead>
                    <tr>
                      <th>Column</th>
                      {kind !== "insert" && <th>Original</th>}
                      {kind !== "delete" && <th>My draft</th>}
                      {live && <th>Current database</th>}
                      {merge && <th>Resolution</th>}
                    </tr>
                  </thead>
                  <tbody>
                    {fields.map((f) => {
                      const id = index + "." + f.key;
                      return (
                        <tr key={f.key}>
                          <td>
                            <code>{f.key}</code>
                          </td>
                          {kind !== "insert" && (
                            <td>
                              <code>{readValue(f.old)}</code>
                            </td>
                          )}
                          {kind !== "delete" && (
                            <td
                              className={
                                merge && (f.automatic ?? choices[id]) === "mine"
                                  ? "picked"
                                  : ""
                              }
                            >
                              <code>{readValue(f.mine)}</code>
                            </td>
                          )}
                          {live && (
                            <td
                              className={
                                merge &&
                                (f.automatic ?? choices[id]) === "database"
                                  ? "picked"
                                  : ""
                              }
                            >
                              <code>{readValue(f.live)}</code>
                            </td>
                          )}
                          {merge && (
                            <td>
                              {f.automatic ? (
                                <span>
                                  {same(f.mine, f.live)
                                    ? "Already matches"
                                    : f.automatic === "mine"
                                      ? "Keep mine"
                                      : "Use database"}
                                </span>
                              ) : (
                                <div className="draft-choice">
                                  {option(id, "mine", "Keep mine")}
                                  {option(id, "database", "Use database")}
                                </div>
                              )}
                            </td>
                          )}
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
              {!merge && (
                <div className="draft-choice">
                  {option(
                    String(index),
                    "database",
                    live && kind === "delete" ? "Keep row" : "Discard draft",
                  )}
                  {live &&
                    kind === "delete" &&
                    option(String(index), "mine", "Delete latest")}
                </div>
              )}
            </section>
          );
        })}
      </div>
      <div className="modal-actions">
        <span role="status">
          {items?.length
            ? pending
              ? pending + (pending === 1 ? " choice left" : " choices left")
              : "Ready to apply"
            : ""}
        </span>
        <button onClick={close}>Cancel</button>
        <button
          className="primary"
          disabled={!items?.length || !!pending}
          onClick={() => {
            if (!items?.length || pending) return;
            const { next, draft } = resolveDraft(
              source,
              changes,
              items,
              choices,
            );
            apply(next, draft);
          }}
        >
          Apply to draft
        </button>
      </div>
    </dialog>
  );
}

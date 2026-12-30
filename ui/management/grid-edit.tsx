import React, { useEffect, useRef, useState } from "react";
import {
  Check,
  CornerUpLeft,
  DatabaseZap,
  GitMerge,
  WandSparkles,
  Plus,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import {
  Api,
  generated,
  readValue,
  Row,
  Schema,
  parseInput,
  validateOriginal,
  valueText,
} from "./schema";
import { ConflictReview } from "./conflict-review";
import { DataGenerator } from "./data-generator";

export type GridConfig = {
  table: string;
  schema: Schema;
  api: Api;
  busy: boolean;
  lock: (flag: boolean) => void;
  reload: () => void;
};
export type Change = { kind: "insert" | "update" | "delete"; row: Row };
type Cell = { i: number; key: string; text: string };

function command(table: string, schema: Schema, old: Row, change: Change) {
  if (change.kind === "insert") return { op: "insert", table, row: change.row };
  validateOriginal(old, schema);
  const keys = schema.pk.split(",").map((k) => old[k]);
  const changed = Object.keys(change.row);
  const fields = Object.keys(schema.fields);
  const version = schema.rules?.row_version;
  // Every guarded mutation checks the key order as well as original values.
  // A database row version covers all columns on wide tables.
  const guard =
    version && old[version] != null
      ? [version]
      : fields.length <= 32
        ? fields
        : change.kind === "delete"
          ? fields
          : changed;
  if (guard.length > 32)
    throw Error(
      "PulseDB checks up to 32 fields per row. Use a row version or a narrower edit.",
    );
  return {
    op: change.kind,
    table,
    key_columns: schema.pk,
    id: keys.length === 1 ? keys[0] : keys,
    equals: Object.fromEntries(guard.map((k) => [k, old[k] ?? null])),
    ...(change.kind === "delete" ? {} : { row: change.row }),
  };
}

function InsertRow({
  config,
  close,
  add,
}: {
  config: GridConfig;
  close: () => void;
  add: (row: Row) => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [error, warn] = useState(""),
    [values, set] = useState<Record<string, string | null>>({});
  useEffect(() => {
    ref.current?.showModal();
  }, []);
  return (
    <dialog ref={ref} className="visual-dialog" onCancel={close}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          try {
            const row = Object.fromEntries(
              Object.entries(values).map(([k, v]) => [
                k,
                v === null ? null : parseInput(v, config.schema.fields[k]),
              ]),
            );
            add(row);
          } catch (e) {
            warn((e as Error).message);
          }
        }}
      >
        <h2>Insert row</h2>
        <p>{config.table} · Leave fields untouched for their defaults.</p>
        {Object.entries(config.schema.fields)
          .filter(([k]) => !generated(config.schema, k))
          .map(([k, type]) => (
            <label key={k} className="insert-field">
              <span>
                {k}
                {config.schema.required.includes(k) ? " *" : ""}
                <small>{type}</small>
              </span>
              <input
                aria-label={"Insert " + k}
                placeholder={values[k] === null ? "NULL" : "Default"}
                value={values[k] ?? ""}
                onChange={(e) => set({ ...values, [k]: e.target.value })}
              />
              <button
                type="button"
                className="quiet"
                disabled={config.schema.required.includes(k)}
                onClick={() => set({ ...values, [k]: null })}
              >
                NULL
              </button>
              <button
                type="button"
                className="icon"
                title={"Reset " + k}
                onClick={() => {
                  const copy = { ...values };
                  delete copy[k];
                  set(copy);
                }}
              >
                <RotateCcw />
              </button>
            </label>
          ))}
        {error && <p role="alert">{error}</p>}
        <div className="modal-actions">
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button className="primary">Stage insert</button>
        </div>
      </form>
    </dialog>
  );
}

export function useGridEdits(loaded: Row[], config?: GridConfig) {
  const [rebased, setRebased] = useState<Row[]>();
  const source = rebased ?? loaded;
  const [changes, set] = useState<Map<number, Change>>(new Map()),
    [cell, edit] = useState<Cell | null>(null),
    [conflict, setConflict] = useState(false),
    [resolving, resolve] = useState(false),
    [generating, generate] = useState(false),
    [adding, insert] = useState(false);
  const [error, warn] = useState(""),
    [posting, post] = useState(false),
    [uncertain, unknown] = useState(false);
  const review = useRef<HTMLDialogElement>(null),
    opId = useRef("");
  const rows = React.useMemo(() => {
    if (!changes.size) return source;
    const next = source.slice();
    for (const [i, c] of changes)
      if (c.kind !== "delete") next[i] = { ...source[i], ...c.row };
    return next;
  }, [source, changes]);
  const pending = !!(
    changes.size ||
    cell ||
    adding ||
    posting ||
    resolving ||
    generating
  );
  const lock = config?.lock;
  useEffect(() => {
    lock?.(pending);
    return () => lock?.(false);
  }, [pending, lock]);
  useEffect(() => {
    if (!pending) return;
    function prevent(e: BeforeUnloadEvent) {
      e.preventDefault();
      e.returnValue = true;
    }
    window.addEventListener("beforeunload", prevent);
    return () => window.removeEventListener("beforeunload", prevent);
  }, [pending]);
  const base = { source, rows, changes, cell, pending };
  if (!config)
    return {
      ...base,
      start: undefined,
      editable: undefined,
      editor: null,
      controls: null,
      action: undefined,
      error: "",
    };
  const { schema, table, busy, api, reload } = config;
  const blocked = busy || posting || uncertain;
  const keys = schema.pk.split(",");
  function stage(i: number, change?: Change) {
    const items = new Map(changes);
    if (change) items.set(i, change);
    else {
      items.delete(i);
      if (i >= source.length) {
        const added = [...items.values()].filter((c) => c.kind === "insert");
        for (const j of items.keys()) if (j >= source.length) items.delete(j);
        added.forEach((c, j) => items.set(source.length + j, c));
      }
    }
    set(items);
    if (!items.size) setConflict(false);
    warn("");
    opId.current = "";
  }
  function editable(i: number, key: string) {
    return (
      !blocked &&
      !cell &&
      changes.get(i)?.kind !== "delete" &&
      !generated(schema, key) &&
      Object.hasOwn(schema.fields, key) &&
      (!keys.includes(key) || i >= source.length)
    );
  }
  function start(i: number, key: string, initial?: string) {
    if (!editable(i, key)) return;
    if (!changes.has(i) && changes.size >= 64) {
      warn("Commit or roll back these 64 rows before editing more.");
      return;
    }
    warn("");
    const value = rows[i][key];
    edit({
      i,
      key,
      text:
        initial ??
        (schema.fields[key] === "json" && value != null
          ? JSON.stringify(value)
          : valueText(value)),
    });
  }
  function accept(isNull = false) {
    if (!cell) return;
    const { key, i, text } = cell;
    try {
      const v = isNull ? null : parseInput(text, schema.fields[key]);
      const row = { ...changes.get(i)?.row, [key]: v };
      if (
        i < source.length &&
        JSON.stringify(v) === JSON.stringify(source[i][key] ?? null)
      )
        delete row[key];
      stage(
        i,
        Object.keys(row).length
          ? { kind: i < source.length ? "update" : "insert", row }
          : undefined,
      );
      edit(null);
    } catch (e) {
      warn((e as Error).message);
    }
  }
  function rollback() {
    set(new Map());
    setConflict(false);
    edit(null);
    insert(false);
    warn("");
    opId.current = "";
    if (uncertain) reload();
  }
  async function commit() {
    review.current?.close();
    if (posting || !changes.size || busy) return;
    let commands: Row[];
    try {
      commands = [...changes].map(([i, c]) =>
        command(table, schema, source[i], c),
      );
      if (commands.length > 64) throw Error("Commit up to 64 rows at a time.");
    } catch (e) {
      warn((e as Error).message);
      return;
    }
    post(true);
    warn("");
    // Operation receipts allow a lost reply to be retried with exactly the same payload.
    opId.current ||= crypto.randomUUID();
    try {
      await api({
        op: "atomic",
        versions: true,
        commands,
        operation_id: opId.current,
      });
    } catch (e) {
      const err = e as Error & { code?: string; step?: number };
      if (!err.code || err.code === "UNKNOWN") {
        unknown(true);
        warn(
          "Commit outcome unknown. Retry this exact batch or reload to verify the stored rows.",
        );
      } else if (
        !uncertain &&
        (err.code === "GUARD_FAILED" || err.code === "CONFLICT")
      ) {
        setConflict(true);
        warn(
          "A row changed or disappeared. The entire batch was rejected. Resolve conflicts to review your draft.",
        );
      } else if (
        !uncertain &&
        err.code === "DUPLICATE_KEY" &&
        [...changes.values()].some((c) => c.kind === "insert")
      ) {
        setConflict(true);
        warn(
          "Duplicate key. Check your draft or resolve conflicts to compare existing primary keys.",
        );
      } else if (err.message.includes("operation IDs require")) {
        warn(
          "The SQL session has an open transaction. Discard these local grid edits and finish that transaction in SQL first.",
        );
      } else warn("Commit rejected. " + err.message);
      post(false);
      return;
    }
    post(false);
    unknown(false);
    setConflict(false);
    set(new Map());
    reload();
  }
  const editor = cell && (
    <div className="inline-edit">
      <textarea
        key={cell.i + ":" + cell.key}
        rows={1}
        wrap="off"
        spellCheck={false}
        autoFocus
        onFocus={(e) => {
          const el = e.currentTarget;
          el.setSelectionRange(el.value.length, el.value.length);
          el.scrollIntoView({ block: "nearest", inline: "nearest" });
        }}
        aria-label={"Edit " + cell.key}
        value={cell.text}
        onChange={(e) => edit({ ...cell, text: e.target.value })}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            accept();
          }
          if (e.key === "Escape") {
            edit(null);
            warn("");
          }
        }}
      />
      <button className="icon" title="Stage value" onClick={() => accept()}>
        <Check />
      </button>
      {!schema.required.includes(cell.key) && (
        <button className="quiet" onClick={() => accept(true)}>
          NULL
        </button>
      )}
      <button
        className="icon"
        title="Cancel cell edit"
        onClick={() => {
          edit(null);
          warn("");
        }}
      >
        <X />
      </button>
    </div>
  );
  const controls = (
    <div className="edit-tools">
      <button
        className="quiet"
        onClick={() => insert(true)}
        disabled={blocked || !!cell || changes.size >= 64}
      >
        <Plus />
        Add row
      </button>
      {conflict && !uncertain ? (
        <button data-guide="resolve-conflicts" onClick={() => resolve(true)} disabled={blocked || !!cell}>
          <GitMerge /> Resolve conflicts
        </button>
      ) : (
        !schema.collection &&
        !changes.size && (
          <button
            className="quiet"
            onClick={() => generate(true)}
            data-guide="generate-data"
            disabled={blocked || pending}
          >
            <WandSparkles /> Generate data
          </button>
        )
      )}
      <button
        className="icon"
        title="Reload table"
        onClick={reload}
        disabled={pending || busy}
      >
        <RotateCcw />
      </button>
      <span>
        {changes.size
          ? changes.size + " staged"
          : cell
            ? "Enter to stage · Esc to cancel"
            : "Double-click, F2 or type to edit"}
      </span>
      <div className="spacer" />
      <button
        className="quiet"
        disabled={!pending || posting}
        onClick={rollback}
      >
        <CornerUpLeft />
        {uncertain ? "Reload" : "Rollback"}
      </button>
      <button
        className={changes.size ? "primary" : "quiet"}
        disabled={!changes.size || !!cell || posting || busy}
        onClick={() => review.current?.showModal()}
      >
        <DatabaseZap />
        {posting ? "Committing…" : uncertain ? "Retry commit" : "Commit"}
      </button>
      <dialog ref={review} className="visual-dialog review-edits">
        <h2>Review changes</h2>
        <p>
          {table} · {changes.size} {changes.size === 1 ? "row" : "rows"} in one
          atomic commit
        </p>
        {[...changes].map(([i, c]) => (
          <div key={i} className={"diff " + c.kind}>
            <strong>
              {c.kind.toUpperCase()}{" "}
              {c.kind !== "insert" &&
                keys.map((k) => k + " = " + readValue(source[i][k])).join(", ")}
            </strong>
            {c.kind === "delete" ? (
              <p>
                Deleting this row can also delete related records through
                cascading foreign keys.
              </p>
            ) : (
              Object.entries(c.row).map(([k, v]) => (
                <div key={k}>
                  <code>{k}</code>
                  {c.kind === "update" && <del>{readValue(source[i][k])}</del>}
                  <ins>{readValue(v)}</ins>
                </div>
              ))
            )}
          </div>
        ))}
        <div className="modal-actions">
          <button onClick={() => review.current?.close()}>Cancel</button>
          <button className="primary" onClick={commit}>
            Commit changes
          </button>
        </div>
      </dialog>
      {adding && (
        <InsertRow
          config={config}
          close={() => insert(false)}
          add={(row) => {
            stage(rows.length, { kind: "insert", row });
            insert(false);
          }}
        />
      )}
      {generating && (
        <DataGenerator
          config={config}
          close={() => generate(false)}
          stage={(rows) => {
            set(
              new Map(
                rows.map((row, i) => [
                  source.length + i,
                  { kind: "insert", row },
                ]),
              ),
            );
            opId.current = "";
            warn("");
            generate(false);
          }}
        />
      )}
      {resolving && (
        <ConflictReview
          config={config}
          source={source}
          changes={changes}
          close={() => resolve(false)}
          apply={(fresh, draft) => {
            setRebased(fresh);
            set(draft);
            opId.current = "";
            warn("");
            resolve(false);
            setConflict(false);
            if (!draft.size) reload();
          }}
        />
      )}
    </div>
  );
  function action(i: number) {
    const existing = changes.get(i);
    return (
      <div className="row-actions">
        {existing && (
          <button
            className="icon"
            disabled={blocked || !!cell}
            title="Undo row changes"
            onClick={() => stage(i)}
          >
            <CornerUpLeft />
          </button>
        )}
        {!existing && (
          <button
            className="icon"
            disabled={blocked || !!cell || changes.size >= 64}
            title="Stage row deletion"
            onClick={() => stage(i, { kind: "delete", row: {} })}
          >
            <Trash2 />
          </button>
        )}
      </div>
    );
  }
  return { ...base, start, editable, editor, controls, action, error };
}

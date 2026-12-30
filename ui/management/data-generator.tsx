import React, { useEffect, useRef, useState } from "react";
import { Dices, WandSparkles } from "lucide-react";
import type { GridConfig } from "./grid-edit";
import {
  Row,
  Schema,
  checkNumbers,
  checkSchema,
  generated,
  parseInput,
  readValue,
} from "./schema";

type Setting = { mode: string; text: string };
type Preview = { rows: Row[]; sequence: string };
const randomSeed = () =>
  String(crypto.getRandomValues(new Uint32Array(1))[0] % 100000);

function hasDefault(schema: Schema, column: string) {
  return (
    Object.hasOwn(schema.defaults ?? {}, column) ||
    Object.hasOwn(schema.rules?.literals ?? {}, column)
  );
}

function hint(schema: Schema, column: string, type: string) {
  const parent = schema.foreign.find((f) => f.col.split(",").includes(column));
  if (parent) return "Keys from " + parent.parent + " (" + parent.target + ")";
  if (hasDefault(schema, column)) return "Database default";
  if (Object.hasOwn(schema.rules?.enums ?? {}, column))
    return "Declared enum values";
  if (
    ["int", "bigint"].includes(type) &&
    [schema.pk, ...schema.unique].some((key) => key.split(",").includes(column))
  )
    return "Continue after highest key";
  return "Synthetic " + type;
}

function buildRule({ mode, text }: Setting, type: string) {
  if (mode === "fixed") return { mode, value: parseInput(text, type) };
  if (mode === "sequence") return { mode, start: parseInput(text, type) };
  if (mode === "pattern") {
    if (!text.includes("{n}")) throw Error("Include {n} in the pattern.");
    return { mode, text };
  }
  return { mode };
}

export function DataGenerator({
  config,
  close,
  stage,
}: {
  config: GridConfig;
  close: () => void;
  stage: (rows: Row[]) => void;
}) {
  const { table, schema, api } = config;
  const dialog = useRef<HTMLDialogElement>(null);
  const request = useRef<{ id: string; controller: AbortController } | null>(
    null,
  );
  const [count, setCount] = useState("8");
  const [seed, setSeed] = useState(randomSeed);
  const [settings, setSettings] = useState<Record<string, Setting>>({});
  const [preview, show] = useState<Preview>();
  const [error, warn] = useState("");
  const [loading, wait] = useState(false);
  const fields = Object.entries(schema.fields);
  useEffect(() => {
    dialog.current?.showModal();
    return () => {
      const pending = request.current;
      if (pending) {
        pending.controller.abort();
        void api({ op: "cancel", statement_id: pending.id }).catch(() => {});
      }
    };
  }, []);
  async function generate() {
    if (request.current) return;
    const id = crypto.randomUUID();
    const controller = new AbortController();
    const { signal } = controller;
    request.current = { id, controller };
    warn("");
    wait(true);
    try {
      if (!/^\d+$/.test(count) || +count < 1 || +count > 64)
        throw Error("Enter a row count from 1 to 64.");
      if (!/^\d+$/.test(seed) || +seed > 4294967295)
        throw Error("Enter a seed from 0 to 4294967295.");
      const rules = Object.fromEntries(
        Object.entries(settings)
          .filter(([, v]) => v.mode !== "auto")
          .map(([k, setting]) => {
            try {
              return [k, buildRule(setting, schema.fields[k])];
            } catch (e) {
              throw Error(k + " — " + (e as Error).message);
            }
          }),
      );
      await checkSchema(api, table, schema, signal);
      const result = await api(
        {
          op: "generate_rows",
          table,
          count: +count,
          seed: +seed,
          rules,
          statement_id: id,
          statement_timeout_ms: 30000,
        },
        signal,
      );
      if (
        result?.table !== table ||
        !Array.isArray(result.rows) ||
        result.rows.length !== +count ||
        result.rows.some(
          (row: Row) =>
            !row ||
            typeof row !== "object" ||
            Array.isArray(row) ||
            Object.keys(row).some(
              (k) => !Object.hasOwn(schema.fields, k) || generated(schema, k),
            ),
        )
      )
        throw Error("Incomplete preview. Try again.");
      checkNumbers(result.rows);
      if (!signal.aborted) show(result);
    } catch (e) {
      if (!signal.aborted) warn((e as Error).message);
    } finally {
      request.current = null;
      if (!signal.aborted) wait(false);
    }
  }
  return (
    <dialog
      className="draft-dialog visual-dialog"
      ref={dialog}
      onCancel={close}
      onChange={() => warn("")}
      aria-labelledby="generator-heading"
    >
      <header>
        <h2 id="generator-heading">
          <WandSparkles /> Data generator
        </h2>
        <span>{preview ? "2 / 2 · Review rows" : "1 / 2 · Column rules"}</span>
      </header>
      <p>
        <strong>{table}</strong> ·{" "}
        {preview
          ? count +
            (+count === 1
              ? " row validated on snapshot "
              : " rows validated on snapshot ") +
            preview.sequence +
            " · Seed " +
            seed
          : "Preview up to 64 rows. Reuse a seed to repeat the sample on unchanged data."}
      </p>
      {preview ? (
        <>
          <div className="draft-body draft-scroll">
            <table>
              <thead>
                <tr>
                  <th>#</th>
                  {fields.map(([k]) => (
                    <th key={k}>{k}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {preview.rows.map((row, i) => (
                  <tr key={i}>
                    <td>{i + 1}</td>
                    {fields.map(([k]) => (
                      <td key={k}>
                        {Object.hasOwn(row, k) ? (
                          <code>{readValue(row[k])}</code>
                        ) : (
                          <em>On insert</em>
                        )}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="draft-note">
            Staging leaves the rows editable. Commit checks them again, assigns
            defaults and can trigger webhooks.
          </p>
        </>
      ) : (
        <>
          <fieldset disabled={loading} className="draft-inputs">
            <label>
              Rows{" "}
              <input
                type="number"
                value={count}
                min="1"
                max="64"
                onChange={(e) => setCount(e.target.value)}
              />
            </label>
            <label>
              Seed{" "}
              <input
                type="number"
                value={seed}
                min="0"
                max="4294967295"
                onChange={(e) => setSeed(e.target.value)}
              />
            </label>
            <button
              className="quiet"
              title="New seed"
              onClick={() => {
                warn("");
                setSeed(randomSeed());
              }}
            >
              <Dices /> Shuffle
            </button>
          </fieldset>
          <div className="draft-body draft-scroll">
            <table>
              <thead>
                <tr>
                  <th>Column</th>
                  <th>Rule</th>
                  <th>Value or source</th>
                </tr>
              </thead>
              <tbody>
                {fields.map(([k, type]) => {
                  const { mode, text } = Object.hasOwn(settings, k)
                    ? settings[k]
                    : { mode: "auto", text: "" };
                  const db = generated(schema, k);
                  const required =
                    schema.required.includes(k) ||
                    schema.pk.split(",").includes(k);
                  const set = (s: Setting) =>
                    setSettings({ ...settings, [k]: s });
                  return (
                    <tr key={k}>
                      <td>
                        <code>
                          {k}
                          {required ? " *" : ""}
                        </code>
                        <small>{type}</small>
                      </td>
                      {db ? (
                        <>
                          <td>Generated</td>
                          <td>
                            <em>On insert</em>
                          </td>
                        </>
                      ) : (
                        <>
                          <td>
                            <select
                              disabled={loading}
                              aria-label={"Rule for " + k}
                              value={mode}
                              onChange={(e) => {
                                const mode = e.target.value;
                                set({
                                  mode,
                                  text:
                                    mode === "sequence"
                                      ? "1"
                                      : mode === "pattern"
                                        ? k + "-{n}"
                                        : "",
                                });
                              }}
                            >
                              <option value="auto">Automatic</option>
                              <option value="fixed">Fixed value</option>
                              {["int", "bigint"].includes(type) && (
                                <option value="sequence">Sequence</option>
                              )}
                              {["varchar", "text"].includes(type) && (
                                <option value="pattern">Pattern</option>
                              )}
                              {hasDefault(schema, k) && (
                                <option value="default">
                                  Database default
                                </option>
                              )}
                              {!required && <option value="null">NULL</option>}
                            </select>
                          </td>
                          <td>
                            {mode === "auto" ? (
                              hint(schema, k, type)
                            ) : mode === "null" ? (
                              "NULL"
                            ) : mode === "default" ? (
                              "On insert"
                            ) : (
                              <>
                                <input
                                  aria-label={"Value for " + k}
                                  disabled={loading}
                                  placeholder={
                                    mode === "sequence"
                                      ? "Start at"
                                      : mode === "pattern"
                                        ? "Item-{n}"
                                        : type
                                  }
                                  value={text}
                                  onChange={(e) =>
                                    set({ mode, text: e.target.value })
                                  }
                                />
                                {mode === "pattern" && (
                                  <small>{"{n} starts at 1"}</small>
                                )}
                              </>
                            )}
                          </td>
                        </>
                      )}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </>
      )}
      {error && <p role="alert">{error}</p>}
      <div className="modal-actions">
        <span role="status">
          {loading
            ? "Checking constraints…"
            : preview
              ? "No rows written"
              : "* Required"}
        </span>
        <button onClick={close}>Cancel</button>
        {preview ? (
          <>
            <button onClick={() => show(undefined)}>Edit rules</button>
            <button className="primary" onClick={() => stage(preview.rows)}>
              Stage {count} {+count === 1 ? "row" : "rows"}
            </button>
          </>
        ) : (
          <button className="primary" disabled={loading} onClick={generate}>
            Preview rows
          </button>
        )}
      </div>
    </dialog>
  );
}

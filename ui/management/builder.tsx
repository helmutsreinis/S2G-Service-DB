import React, { useState } from "react";
import {
  ArrowDownWideNarrow,
  ChevronDown,
  ChevronUp,
  Code2,
  Filter,
  GitMerge,
  KeyRound,
  Link2,
  ListTree,
  Play,
  Plus,
  Table2,
  TableProperties,
  X,
} from "lucide-react";
import { IntegrationDialog } from "./integration-dialog";
import { projection, Source } from "./integration";
import { Catalog, OpenQuery, Row, parseInput } from "./schema";
import type { ViewAction } from "./save-view";

type Join = { name: string; kind: string; source: string; target: string };
type Field = { col: string; fn: string; alias: string; sort: string };
type FilterRow = { col: string; op: string; text: string };
const alias = (i: number) => "t" + (i + 1);
const qualified = (i: number, key: string) => alias(i) + "." + key;
const column = (col: string): Field => ({ col, fn: "", alias: "", sort: "" });
const numeric = ["bigint", "int", "double", "decimal"];
const ops = [
  "=",
  "<>",
  ">",
  ">=",
  "<",
  "<=",
  "LIKE",
  "ILIKE",
  "IS NULL",
  "IS NOT NULL",
];
function suggest(schema: Catalog, from: string[], name: string): Join {
  const edge = (i: number, source: string, target: string) => ({
    name,
    kind: "INNER",
    source: qualified(i, source),
    target,
  });
  for (const [i, t] of from.entries()) {
    const out = schema[t].foreign.find(
      (f) => f.parent === name && !f.col.includes(","),
    );
    if (out) return edge(i, out.col, out.target);
    const back = schema[name].foreign.find(
      (f) => f.parent === t && !f.col.includes(","),
    );
    if (back) return edge(i, back.target, back.col);
  }
  return { name, kind: "INNER", source: "", target: "" };
}
function highlight(sql: string) {
  return sql
    .split(
      /(\b(?:SELECT|DISTINCT|FROM|JOIN|INNER|LEFT|ON|WHERE|ILIKE|LIKE|IS|NOT|NULL|AND|OR|GROUP BY|AS|ORDER BY|DESC|ASC|LIMIT|OFFSET|SUM|COUNT|AVG|MIN|MAX)\b|@p\d+)/g,
    )
    .map((token, i) =>
      i % 2 ? (
        <span key={i} className={token.startsWith("@") ? "param" : "keyword"}>
          {token}
        </span>
      ) : (
        token
      ),
    );
}

export function Builder({
  viewAction,
  active,
  schema,
  initial,
  prepare,
}: {
  active: boolean;
  viewAction: ViewAction;
  schema: Catalog;
  initial: string;
  prepare: OpenQuery;
}) {
  const [script, integrate] = useState<Source>();
  const names = Object.keys(schema);
  const [root, start] = useState(initial),
    [joins, join] = useState<Join[]>([]);
  const [fields, set] = useState<Field[]>([]),
    [conditions, filter] = useState<FilterRow[]>([]),
    [logic, combine] = useState("AND");
  const [limit, cap] = useState("100"),
    [offset, skip] = useState("0"),
    [distinct, unique] = useState(false);
  const sources = [root, ...joins.map((j) => j.name)];
  const cols = sources.flatMap((name, i) =>
    Object.keys(schema[name].fields).map((k) => qualified(i, k)),
  );
  const type = (col: string) =>
    schema[sources[Number(col.split(".")[0].slice(1)) - 1]]?.fields[
      col.split(".")[1]
    ];
  function reset(name: string) {
    start(name);
    join([]);
    set([]);
    filter([]);
    unique(false);
    combine("AND");
    cap("100");
    skip("0");
  }
  function removeJoin(i: number) {
    // Later joins may refer to this alias. Drop the dependent suffix and its projections.
    const keep = (col: string) => Number(col.split(".")[0].slice(1)) <= i + 1;
    join(joins.slice(0, i));
    set(fields.filter((f) => keep(f.col)));
    filter(conditions.filter((f) => keep(f.col)));
  }
  function patchJoin(i: number, values: Partial<Join>) {
    join(joins.map((j, k) => (k === i ? { ...j, ...values } : j)));
  }
  function patchField(i: number, values: Partial<Field>) {
    set(fields.map((f, k) => (k === i ? { ...f, ...values } : f)));
  }
  function patchFilter(i: number, values: Partial<FilterRow>) {
    filter(conditions.map((f, k) => (k === i ? { ...f, ...values } : f)));
  }
  function move(i: number, dir: number) {
    const next = fields.slice();
    next.splice(i + dir, 0, ...next.splice(i, 1));
    set(next);
  }
  const output = fields.map(
    (f) =>
      f.alias.trim().toLowerCase() ||
      (f.fn ? f.fn.toLowerCase() + "_" : "") +
        (joins.length ? f.col.replace(".", "_") : f.col.split(".")[1]),
  );
  const grouped = fields.some((f) => f.fn);
  const group = grouped ? fields.filter((f) => !f.fn).map((f) => f.col) : [];
  const order = fields.flatMap((f, i) =>
    f.sort ? [output[i] + " " + f.sort] : [],
  );
  const params: Row = {};
  let error = "";
  const param = (condition: FilterRow, i: number) => {
    if (condition.op.endsWith("NULL")) return "";
    const key = "p" + (i + 1);
    try {
      params[key] = parseInput(condition.text, type(condition.col));
    } catch (e) {
      error = "Filter " + (i + 1) + " · " + (e as Error).message;
    }
    return " @" + key;
  };
  const sql = [
    "SELECT " +
      (distinct ? "DISTINCT " : "") +
      (fields.length
        ? fields
            .map(
              (f, i) =>
                (f.fn ? f.fn + "(" + f.col + ")" : f.col) + " AS " + output[i],
            )
            .join(",\n       ")
        : "*"),
    "FROM " + root + " t1",
    ...joins.map(
      (j, i) =>
        j.kind +
        " JOIN " +
        j.name +
        " " +
        alias(i + 1) +
        "\n  ON " +
        (j.source || "?") +
        " = " +
        qualified(i + 1, j.target || "?"),
    ),
    conditions.length
      ? "WHERE " +
        conditions
          .map((c, i) => c.col + " " + c.op + param(c, i))
          .join("\n  " + logic + " ")
      : "",
    group.length ? "GROUP BY " + group.join(", ") : "",
    order.length ? "ORDER BY " + order.join(", ") : "",
    "LIMIT " + limit + (offset !== "0" ? " OFFSET " + offset : "") + ";",
  ]
    .filter(Boolean)
    .join("\n");
  if (joins.some((j) => !j.source || !j.target))
    error = "Choose both join columns.";
  if (joins.length && !fields.length)
    error = "Select the columns to return from this join.";
  if (
    !/^\d+$/.test(limit) ||
    +limit < 1 ||
    +limit > 10000 ||
    !/^\d+$/.test(offset) ||
    !Number.isSafeInteger(+offset)
  )
    error = "Use a row limit between 1 and 10,000 and a nonnegative offset.";
  if (
    output.some((k) => !/^[a-z_][a-z0-9_]{0,99}$/.test(k)) ||
    new Set(output).size !== output.length
  )
    error = "Use distinct output names with letters, digits and underscores.";
  if (
    fields.some((f) => !cols.includes(f.col)) ||
    conditions.some((c) => !cols.includes(c.col))
  )
    error = "A column is no longer available. Reset the builder.";
  const option = (name: string) => (
    <option key={name} value={name}>
      {name.split(".")[1]}
    </option>
  );
  return (
    <div hidden={!active} className="builder">
      {script && <IntegrationDialog source={script} close={() => integrate(undefined)} />}
      <div className="builder-config">
        <div className="builder-line">
          <Table2 />
          <strong>From</strong>
          <select
            aria-label="Source table"
            value={root}
            onChange={(e) => reset(e.target.value)}
          >
            {names.map(option)}
          </select>
          <select
            aria-label="Add join"
            disabled={joins.length >= 7}
            value=""
            onChange={(e) =>
              join([...joins, suggest(schema, sources, e.target.value)])
            }
          >
            <option value="" disabled>
              + Join table
            </option>
            {names.map(option)}
          </select>
          <div className="spacer" />
          <button className="quiet" onClick={() => reset(root)}>
            Reset
          </button>
        </div>
        {joins.map((j, i) => (
          <div className="builder-line joining" key={i}>
            <GitMerge />
            <select
              aria-label={"Join type " + (i + 1)}
              value={j.kind}
              onChange={(e) => patchJoin(i, { kind: e.target.value })}
            >
              <option>INNER</option>
              <option>LEFT</option>
            </select>
            <strong>{j.name.split(".")[1]}</strong>
            <select
              aria-label={"Join source " + (i + 1)}
              value={j.source}
              onChange={(e) => patchJoin(i, { source: e.target.value })}
            >
              <option value="">From column</option>
              {cols
                .filter((c) => +c.split(".")[0].slice(1) <= i + 1)
                .map((c) => (
                  <option key={c}>{c}</option>
                ))}
            </select>
            =
            <select
              aria-label={"Join target " + (i + 1)}
              value={j.target}
              onChange={(e) => patchJoin(i, { target: e.target.value })}
            >
              <option value="">To column</option>
              {Object.keys(schema[j.name].fields).map((c) => (
                <option key={c}>{c}</option>
              ))}
            </select>
            <button
              className="icon"
              title="Remove this join and subsequent joins"
              onClick={() => removeJoin(i)}
            >
              <X />
            </button>
          </div>
        ))}
        <div className="builder-sources">
          {sources.map((t, i) => (
            <div key={i} className="source-card">
              <h3>
                <Table2 />
                {t.split(".")[1]}
                <small>{alias(i)}</small>
                <div className="spacer" />
                <button
                  className="quiet"
                  onClick={() =>
                    set([
                      ...fields,
                      ...Object.keys(schema[t].fields)
                        .map((k) => qualified(i, k))
                        .filter((c) => !fields.some((f) => f.col === c))
                        .map(column),
                    ])
                  }
                >
                  All
                </button>
              </h3>
              {Object.entries(schema[t].fields).map(([k, ty]) => {
                const col = qualified(i, k);
                return (
                  <label key={k}>
                    <input
                      type="checkbox"
                      checked={fields.some((f) => f.col === col)}
                      aria-label={"Select " + col}
                      onChange={(e) =>
                        set(
                          e.target.checked
                            ? [...fields, column(col)]
                            : fields.filter((f) => f.col !== col),
                        )
                      }
                    />
                    {schema[t].pk.split(",").includes(k) ? (
                      <KeyRound className="gold" />
                    ) : schema[t].foreign.some((f) => f.col === k) ? (
                      <Link2 className="mint" />
                    ) : null}
                    {k}
                    <code>{ty}</code>
                  </label>
                );
              })}
            </div>
          ))}
        </div>
        <div className="builder-line">
          <ArrowDownWideNarrow />
          <strong>Output · {fields.length || "All columns"}</strong>
          <div className="spacer" />
          <label>
            <input
              type="checkbox"
              checked={distinct}
              onChange={(e) => unique(e.target.checked)}
            />
            Distinct
          </label>
          {!!fields.length && (
            <button className="quiet" onClick={() => set([])}>
              Clear
            </button>
          )}
        </div>
        {fields.map((f, i) => (
          <div className="builder-line output-field" key={f.col}>
            <code>{f.col}</code>
            <select
              aria-label={"Function " + f.col}
              value={f.fn}
              onChange={(e) => patchField(i, { fn: e.target.value })}
            >
              <option value="">Column</option>
              {[
                "COUNT",
                "MIN",
                "MAX",
                ...(numeric.includes(type(f.col)) ? ["SUM", "AVG"] : []),
              ].map((fn) => (
                <option key={fn}>{fn}</option>
              ))}
            </select>
            <input
              aria-label={"Alias " + f.col}
              placeholder={output[i]}
              value={f.alias}
              onChange={(e) => patchField(i, { alias: e.target.value })}
            />
            <select
              aria-label={"Order " + f.col}
              value={f.sort}
              onChange={(e) => patchField(i, { sort: e.target.value })}
            >
              <option value="">Unsorted</option>
              <option>ASC</option>
              <option>DESC</option>
            </select>
            <button
              className="icon"
              disabled={!i}
              title="Move up"
              onClick={() => move(i, -1)}
            >
              <ChevronUp />
            </button>
            <button
              className="icon"
              disabled={i === fields.length - 1}
              title="Move down"
              onClick={() => move(i, 1)}
            >
              <ChevronDown />
            </button>
            <button
              className="icon"
              title={"Remove " + f.col}
              onClick={() => set(fields.filter((x) => x !== f))}
            >
              <X />
            </button>
          </div>
        ))}
        <div className="builder-line">
          <Filter />
          <strong>Filters</strong>
          {conditions.length > 1 && (
            <select
              aria-label="Filter logic"
              value={logic}
              onChange={(e) => combine(e.target.value)}
            >
              <option>AND</option>
              <option>OR</option>
            </select>
          )}
          <div className="spacer" />
          <button
            className="quiet"
            data-guide="add-filter"
            disabled={!cols.length}
            onClick={() =>
              filter([...conditions, { col: cols[0], op: "=", text: "" }])
            }
          >
            <Plus />
            Add filter
          </button>
        </div>
        {conditions.map((c, i) => (
          <div key={i} className="builder-line condition">
            <select
              aria-label={"Filter column " + (i + 1)}
              value={c.col}
              onChange={(e) =>
                patchFilter(i, { col: e.target.value, op: "=", text: "" })
              }
            >
              {cols.map((col) => (
                <option key={col}>{col}</option>
              ))}
            </select>
            <select
              aria-label={"Operator " + (i + 1)}
              value={c.op}
              onChange={(e) => patchFilter(i, { op: e.target.value })}
            >
              {ops.map((op) => (
                <option key={op}>{op}</option>
              ))}
            </select>
            {!c.op.endsWith("NULL") && (
              <input
                aria-label={"Filter value " + (i + 1)}
                value={c.text}
                placeholder={type(c.col)}
                onChange={(e) => patchFilter(i, { text: e.target.value })}
              />
            )}
            <button
              className="icon"
              title="Remove filter"
              onClick={() => filter(conditions.filter((x) => x !== c))}
            >
              <X />
            </button>
          </div>
        ))}
        <div className="builder-line limits">
          <label>
            Limit
            <input
              type="number"
              value={limit}
              min="1"
              max="10000"
              onChange={(e) => cap(e.target.value)}
            />
          </label>
          <label>
            Offset
            <input
              type="number"
              value={offset}
              min="0"
              onChange={(e) => skip(e.target.value)}
            />
          </label>
        </div>
      </div>
      <div className="preview">
        <h3>
          <Code2 />
          SQL preview
        </h3>
        <pre>{highlight(sql)}</pre>
        {!!Object.keys(params).length && (
          <>
            <h3>Bound parameters</h3>
            <pre>{JSON.stringify(params, null, 2)}</pre>
          </>
        )}
        {error && <p role="alert">{error}</p>}
        <div className="spacer" />
        <button className="ig-launch" disabled={!!error || schema[root].collection}
          onClick={() => {
            const columns = fields.length ? fields.map((f,i) => {
              const [alias, key] = f.col.split(".");
              const index = Number(alias.slice(1)) - 1;
              return projection(schema[sources[index]], key, output[i], f.fn,
                index > 0 && joins[index - 1].kind === "LEFT");
            }) : Object.keys(schema[root].fields).map(k => projection(schema[root],k,k,"",false));
            integrate({ table: root, schema: schema[root], query: { sql, params, columns } });
          }}>
          <Code2 /> Integration builder
        </button>
        <div className="preview-actions">
          <button
            data-guide="save-builder-view"
            title={viewAction.unavailable || error || "Save this query as a live, read-only view"}
            disabled={!!error || !!viewAction.unavailable || schema[root].collection}
            onClick={() => viewAction.open({ sql, params: JSON.stringify(params), builderTable: root })}
          >
            <TableProperties /> Save as View
          </button>
          <button
            disabled={!!error}
            onClick={() => prepare(sql, JSON.stringify(params))}
          >
            Open in editor
          </button>
          <button
            disabled={!!error}
            onClick={() =>
              prepare("EXPLAIN " + sql, JSON.stringify(params), true)
            }
          >
            <ListTree />
            Explain
          </button>
          <button
            className="primary"
            disabled={!!error}
            onClick={() => prepare(sql, JSON.stringify(params), true)}
          >
            <Play />
            Run query
          </button>
        </div>
      </div>
    </div>
  );
}

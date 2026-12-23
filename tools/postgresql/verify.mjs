import { isDeepStrictEqual } from "node:util";

// Keep numeric tokens exact, including JSON literals larger than a JS integer.
function exact(_, v, ctx) {
  return typeof v === "number" &&
    (!Number.isSafeInteger(v) || !/^-?\d+$/.test(ctx.source))
    ? JSON.rawJSON(ctx.source)
    : v;
}

function rulesOf(schema) {
  const { checks = [], generate = {}, enums = {}, literals = {} } =
    schema.rules ?? {};
  const defaults = { ...schema.defaults };
  for (const [k, v] of Object.entries(defaults)) {
    if (schema.fields[k] === "decimal" && typeof v === "string") {
      const n = v.includes(".") ? v.replace(/0+$/, "").replace(/\.$/, "") : v;
      defaults[k] = JSON.rawJSON(n === "-0" ? "0" : n);
    }
  }
  const data = { checks, generate, enums, literals, defaults };
  const normalized = JSON.parse(
    JSON.stringify(data, (_, v) =>
      typeof v === "bigint" ? JSON.rawJSON(String(v)) : v,
    ),
    exact,
  );
  for (const labels of Object.values(normalized.enums)) labels.sort();
  return normalized;
}

// For a quiescent target after copying or restoring a checkpoint. Only read
// the target and never execute any source expressions stored in the manifest.
export async function verify(target, database, progress = () => {}) {
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(database))
    throw new Error("invalid target database");
  const manifest = database + ".pulse_manifest";
  const read = async (id) => {
    const [row] = await target.getMany(manifest, [id]);
    if (!row) throw new Error("incomplete manifest");
    return JSON.parse(row.metadata, exact);
  };
  const summary = await read("complete");
  const start = await read("started");
  if (start.format !== 2 || start.tables !== summary.tables)
    throw new Error("manifest version or count mismatch");
  const counts = {
    tables: 0,
    rows: 0,
    primary: 0,
    composite: 0,
    foreign: 0,
    unique: 0,
    partial: 0,
    secondary: 0,
    decimal: 0,
    json: 0,
  };
  for (const { id } of await target.sql(
    "select id from " + manifest + " limit 10000",
  )) {
    if (id === "started" || id === "complete") continue;
    if (!/^[a-z][a-z0-9_]{0,99}$/.test(id))
      throw new Error("invalid manifest identifier");
    progress({
      stage: "verify", table: counts.tables + 1, tables: summary.tables,
      target: id, rows: counts.rows,
    });
    const t = await read(id);
    const table = database + "." + id;
    const schema = await target.run({ op: "describe", table });
    const indexes = await target.run({ op: "indexes", table });
    const [n] = await target.sql("select count(*) as n from " + table);
    const required = new Set([...t.schema.required, ...t.pk.split(",")]);
    if (
      t.target !== id ||
      n.n !== t.rows ||
      schema.pk !== t.pk ||
      !isDeepStrictEqual(schema.fields, t.schema.fields) ||
      !isDeepStrictEqual(rulesOf(schema), rulesOf(t.schema)) ||
      !isDeepStrictEqual(schema.sizes, t.schema.sizes) ||
      !isDeepStrictEqual(new Set(schema.required), required) ||
      !isDeepStrictEqual(new Set(schema.unique), new Set(t.schema.unique)) ||
      !isDeepStrictEqual(schema.partial ?? [], t.schema.partial) ||
      !isDeepStrictEqual(schema.foreign, t.references) ||
      t.secondary.some((c) => !indexes.some((i) => i.columns.join(",") === c))
    )
      throw new Error("target schema or count mismatch");
    counts.tables++;
    counts.rows += n.n;
    counts.primary += Number(t.pk !== "pulse_row_id");
    counts.composite += Number(t.pk.includes(","));
    counts.foreign += schema.foreign.length;
    counts.unique += t.schema.unique.length;
    counts.partial += schema.partial?.length ?? 0;
    counts.secondary += t.secondary.length;
    for (const ty of Object.values(schema.fields))
      if (ty === "decimal" || ty === "json") counts[ty]++;
  }
  for (const key of Object.keys(counts))
    if (key in summary && summary[key] !== counts[key])
      throw new Error("target totals mismatch");
  return counts;
}

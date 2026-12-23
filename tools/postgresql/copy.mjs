import { translate } from "./rules.mjs";
import { catalog, schemaPlan } from "./schema.mjs";
import { snapshot } from "./source.mjs";
import { isDeepStrictEqual } from "node:util";

const types = new Map(
  Object.entries({
    numeric: "decimal",
    json: "json",
    jsonb: "json",
    float4: "double",
    float8: "double",
    varchar: "varchar",
    int2: "int",
    int4: "int",
    int8: "bigint",
    bool: "boolean",
    uuid: "uuid",
    bytea: "binary",
    date: "date",
    timestamp: "timestamp",
    timestamptz: "timestamp",
  }),
);
const wire = (value) =>
  JSON.stringify(value, (_, v) =>
    typeof v === "bigint" ? JSON.rawJSON(String(v)) : v,
  );
function identifier(name, used, prefix) {
  let id = name.toLowerCase();
  if (
    !/^[a-z][a-z0-9_]{0,89}$/.test(id) ||
    [
      "constructor",
      "prototype",
      "foreign",
      "constraint",
      "primary",
      "unique",
      "check",
    ].includes(id)
  )
    id = prefix;
  const stem = id;
  for (let i = 2; used.has(id); i++) id = stem + "_" + i;
  used.add(id);
  return id;
}
export function mapping(tables) {
  const names = new Set(["pulse_manifest"]);
  return tables.map((table, i) => {
    const fields = new Set(["pulse_row_id"]);
    const columns = table.columns.map((c, j) => ({
      ...c,
      target: identifier(c.name, fields, "field_" + (j + 1)),
      storage:
        c.origin === "pg_catalog" ? (types.get(c.type) ?? "text") : "text",
    }));
    for (const c of columns)
      if (c.storage === "json" && !c.required)
        c.jsonNull = identifier(
          "pulse_json_null_" + c.target,
          fields,
          "null_" + fields.size,
        );
    const keys = columns.filter((c) => c.pk > 0).sort((a, b) => a.pk - b.pk);
    const pk = keys.map((c) => c.target).join(",") || "pulse_row_id";
    return {
      ...table,
      columns,
      pk,
      target: identifier(
        table.namespace + "_" + table.relation,
        names,
        "relation_" + (i + 1),
      ),
    };
  });
}
function exact(text) {
  return JSON.parse(text, (_, v, ctx) => {
    if (typeof v !== "number") return v;
    if (/^-?\d+$/.test(ctx.source)) {
      if (Number.isSafeInteger(v)) return v;
      const big = BigInt(ctx.source);
      if (big >= -(1n << 63n) && big < 1n << 64n) return big;
    }
    return JSON.rawJSON(ctx.source.replace(/E/i, "e").replace(/e(\d)/, "e+$1"));
  });
}
function convert(t, values, n) {
  const row = {};
  if (t.pk === "pulse_row_id") row.pulse_row_id = n;
  t.columns.forEach((c, i) => {
    const value = values["c" + i];
    if (c.jsonNull) row[c.jsonNull] = value !== null && value.trim() === "null";
    if (value === null) {
      row[c.target] = null;
      return;
    }
    if (typeof value !== "string") throw new Error("expected PostgreSQL text");
    let v = value;
    switch (c.storage) {
      case "decimal": {
        const fixed = value.includes(".")
          ? value.replace(/0+$/, "").replace(/\.$/, "")
          : value;
        v = exact(fixed);
        break;
      }
      case "double":
      case "json":
        v = exact(value);
        break;
      case "bigint":
      case "int": {
        const exact = BigInt(value);
        v = Number.isSafeInteger(Number(exact)) ? Number(exact) : exact;
        break;
      }
      case "boolean":
        if (!["true", "false"].includes(value)) throw new Error("boolean");
        v = value === "true";
        break;
      case "binary":
        v = value.replaceAll("\n", "");
        break;
    }
    row[c.target] = v;
  });
  return row;
}
export async function copy(
  source,
  target,
  database,
  progress = () => {},
  existing = false,
) {
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(database))
    throw new Error("invalid target database");
  return snapshot(source, async (tables, pages, relations, estimates) => {
    if (!tables.length || tables.some((t) => !t.readable || t.restricted))
      throw new Error("incomplete source visibility");
    const metadata = await catalog(source, tables);
    const plan = mapping(tables);
    const stats = schemaPlan(plan, database);
    Object.assign(stats, {
      activeChecks: 0,
      enumColumns: 0,
      generated: 0,
      cascadeUpdates: 0,
    });
    for (const t of plan) {
      const { rules, defaults, foreign } = translate(t, metadata);
      t.references = foreign;
      t.schema.rules = rules;
      Object.assign(t.schema.defaults, defaults);
      stats.activeChecks += rules.checks.length;
      stats.enumColumns += Object.keys(rules.enums).length;
      stats.generated += Object.keys(rules.generate).length;
      stats.cascadeUpdates += foreign.filter((f) => f.update_cascade).length;
      const added =
        Object.keys(defaults).length +
        Object.keys(rules.literals).length +
        t.columns.filter((c) => c.expression && rules.generate[c.target])
          .length;
      stats.defaults += added;
      stats.otherDefaults -= added;
    }
    progress({ stage: "catalog", ...stats });
    const manifest = database + ".pulse_manifest";
    if (existing) {
      // CREATE remains exclusive if another writer races this preflight.
      const names = new Set(await target.run({ op: "list" }));
      if (
        [manifest, ...plan.map((t) => database + "." + t.target)].some((name) =>
          names.has(name),
        )
      )
        throw Object.assign(new Error("destination table conflict"), {
          code: "TABLE_CONFLICT",
        });
    } else await target.sql("create database " + database);
    await target.sql(
      "create table " +
        manifest +
        " (id text primary key, metadata text not null)",
    );
    const record = (id, info) =>
      target.run({
        op: "insert",
        table: manifest,
        row: { id, metadata: JSON.stringify(info) },
      });
    await record("started", {
      format: 2,
      tables: plan.length,
      metadata,
      relations,
    });
    let total = 0,
      batches = 0,
      scanned = 0,
      payloadBytes = 0;
    let remaining = plan.reduce((sum, t) => sum + estimates.get(t.oid), 0);
    let unknown = plan.filter((t) => !estimates.get(t.oid)).length;
    for (const [i, t] of plan.entries()) {
      const table = database + "." + t.target;
      const estimate = estimates.get(t.oid);
      remaining -= estimate;
      if (!estimate) unknown--;
      const start = scanned;
      const report = (stage) => progress({
        stage, table: i + 1, tables: plan.length,
        source: t.namespace + "." + t.relation, target: t.target,
        estimate, remaining, unknown, tableRows: scanned - start,
        scanned, rows: total, bytes: payloadBytes, batches,
      });
      report("copy");
      let lastReport = Date.now();
      await target.run({ op: "create", table, schema: t.schema });
      let n = 0,
        rows = [],
        bytes = 0;
      const flush = async () => {
        if (!rows.length) return;
        const columns = Object.keys(rows[0]);
        if (Date.now() - lastReport >= 250) report("write");
        const result = await target.run({
          op: "bulk_insert",
          table,
          columns,
          rows: rows.map((r) => columns.map((c) => r[c])),
        });
        if (result.inserted !== rows.length)
          throw new Error("bulk count mismatch");
        for (let i = 0; i < rows.length; i += 128) {
          const part = rows.slice(i, i + 128);
          const found = await target.getMany(
            table,
            part.map((r) =>
              t.pk.includes(",") ? t.pk.split(",").map((c) => r[c]) : r[t.pk],
            ),
          );
          if (!isDeepStrictEqual(found, part))
            throw new Error("readback mismatch");
        }
        batches++;
        total += rows.length;
        report("readback");
        lastReport = Date.now();
        rows = [];
        bytes = 0;
      };
      for await (const page of pages(t)) {
        for (const raw of page) {
          const row = convert(t, raw, ++n);
          const size = Buffer.byteLength(wire(row)) + 1;
          if (size > 3 * 1024 * 1024) throw new Error("row exceeds copy limit");
          if (rows.length >= 1024 || bytes + size > 3 * 1024 * 1024)
            await flush();
          rows.push(row);
          bytes += size;
          payloadBytes += size;
          scanned++;
        }
        if (Date.now() - lastReport >= 500) {
          report("copy");
          lastReport = Date.now();
        }
      }
      await flush();
      report("count");
      const [count] = await target.sql("select count(*) as n from " + table);
      if (count.n !== n) throw new Error("row count mismatch");
      await record(t.target, { ...t, rows: n });
    }
    for (const [i, t] of plan.entries()) {
      const table = database + "." + t.target;
      progress({
        stage: "constraints", table: i + 1, tables: plan.length,
        target: t.target, rows: total,
      });
      if (t.references.length)
        await target.run({
          op: "bind_foreign_keys",
          table,
          foreign: t.references,
        });
      for (const column of new Set(t.secondary))
        await target.run({ op: "index", table, column, if_not_exists: true });
    }
    const result = { tables: plan.length, rows: total, batches, ...stats };
    await record("complete", result);
    return result;
  });
}

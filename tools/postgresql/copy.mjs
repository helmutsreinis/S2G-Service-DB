import { snapshot } from "./source.mjs";
import { isDeepStrictEqual } from "node:util";

const types = new Map(
  Object.entries({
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
    const keys = columns.filter((c) => c.pk > 0);
    // Text keys can exceed PulseDB's key budget. Preserve them as data.
    const pk =
      keys.length === 1 && ["int", "bigint", "uuid"].includes(keys[0].storage)
        ? keys[0].target
        : "pulse_row_id";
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
function convert(t, values, n) {
  const row = {};
  if (t.pk === "pulse_row_id") row.pulse_row_id = n;
  t.columns.forEach((c, i) => {
    const value = values["c" + i];
    if (value === null) {
      row[c.target] = null;
      return;
    }
    if (typeof value !== "string") throw new Error("expected PostgreSQL text");
    let v = value;
    switch (c.storage) {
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
export async function copy(source, target, database) {
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(database))
    throw new Error("invalid target database");
  return snapshot(source, async (tables, pages) => {
    if (!tables.length || tables.some((t) => !t.readable || t.restricted))
      throw new Error("incomplete source visibility");
    const plan = mapping(tables);
    const manifest = database + ".pulse_manifest";
    // Deliberately refuse to append to, resume or replace an existing database.
    await target.sql("create database " + database);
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
    await record("started", { format: 1, tables: plan.length });
    let total = 0,
      batches = 0;
    for (const t of plan) {
      const table = database + "." + t.target;
      const fields = t.columns.map(
        (c) =>
          c.target +
          " " +
          c.storage +
          (c.target === t.pk ? " primary key" : c.required ? " not null" : ""),
      );
      if (t.pk === "pulse_row_id")
        fields.unshift("pulse_row_id bigint primary key");
      await target.sql("create table " + table + " (" + fields.join(",") + ")");
      let n = 0,
        rows = [],
        bytes = 0;
      const flush = async () => {
        if (!rows.length) return;
        await target.run({ op: "insert_many", table, rows });
        const found = await target.getMany(
          table,
          rows.map((r) => r[t.pk]),
        );
        if (!isDeepStrictEqual(found, rows))
          throw new Error("readback mismatch");
        batches++;
        rows = [];
        bytes = 0;
      };
      for await (const page of pages(t)) {
        for (const raw of page) {
          const row = convert(t, raw, ++n);
          const size = Buffer.byteLength(wire(row)) + 1;
          if (size > 3 * 1024 * 1024) throw new Error("row exceeds copy limit");
          if (rows.length >= 128 || bytes + size > 3 * 1024 * 1024)
            await flush();
          rows.push(row);
          bytes += size;
        }
      }
      await flush();
      const [count] = await target.sql("select count(*) as n from " + table);
      if (count.n !== n) throw new Error("row count mismatch");
      await record(t.target, { ...t, rows: n });
      total += n;
    }
    const result = { tables: plan.length, rows: total, batches };
    await record("complete", result);
    return result;
  });
}

import type { Schema } from "./schema";
type Row = Record<string, unknown>;
export type Statement = "SQL INSERT" | "SQL UPDATE";
function identifier(key: string) {
  if (!/^[a-z_][a-z0-9_]{0,99}$/.test(key))
    throw Error("Unsupported SQL identifier.");
  return key;
}
function exact(v: unknown) {
  if (
    typeof v === "number" &&
    (!Number.isFinite(v) || (Number.isInteger(v) && !Number.isSafeInteger(v)))
  )
    throw Error("Cannot copy an imprecise numeric value.");
  if (v && typeof v === "object") Object.values(v).forEach(exact);
}
export function generateSql(
  mode: Statement,
  table: string,
  schema: Schema,
  items: { index: number; row: Row }[],
  original: (index: number) => Row | undefined,
) {
  if (table.split(".").length !== 2 || schema.collection)
    throw Error("Select a single table first.");
  table.split(".").forEach(identifier);
  const keys = schema.pk ? schema.pk.split(",").map(identifier) : [];
  const params: Row = {};
  function literal(value: unknown) {
    exact(value);
    if (value === null) return "NULL";
    if (typeof value === "string" && !value.includes("\0"))
      return "'" + value.replaceAll("'", "''") + "'";
    if (typeof value === "boolean") return value ? "TRUE" : "FALSE";
    if (typeof value === "number" && !/e/i.test(String(value)))
      return String(value);
    if (value === undefined) throw Error("Missing value in selection.");
    // A quoted JSON object is a string in PulseDB. Preserve nested types through bound parameters.
    const key = "copy_" + ++parameter;
    params[key] = value;
    return "@" + key;
  }
  let parameter = 0;
  const sql = items
    .map(({ row, index }) => {
      const fields = Object.keys(row).filter(
        (k) =>
          k !== schema.rules?.row_version &&
          !Object.hasOwn(schema.rules?.generate ?? {}, k),
      );
      for (const k of fields) {
        identifier(k);
        if (!Object.hasOwn(schema.fields, k))
          throw Error("Unknown result column. Refresh the table.");
      }
      if (mode === "SQL INSERT") {
        if (!fields.length) throw Error("Select at least one writable column.");
        return (
          "INSERT INTO " +
          table +
          " (" +
          fields.join(", ") +
          ")\nVALUES (" +
          fields.map((k) => literal(row[k])).join(", ") +
          ");"
        );
      }
      const source = original(index);
      if (
        !keys.length ||
        !source ||
        keys.some((k) => !Object.hasOwn(source, k) || source[k] == null)
      )
        throw Error(
          "UPDATE needs the complete original primary key in the query result.",
        );
      const changes = fields.filter((k) => !keys.includes(k));
      if (!changes.length)
        throw Error("Select a non-key column for every row to update.");
      const set = changes.map((k) => k + " = " + literal(row[k]));
      const where = keys.map((k) => k + " = " + literal(source[k]));
      return (
        "UPDATE " +
        table +
        "\nSET " +
        set.join(",\n    ") +
        "\nWHERE " +
        where.join(" AND ") +
        ";"
      );
    })
    .join("\n\n");
  return { sql, params };
}

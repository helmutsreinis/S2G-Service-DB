export type Row = Record<string, any>;
export type Schema = {
  fields: Record<string, string>;
  sizes: Record<string, [number, number]>;
  pk: string;
  required: string[];
  defaults?: Row;
  unique: string[];
  foreign: {
    col: string;
    parent: string;
    target: string;
    action: string;
    update_cascade?: boolean;
    name?: string;
  }[];
  collection: boolean;
  rules?: {
    generate?: Record<string, string>;
    row_version?: string;
    enums?: Record<string, string[]>;
    literals?: Row;
  };
};
export type Catalog = Record<string, Schema>;
export type Api = (q: Row, signal?: AbortSignal) => Promise<any>;
export type OpenQuery = (
  sql: string,
  params: string,
  execute?: boolean,
) => void;

export function valueText(v: unknown) {
  return v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v);
}

export function readValue(v: unknown) {
  return v == null
    ? "NULL"
    : typeof v === "string"
      ? JSON.stringify(v)
      : valueText(v);
}

export function generated(schema: Schema, k: string) {
  return (
    schema.rules?.row_version === k ||
    !!(schema.rules?.generate && Object.hasOwn(schema.rules.generate, k))
  );
}

export async function checkSchema(
  api: Api,
  table: string,
  schema: Schema,
  signal: AbortSignal,
) {
  const live = await api({ op: "describe", table }, signal);
  if (JSON.stringify(live) !== JSON.stringify(schema))
    throw Error(
      "The table definition or your access changed. Reopen this table before continuing.",
    );
}

export function checkNumbers(value: unknown) {
  if (
    typeof value === "number" &&
    (!Number.isFinite(value) ||
      (Number.isInteger(value) && !Number.isSafeInteger(value)))
  )
    throw Error("Use SQL for values outside the safe numeric range.");
  if (value && typeof value === "object")
    Object.values(value).forEach(checkNumbers);
}
export function parseInput(text: string, type: string) {
  if (type === "int" || type === "bigint") {
    if (!/^-?\d+$/.test(text)) throw Error("Enter a whole number.");
    const n = Number(text);
    checkNumbers(n);
    if (type === "int" && (n > 2147483647 || n < -2147483648))
      throw Error("Outside the INT range.");
    return n;
  }
  if (type === "decimal" || type === "double") {
    if (!/^-?\d+(\.\d+)?$/.test(text)) throw Error("Enter a decimal number.");
    const n = Number(text);
    checkNumbers(n);
    if (
      type === "decimal" &&
      text.replace(/[-.]/g, "").replace(/^0+/, "").length > 15
    )
      throw Error(
        "Use a decimal string in SQL for values above 15 significant digits.",
      );
    return n;
  }
  if (type === "bool" || type === "boolean") {
    if (!/^(true|false)$/i.test(text)) throw Error("Enter true or false.");
    return text.toLowerCase() === "true";
  }
  if (type === "json") {
    const v = JSON.parse(text);
    checkNumbers(v);
    return v;
  }
  return text;
}

export function validateOriginal(row: Row, schema: Schema) {
  const keys = schema.pk.split(",");
  if (keys.some((k) => !Object.hasOwn(row, k) || row[k] == null))
    throw Error("The row has no complete primary key.");
  checkNumbers(row);
}

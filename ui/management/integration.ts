import type { Row, Schema } from "./schema";

export type Output = {
  name: string;
  type: string;
  required: boolean;
  size?: [number, number];
  generated?: boolean;
  version?: boolean;
};
export type Query = { sql: string; params: Row; columns: Output[] };
export type Selection = { cells: Row; original: Row }[];
export type Source = {
  table: string;
  schema: Schema;
  selection?: Selection;
  query?: Query;
};

function id(name: string) {
  if (!/^[a-z_][a-z0-9_]{0,99}$/.test(name))
    throw Error("Unsupported SQL identifier. Refresh the table schema.");
  return name;
}
const keys = (schema: Schema) => schema.pk ? schema.pk.split(",").map(id) : [];

export function field(schema: Schema, name: string): Output {
  if (!Object.hasOwn(schema.fields, name))
    throw Error("Unknown result column. Refresh the table.");
  return {
    name: id(name),
    type: schema.fields[name],
    required: schema.required.includes(name) || keys(schema).includes(name),
    size: schema.sizes?.[name],
    generated: Object.hasOwn(schema.rules?.generate ?? {}, name),
    version: schema.rules?.row_version === name,
  };
}

// A builder projection has its own identity and nullability, independent of the source key.
export function projection(schema: Schema, column: string, name: string, fn: string, outer: boolean): Output {
  const input = field(schema, column);
  const type = fn === "COUNT" ? "bigint" :
    fn === "AVG" ? (input.type === "decimal" ? "decimal" : "double") :
    fn === "SUM" && input.type === "int" ? "bigint" : input.type;
  return { name: id(name), type, required: fn ? fn === "COUNT" : input.required && !outer,
    size: fn ? undefined : input.size };
}

function check(value: unknown) {
  if (value === undefined) throw Error("A filter value is missing.");
  if (typeof value === "number" &&
      (!Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value))))
    throw Error("A filter exceeds Studio’s exact number range. Use a smaller selection or build the query manually.");
  if (value && typeof value === "object") Object.values(value).forEach(check);
}

export function buildRead(source: Source, names: string[], byKey: boolean): Query {
  const { table, schema, selection, query } = source;
  if (table.split(".").length !== 2 || schema.collection)
    throw Error("Choose a relational table in the navigator.");
  table.split(".").forEach(id);
  if (query) {
    check(query.params);
    return query;
  }
  if (!names.length) throw Error("Select at least one result column.");
  const columns = names.map(k => field(schema, k));
  const params: Row = {};
  const filters: string[] = [];
  let n = 0;
  if (selection) {
    if (!selection.length || selection.length > 64)
      throw Error("Select between 1 and 64 rows to build a filtered query.");
    for (const { cells, original } of selection) {
      const match = byKey ? keys(schema) : Object.keys(cells);
      if (!match.length) throw Error("No matching columns. Select cells to filter by value.");
      const terms = match.map(k => {
        const col = field(schema, k);
        const row = byKey ? original : cells;
        if (!Object.hasOwn(row, k) || (byKey && row[k] == null))
          throw Error("The result has no complete primary key. Match selected values instead.");
        const value = row[k];
        check(value);
        if (value === null) return k + " IS NULL";
        if (col.type === "json") throw Error("Use a primary key or select scalar filter values.");
        if (col.type === "decimal" && String(value).replace(/[-.]/g, "").length > 15)
          throw Error("High precision decimal filter. Match the primary key instead.");
        if (++n > 128) throw Error("Select fewer values or match by primary key (128 parameter limit).");
        params["p" + n] = value;
        return k + " = @p" + n;
      });
      filters.push("(" + terms.join(" AND ") + ")");
    }
  }
  const sql = "SELECT " + names.join(", ") + "\nFROM " + table +
    (filters.length ? "\nWHERE " + filters.join("\n   OR ") : "") + "\nLIMIT 100;";
  return { sql, params, columns };
}

const reserved = new Set(["Program", "PulseContext", "DbContext", "DbSet", "Environment",
  "File", "Console", "InvalidOperationException", "DbContextOptions", "DbContextOptionsBuilder",
  "JsonDocument", "JsonElement", "JsonSerializer", "JsonPropertyName", "PulseParameter",
  "PulsePool", "PulseOptions", "Column", "Table", "PrimaryKey", "NotMapped", "Keyless",
  "DatabaseGenerated", "DatabaseGeneratedOption", "Precision", "MaxLength", "System", "Microsoft", "PulseDB"]);
export function pascal(name: string) {
  const value = name.replace(/(?:^|_+)([a-z0-9])/g, (_, c) => c.toUpperCase()).replace(/_+$/,"");
  return /^[A-Z]/.test(value) ? value : "Field" + value;
}
export function defaultClass(source: Source) {
  const base = pascal(source.table.split(".").at(-1)!) + (source.query ? "Result" : "");
  return reserved.has(base) ? base + "Row" : base;
}
export function clr(col: Output) {
  const types: Record<string, string> = { int: "int", bigint: "long", bool: "bool", boolean: "bool",
    decimal: "decimal", double: "double", json: "JsonElement" };
  return (types[col.type] ?? "string") + (col.required ? "" : "?");
}
const quote = (s: string) => JSON.stringify(s).replace(/[\u0085\u2028\u2029]/g,
  ch => "\\u" + ch.charCodeAt(0).toString(16).padStart(4, "0"));

export function generate(source: Source, read: Query, name: string, inline: boolean) {
  if (!/^[A-Z][A-Za-z0-9_]{0,99}$/.test(name) || reserved.has(name))
    throw Error("Use a unique C# class name starting with a capital letter, e.g. OrderRow.");
  const { columns, params, sql } = read;
  const [database, table] = source.table.split(".");
  const pk = keys(source.schema);
  const entity = !source.query && !!pk.length &&
    columns.length === Object.keys(source.schema.fields).length;
  const used = new Set([name, "Equals", "GetHashCode", "GetType", "ToString", "Finalize", "MemberwiseClone"]);
  const props = columns.map(col => {
    const base = pascal(col.name);
    let p = base, i = 1;
    while (used.has(p)) p = base + ++i;
    used.add(p);
    return { ...col, prop: p };
  });
  const json = props.some(c => c.type === "json");
  const attr = entity
    ? '[Table(' + quote(table) + ', Schema = ' + quote(database) + ')]\n[PrimaryKey(' +
      pk.map(k => quote(props.find(c => c.name === k)!.prop)).join(", ") + ')]'
    : '[Keyless]';
  const model = (ef: boolean) => [
    ef ? attr : "", "public sealed class " + name, "{",
    ...props.map(c => {
      const a = ["JsonPropertyName(" + quote(c.name) + ")"];
      if (ef) {
        a.push(c.type === "json" ? "NotMapped" : "Column(" + quote(c.name) + ")");
        if (c.type === "decimal" && c.size) a.push("Precision(" + c.size.join(", ") + ")");
        if (c.type === "varchar" && c.size) a.push("MaxLength(" + c.size[0] + ")");
        if (entity && (c.generated || c.version || pk.includes(c.name)))
          a.push("DatabaseGenerated(DatabaseGeneratedOption." +
            (c.version ? "Computed" : c.generated ? "Identity" : "None") + ")");
      }
      return "    [" + a.join(", ") + "]\n    public " + clr(c) + " " + c.prop +
        " { get; set; }" + (clr(c) === "string" ? " = null!;" : "");
    }), "}",
  ].filter(Boolean).join("\n");
  const imports = (ef: boolean) => [
    "#nullable enable", "using System;", "using System.IO;", "using System.Text.Json;",
    "using System.Text.Json.Serialization;",
    ...(ef ? ["using System.ComponentModel.DataAnnotations;", "using System.ComponentModel.DataAnnotations.Schema;",
      "using Microsoft.EntityFrameworkCore;", "using PulseDB.Data;", "using PulseDB.EntityFrameworkCore;"] : []),
    "using PulseDB.Client;", "",
  ].join("\n");
  const parameters = Object.keys(params);
  const data = quote(JSON.stringify(params));
  const setup = [
    'static string Env(string key) => Environment.GetEnvironmentVariable(key)',
    '    ?? throw new InvalidOperationException("Set " + key);',
    '',
    'using var pool = new PulsePool(new PulseOptions(',
    '    int.Parse(Env("PULSE_NATIVE_PORT")), Env("PULSE_USER"),',
    '    Env("PULSE_PASSWORD"), File.ReadAllBytes(Env("PULSE_CERT"))));',
    '',
    'const string sql = ' + quote(sql) + ';',
    ...(parameters.length ? ['// Bound parameters: ' + parameters.join(", "),
      'using var input = JsonDocument.Parse(' + (inline ? data : 'Env("PULSE_PARAMS")') + ');'] : []),
  ];
  const native = [
    'await using var client = await pool.RentAsync();',
    'var rows = await client.QueryAsync<' + name + '>(sql' + (parameters.length ? ', input.RootElement' : '') + ');',
    'Console.WriteLine($"Loaded {rows.Length} rows.");',
  ];
  const context = [
    'public sealed class PulseContext(DbContextOptions<PulseContext> options) : DbContext(options)',
    '{', '    public DbSet<' + name + '> Rows => Set<' + name + '>();', '}',
  ];
  const efRead = [
    'var settings = new DbContextOptionsBuilder<PulseContext>().UsePulseDB(pool).Options;',
    'await using var db = new PulseContext(settings);',
    'var rows = await db.Rows.FromSqlRaw(sql' + parameters.map(p =>
      ',\n    new PulseParameter(' + quote(p) + ', input.RootElement.GetProperty(' + quote(p) + '))').join("") + ')',
    '    .AsNoTracking().ToListAsync();',
    'Console.WriteLine($"Loaded {rows.Count} rows.");',
  ];
  const script = (ef: boolean) => [
    '// .NET 10 · ' + (ef ? "PulseDB.EntityFrameworkCore" : "PulseDB.Client"),
    imports(ef), ...setup,
    ...(ef && !json ? efRead : [...(ef ? ["// JSON is not an EF scalar. Read the full projection with the typed client."] : []), ...native]),
    "", ...(ef ? [...context, ""] : []), model(ef), "",
  ].join("\n");
  const node = [
    'import { readFileSync } from "node:fs";',
    'import { createPool } from "./drivers/node/index.mjs";', '',
    'function env(key) {',
    '  if (!process.env[key]) throw new Error("Set " + key);',
    '  return process.env[key];', '}', '',
    'const sql = ' + quote(sql) + ';',
    ...(parameters.length ? ['// Bound parameters: ' + parameters.join(", "),
      'const params = JSON.parse(' + (inline ? data : 'env("PULSE_PARAMS")') + ');'] : []),
    'const db = createPool({', '  port: Number(env("PULSE_NATIVE_PORT")),',
    '  certificate: readFileSync(env("PULSE_CERT")),',
    '  user: env("PULSE_USER"), password: env("PULSE_PASSWORD"),', '});',
    'try {', '  const rows = await db.sql(sql' + (parameters.length ? ', params' : '') + ');',
    '  console.log("Loaded %d rows.", rows.length);',
    '} finally {', '  db.close();', '}', '',
  ].join("\n");
  const entityClass = imports(true) + "\n" + model(true) + "\n";
  return { entity, json, props, node, client: script(false), ef: script(true), model: entityClass };
}

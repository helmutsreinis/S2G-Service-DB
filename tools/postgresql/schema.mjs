// Catalog text is inert metadata. Never evaluate PostgreSQL expressions.
export async function catalog(source, tables) {
  const query = async (sql) => (await source.query(sql)).rows;
  const byId = new Map(tables.map((t) => [t.oid, t]));
  const base = " FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace ";
  const where =
    " WHERE c.relkind='r' AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' ";
  for (const t of tables)
    Object.assign(t, { constraints: [], indexes: [], triggers: [] });
  const cols = (id, keys, limit = "true") =>
    "ARRAY(SELECT a.attname::text FROM unnest(" +
    keys +
    ") WITH ORDINALITY AS u(num,pos) LEFT JOIN pg_attribute a ON a.attrelid=" +
    id +
    " AND a.attnum=u.num WHERE " +
    limit +
    " ORDER BY u.pos)";
  for (const r of await query(
    "SELECT c.oid::text AS oid,k.conname AS name,k.contype AS kind,k.confrelid::text AS parent,k.confdeltype AS deletion,k.confupdtype AS modification,k.confmatchtype AS matching,k.condeferrable AS deferred,pg_get_constraintdef(k.oid) AS definition," +
      cols("c.oid", "k.conkey") +
      " AS fields," +
      cols("k.confrelid", "k.confkey") +
      " AS targets" +
      base +
      "JOIN pg_constraint k ON k.conrelid=c.oid" +
      where,
  ))
    byId.get(r.oid).constraints.push(r);
  for (const r of await query(
    "SELECT c.oid::text AS oid,i.indisprimary AS pk,i.indisunique AS distinct_key,i.indisvalid AS valid,pg_get_indexdef(i.indexrelid) AS definition,pg_get_expr(i.indpred,c.oid) AS predicate," +
      cols("c.oid", "i.indkey", "u.pos<=i.indnkeyatts") +
      " AS fields" +
      base +
      "JOIN pg_index i ON i.indrelid=c.oid" +
      where,
  ))
    byId.get(r.oid).indexes.push(r);
  for (const r of await query(
    "SELECT c.oid::text AS oid,a.attname AS name,pg_get_expr(d.adbin,c.oid) AS expression" +
      base +
      "JOIN pg_attrdef d ON d.adrelid=c.oid JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=d.adnum" +
      where,
  ))
    byId.get(r.oid).columns.find((c) => c.name === r.name).expression =
      r.expression;
  for (const r of await query(
    "SELECT c.oid::text AS oid,pg_get_triggerdef(t.oid) AS definition,pg_get_functiondef(t.tgfoid) AS body,t.tgenabled AS enabled" +
      base +
      "JOIN pg_trigger t ON t.tgrelid=c.oid" +
      where +
      " AND NOT t.tgisinternal",
  ))
    byId.get(r.oid).triggers.push(r);
  const enums = await query(
    "SELECT n.nspname AS namespace,t.typname AS name,e.enumlabel AS label FROM pg_enum e JOIN pg_type t ON t.oid=e.enumtypid JOIN pg_namespace n ON n.oid=t.typnamespace ORDER BY t.oid,e.enumsortorder",
  );
  const sequences = await query(
    "SELECT * FROM pg_sequences WHERE schemaname !~ '^pg_' AND schemaname <> 'information_schema'",
  );
  const views = await query(
    "SELECT c.oid::text AS oid,pg_get_viewdef(c.oid) AS definition" +
      base +
      where.replace("='r'", " IN ('v','m')"),
  );
  return { enums, sequences, views };
}
function field(t, name) {
  const c = t.columns.find((c) => c.name === name);
  if (!c) throw new Error("unmapped column");
  return c.target;
}
function predicate(t, sql) {
  const p = sql
    .replace(/^\((.*)\)$/, "$1")
    .match(
      /^(?:"([^"]+)"|([a-z_][a-z0-9_]*))(?: = (?:(true|false)|'((?:[^']|'')*)'::[a-zA-Z0-9_."]+))?$/,
    );
  if (!p) throw new Error("unsupported partial unique index");
  return {
    field: field(t, p[1] ?? p[2]),
    equals: p[4] === undefined ? p[3] !== "false" : p[4].replaceAll("''", "'"),
  };
}
export function schemaPlan(plan, database) {
  const byId = new Map(plan.map((t) => [t.oid, t]));
  const stats = {
    primary: 0,
    composite: 0,
    foreign: 0,
    unique: 0,
    partial: 0,
    secondary: 0,
    checks: 0,
    triggers: 0,
    defaults: 0,
    otherDefaults: 0,
    otherIndexes: 0,
  };
  for (const t of plan) {
    const s = (t.schema = {
      pk: t.pk,
      collection: false,
      fields: {},
      required: [],
      sizes: {},
      unique: [],
      partial: [],
      defaults: {},
      foreign: [],
    });
    if (t.pk === "pulse_row_id") s.fields.pulse_row_id = "bigint";
    else stats.primary++;
    if (t.pk.includes(",")) stats.composite++;
    for (const c of t.columns) {
      s.fields[c.target] = c.storage;
      if (c.required) s.required.push(c.target);
      const size = c.declared.match(
        /^(?:numeric|character varying)\((\d+)(?:,(\d+))?\)$/,
      );
      if (size && Number(size[2] || 0) <= Number(size[1]))
        s.sizes[c.target] = [Number(size[1]), Number(size[2] || 0)];
      if (c.jsonNull) s.fields[c.jsonNull] = "boolean";
      if (!c.expression) continue;
      const x = c.expression;
      const literal = x.match(/^'((?:[^']|'')*)'::[a-zA-Z0-9_." ]+$/);
      let value;
      if (!c.pk && !c.generated) {
        if (literal && ["text", "varchar", "uuid"].includes(c.storage))
          value = literal[1].replaceAll("''", "'");
        if (c.storage === "boolean" && /^(true|false)$/.test(x))
          value = x === "true";
        if (
          ["int", "bigint"].includes(c.storage) &&
          /^-?\d+$/.test(x) &&
          Number.isSafeInteger(Number(x))
        )
          value = Number(x);
        if (c.storage === "decimal" && /^-?\d+(\.\d+)?$/.test(x)) value = x;
      }
      if (
        value !== undefined &&
        Buffer.byteLength(JSON.stringify(value)) <= 1024
      ) {
        s.defaults[c.target] = value;
        stats.defaults++;
      } else stats.otherDefaults++;
    }
    t.secondary = [];
    t.references = [];
    for (const i of t.indexes) {
      if (i.pk) continue;
      if (
        !i.valid ||
        i.fields.some((c) => c === null) ||
        i.definition.includes("NULLS NOT DISTINCT")
      ) {
        if (i.distinct_key) throw new Error("unsupported unique index");
        stats.otherIndexes++;
        continue;
      }
      const columns = i.fields.map((c) => field(t, c)).join(",");
      if (i.distinct_key) {
        if (i.predicate) {
          s.partial.push({ columns, ...predicate(t, i.predicate) });
          stats.partial++;
        } else {
          s.unique.push(columns);
          stats.unique++;
        }
      } else {
        t.secondary.push(columns);
        stats.secondary++;
      }
    }
    stats.triggers += t.triggers.length;
    for (const k of t.constraints) {
      if (k.kind === "c") stats.checks++;
      if (k.kind !== "f") continue;
      const p = byId.get(k.parent);
      const action = {
        a: "restrict",
        r: "restrict",
        c: "cascade",
        n: "set null",
      }[k.deletion];
      if (
        !p ||
        !action ||
        !["a", "r", "c"].includes(k.modification) ||
        k.matching !== "s" ||
        k.deferred
      )
        throw new Error("unsupported foreign key");
      t.references.push({
        col: k.fields.map((c) => field(t, c)).join(","),
        target: k.targets.map((c) => field(p, c)).join(","),
        parent: database + "." + p.target,
        action,
      });
      stats.foreign++;
    }
  }
  return stats;
}

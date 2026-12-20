// Translate only recognized catalog shapes. Never execute source SQL.
function unsupported() {
  throw new SyntaxError("unsupported check");
}
function check(table, source) {
  const tokens = [],
    lex =
      /\s+|'(?:[^']|'')*'|"(?:[^"]|"")*"|::|<@|!~|~|\+|<>|!=|>=|<=|[=<>()[\],.]|-?\d+(?:\.\d+)?|-|[a-zA-Z_]\w*/y;
  let pos = 0;
  while (pos < source.length) {
    lex.lastIndex = pos;
    const token = lex.exec(source)?.[0] ?? unsupported();
    if (token.trim()) tokens.push(token);
    if (tokens.length > 2048) unsupported();
    pos = lex.lastIndex;
  }
  let at = 0;
  const eat = (x) => tokens[at] === x && ++at;
  const need = (x) => eat(x) || unsupported();
  const op = (name, ...args) => ({ Op: [name, args] });
  function expr(min = 0, depth = 0) {
    if (depth > 24) unsupported();
    const inner = (n = 0) => expr(n, depth + 1);
    let left;
    if (eat("(")) {
      left = inner();
      need(")");
    } else if (eat("CASE")) {
      need("WHEN");
      need("(");
      const input = inner(4);
      if (!input.Col) unsupported();
      need("IS");
      need("NULL");
      need(")");
      need("THEN");
      need("0");
      need("ELSE");
      need("1");
      need("END");
      left = op("num_nonnulls", input);
    } else if (eat("NOT")) left = op("not", inner(3));
    else {
      const t = tokens[at++] ?? unsupported();
      if (t.startsWith("'"))
        left = { Val: t.slice(1, -1).replaceAll("''", "'") };
      else if (t === "false" || t === "true") left = { Val: t === "true" };
      else if (/^-?\d/.test(t)) left = { Val: JSON.rawJSON(t) };
      else if (
        [
          "upper",
          "num_nonnulls",
          "btrim",
          "char_length",
          "length",
          "jsonb_typeof",
          "jsonb_array_length",
        ].includes(t) &&
        eat("(")
      ) {
        const args = [inner()];
        while (t === "num_nonnulls" && eat(",")) args.push(inner());
        left = op(t, ...args);
        need(")");
      } else {
        const name = t.startsWith('"')
          ? t.slice(1, -1).replaceAll('""', '"')
          : t;
        const col = table.columns.find((c) => c.name === name) ?? unsupported();
        if (
          ![
            "int",
            "bigint",
            "double",
            "decimal",
            "boolean",
            "text",
            "varchar",
            "json",
            "uuid",
            "date",
            "timestamp",
          ].includes(col.storage)
        )
          unsupported();
        left = { Col: col.target };
      }
    }
    if (eat("COLLATE")) need('"C"');
    if (eat("::")) {
      if (eat("text")) {
        if (
          typeof left.Val !== "string" &&
          !table.columns.some(
            (c) =>
              c.target === left.Col && ["text", "varchar"].includes(c.storage),
          )
        )
          unsupported();
      } else if (eat("jsonb")) {
        if (typeof left.Val === "string") {
          const values = JSON.parse(left.Val);
          if (
            !Array.isArray(values) ||
            values.length > 256 ||
            !values.every(
              (v) => Number.isSafeInteger(v) || typeof v === "string",
            )
          )
            unsupported();
        }
        left = op("parse_json", left);
      } else if (eat("double")) {
        need("precision");
        if (!JSON.isRawJSON(left.Val)) unsupported();
      } else if (
        typeof left.Val === "string" &&
        table.columns.some(
          (c) =>
            c.origin === tokens[at] &&
            tokens[at + 1] === "." &&
            ('"' + c.type + '"' === tokens[at + 2] ||
              c.type === tokens[at + 2]),
        )
      )
        at += 3;
      else unsupported();
    }
    let branches = 0;
    for (;;) {
      const t = tokens[at];
      const rank =
        t === "OR"
          ? 1
          : t === "AND"
            ? 2
            : [
                  "<@",
                  "~",
                  "!~",
                  "IS",
                  "=",
                  "<>",
                  "!=",
                  "<",
                  ">",
                  "<=",
                  ">=",
                ].includes(t)
              ? 3
              : ["+", "-"].includes(t)
                ? 4
                : -1;
      if (rank < min) break;
      if (++branches > 24) unsupported();
      at++;
      if (t === "IS") {
        let not = eat("NOT");
        need("NULL");
        left = op(not ? "is_not_null" : "is_null", left);
      } else if (t === "=" && eat("ANY")) {
        need("(");
        need("ARRAY");
        need("[");
        const values = [];
        do {
          const v = inner(4);
          if (!Object.hasOwn(v, "Val") || values.length >= 256) unsupported();
          values.push(v);
        } while (eat(","));
        need("]");
        need(")");
        left = op("in", left, ...values);
      } else if (t === "~" || t === "!~") {
        const { Val: pattern } = inner(4);
        if (
          typeof pattern !== "string" ||
          pattern.length > 1024 ||
          /\(\?|\\[1-9]|\[:/.test(pattern)
        )
          unsupported();
        left = { Pattern: { input: left, pattern } };
        if (t === "!~") left = op("not", left);
      } else if (t === "<@") {
        const right = inner(4);
        if (
          right.Op?.[0] !== "parse_json" ||
          typeof right.Op[1][0].Val !== "string"
        )
          unsupported();
        left = op("json_subset", left, right);
      } else if (t === "+") {
        const right = inner(5);
        if (left.Op?.[0] !== "num_nonnulls" || right.Op?.[0] !== "num_nonnulls")
          unsupported();
        left = op("add", left, right);
      } else if (t === "-") {
        const right = inner(rank + 1);
        if (
          ![left, right].every((v) =>
            table.columns.some(
              (c) =>
                c.target === v.Col && ["int", "bigint"].includes(c.storage),
            ),
          )
        )
          unsupported();
        left = op("subtract", left, right);
      } else left = op(t.toLowerCase(), left, inner(rank + 1));
    }
    return left;
  }
  need("CHECK");
  need("(");
  const expression = expr();
  need(")");
  if (at !== tokens.length) unsupported();
  return expression;
}
export function translate(t, metadata) {
  const rules = { checks: [], generate: {}, enums: {}, literals: {} };
  const defaults = {};
  let inactive = 0;
  for (const k of t.constraints) {
    if (k.kind !== "c") continue;
    try {
      rules.checks.push(check(t, k.definition));
    } catch (e) {
      if (!(e instanceof SyntaxError)) throw e;
      inactive++;
    }
  }
  for (const c of t.columns) {
    const key = c.target;
    const labels = metadata.enums
      .filter((e) => e.namespace === c.origin && e.name === c.type)
      .map((e) => e.label);
    if (labels.length) rules.enums[key] = labels;
    const x = c.expression ?? "";
    if (c.generated || Object.hasOwn(t.schema.defaults, key)) continue;
    if (
      ["int", "bigint"].includes(c.storage) &&
      (c.identity || /^nextval\('[^']+'::regclass\)$/.test(x))
    ) {
      rules.generate[key] = "identity";
      continue;
    }
    if (!x) continue;
    if (c.pk && ["text", "varchar"].includes(c.storage)) {
      const scalar = x.match(/^'((?:[^']|'')*)'::text$/);
      if (scalar) rules.literals[key] = scalar[1].replaceAll("''", "'");
    }
    if (c.type === "_text" && c.origin === "pg_catalog") {
      if (x === "ARRAY[]::text[]") defaults[key] = "{}";
      else if (/^ARRAY\['[\w-]+'::text(?:, '[\w-]+'::text)*\]$/.test(x)) {
        const values = Array.from(x.matchAll(/'([\w-]+)'::text/g), (m) => m[1]);
        if (values.every((v) => v.toLowerCase() !== "null"))
          defaults[key] = "{" + values.join(",") + "}";
      }
    }
    if (c.storage === "timestamp" && /^(now\(\)|CURRENT_TIMESTAMP)$/.test(x))
      rules.generate[key] = "now";
    else if (c.storage === "date" && x === "CURRENT_DATE")
      rules.generate[key] = "date";
    else if (c.storage === "uuid" && x === "gen_random_uuid()")
      rules.generate[key] = "uuid";
    else if (c.storage === "double" && /^-?\d+(\.\d+)?$/.test(x))
      defaults[key] = JSON.rawJSON(x);
    else if (c.storage === "json") {
      const literal = x.match(/^'((?:[^']|'')*)'::jsonb?$/);
      if (literal) {
        const v = JSON.parse(literal[1].replaceAll("''", "'"), (_, n, ctx) =>
          typeof n === "number" ? JSON.rawJSON(ctx.source) : n,
        );
        if (
          v !== null &&
          Buffer.byteLength(JSON.stringify(v)) <= 32768 &&
          v.$pulse === undefined
        )
          rules.literals[key] = v;
      }
    }
  }
  const fk = t.constraints.filter((k) => k.kind === "f");
  const foreign = t.references.map((f, i) =>
    fk[i].modification === "c" ? { ...f, update_cascade: true } : f,
  );
  return { rules, defaults, foreign, inactive };
}

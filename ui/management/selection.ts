export const formats = [
  "JSON",
  "CSV",
  "XML",
  "HTML",
  "Markdown",
  "Tab-separated",
  "Column names",
  "Row numbers",
] as const;
export type Format = (typeof formats)[number];
type Row = Record<string, unknown>;
export function display(v: unknown): string {
  return v == null
    ? "NULL"
    : typeof v === "object"
      ? JSON.stringify(v)
      : String(v);
}
function safe(value: unknown) {
  const s = value == null ? "" : display(value);
  return typeof value === "string" && /^\s*[=+@-]|^[\t\r\n]/.test(s)
    ? "'" + s
    : s;
}
export function csvCell(value: unknown) {
  return '"' + safe(value).replaceAll('"', '""') + '"';
}
function escapeText(v: unknown) {
  return display(v)
    .replace(
      /[^\u0009\u000A\u000D\u0020-\uD7FF\uE000-\uFFFD\u{10000}-\u{10FFFF}]/gu,
      "�",
    )
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}
export function serialize(
  format: Format,
  fields: string[],
  items: { row: Row; index: number }[],
  sql: string,
  table: string,
  valuesOnly = false,
) {
  const rows = items.map((x) => x.row);
  const matrix = [
    fields,
    ...rows.map((row) =>
      fields.map((k) => (Object.hasOwn(row, k) ? row[k] : undefined)),
    ),
  ];
  switch (format) {
    case "JSON":
      return JSON.stringify(rows, null, 2);
    case "Column names":
      return fields.join(", ");
    case "Row numbers":
      return items.map((x) => x.index).join(", ");
    case "CSV":
      return matrix.map((r) => r.map(csvCell).join(",")).join("\r\n");
    case "Tab-separated":
      return matrix
        .slice(valuesOnly ? 1 : 0)
        .map((r) => r.map((v) => safe(v).replace(/[\r\n\t]/g, " ")).join("\t"))
        .join("\r\n");
    case "Markdown": {
      const lines = matrix.map(
        (r) =>
          "| " +
          r
            .map((v) =>
              (v === undefined ? "" : display(v))
                .replaceAll("\\", "\\\\")
                .replaceAll("|", "\\|")
                .replaceAll("<", "&lt;")
                .replace(/\r?\n/g, "<br>"),
            )
            .join(" | ") +
          " |",
      );
      lines.splice(1, 0, "| " + fields.map(() => "---").join(" | ") + " |");
      return lines.join("\n");
    }
    case "XML":
      return (
        '<?xml version="1.0" encoding="UTF-8"?>\n<rows>\n' +
        matrix
          .slice(1)
          .map(
            (r) =>
              "  <row>\n" +
              r
                .map((v, i) =>
                  v === undefined
                    ? ""
                    : '    <column name="' +
                      escapeText(fields[i]) +
                      '"' +
                      (v == null
                        ? ' null="true"/>'
                        : ' type="' +
                          typeof v +
                          '">' +
                          escapeText(v) +
                          "</column>"),
                )
                .join("\n") +
              "\n  </row>",
          )
          .join("\n") +
        "\n</rows>"
      );
    case "HTML": {
      const title = escapeText(table || "Query results");
      const cell =
        "border:1px solid #cad6e0;padding:6px 10px;text-align:left;white-space:pre-wrap";
      return (
        '<!doctype html><html><head><meta charset="utf-8"><title>' +
        title +
        '</title></head><body style="font:13px Segoe UI,sans-serif;color:#142a39;background:white"><h2>' +
        title +
        "</h2><p>PulseDB Studio · " +
        rows.length +
        " selected · " +
        new Date().toISOString() +
        "</p>" +
        (sql
          ? '<pre style="background:#edf4f7;padding:12px;white-space:pre-wrap">' +
            escapeText(sql) +
            "</pre>"
          : "") +
        '<table style="border-collapse:collapse"><thead><tr>' +
        fields
          .map(
            (k) =>
              '<th scope="col" style="' +
              cell +
              ';background:#15584f;color:white">' +
              escapeText(k) +
              "</th>",
          )
          .join("") +
        "</tr></thead><tbody>" +
        matrix
          .slice(1)
          .map(
            (r, i) =>
              '<tr style="background:' +
              (i % 2 ? "#f2f7fa" : "white") +
              '">' +
              r
                .map(
                  (v) =>
                    '<td style="' +
                    cell +
                    '">' +
                    (v === undefined
                      ? ""
                      : v == null
                        ? "<i>NULL</i>"
                        : escapeText(v)) +
                    "</td>",
                )
                .join("") +
              "</tr>",
          )
          .join("") +
        "</tbody></table></body></html>"
      );
    }
  }
}
export async function writeSelection(format: Format, data: string) {
  if (
    format === "HTML" &&
    typeof ClipboardItem !== "undefined" &&
    navigator.clipboard.write
  ) {
    await navigator.clipboard.write([
      new ClipboardItem({
        "text/html": new Blob([data], { type: "text/html" }),
        "text/plain": new Blob([data], { type: "text/plain" }),
      }),
    ]);
  } else await navigator.clipboard.writeText(data);
}

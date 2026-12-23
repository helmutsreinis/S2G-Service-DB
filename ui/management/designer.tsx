import { useState, useRef } from "react";
import { Database, Plus, Table2, Trash2, X } from "lucide-react";
const types = [
  "BIGINT",
  "INT",
  "TEXT",
  "BOOLEAN",
  "UUID",
  "DECIMAL(18,2)",
  "DOUBLE",
  "DATE",
  "DATETIME",
  "TIMESTAMP",
  "JSON",
  "BINARY",
  "BLOB",
  "SERIAL",
  "BIGSERIAL",
];
type Column = {
  name: string;
  type: string;
  required: boolean;
  unique: boolean;
};
const newColumn: Column = {
  name: "",
  type: "TEXT",
  required: false,
  unique: false,
};
const valid = (s: string) => /^[a-z_][a-z0-9_]{0,99}$/i.test(s);
export function Designer({
  tables,
  busy,
  prepare,
}: {
  tables: string[];
  busy: boolean;
  prepare: (text: string) => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const names = [...new Set(tables.map((t) => t.split(".")[0]))];
  const [creatingDB, mode] = useState(false),
    [db, database] = useState(""),
    [name, table] = useState("");
  const [columns, edit] = useState<Column[]>([]),
    [pk, primary] = useState(0);
  const target = db.toLowerCase() + "." + name.toLowerCase();
  function open() {
    mode(!names.length);
    database(names[0] || "");
    table("");
    primary(0);
    edit([{ ...newColumn, name: "id", type: "BIGINT" }, newColumn]);
    ref.current?.showModal();
  }
  function patch(i: number, update: Partial<Column>) {
    edit(columns.map((c, j) => (i === j ? { ...c, ...update } : c)));
  }
  function remove(i: number) {
    edit(columns.filter((_, j) => i !== j));
    primary(i === pk ? 0 : i < pk ? pk - 1 : pk);
  }
  const warning =
    !valid(db) ||
    (!creatingDB && (!valid(name) || columns.some((c) => !valid(c.name))))
      ? "Use letters, digits and underscores. Start each name with a letter or underscore."
      : creatingDB
        ? names.includes(db.toLowerCase())
          ? "Database already visible."
          : ""
        : tables.includes(target)
          ? "Table already visible."
          : new Set(columns.map((c) => c.name.toLowerCase())).size !==
              columns.length
            ? "Column names must be distinct."
            : "";
  const ddl = warning
    ? ""
    : creatingDB
      ? "CREATE DATABASE " + db.toLowerCase() + ";"
      : "CREATE TABLE " +
        target +
        " (\n" +
        columns
          .map(
            (c, i) =>
              "  " +
              c.name.toLowerCase() +
              " " +
              c.type +
              (i === pk
                ? " PRIMARY KEY"
                : (c.required ? " NOT NULL" : "") +
                  (c.unique ? " UNIQUE" : "")),
          )
          .join(",\n") +
        "\n);";
  return (
    <>
      <button
        className="icon"
        title="Create database or table"
        aria-label="Create database or table"
        onClick={open}
        disabled={busy}
      >
        <Plus />
      </button>
      <dialog ref={ref} className="designer" aria-label="Object designer">
        <div className="nav-head">
          New object
          <div className="spacer" />
          <button
            className="icon"
            title="Close designer"
            onClick={() => ref.current?.close()}
          >
            <X />
          </button>
        </div>
        <div className="bar">
          <button
            className="quiet"
            aria-pressed={!creatingDB}
            onClick={() => {
              mode(false);
              database(names[0] || "");
            }}
          >
            <Table2 />
            Table
          </button>
          <button
            className="quiet"
            aria-pressed={creatingDB}
            onClick={() => {
              mode(true);
              database("");
            }}
          >
            <Database />
            Database
          </button>
        </div>
        <div className="names">
          <label>
            Database name
            <input
              list={creatingDB ? undefined : "databases"}
              value={db}
              onChange={(e) => database(e.target.value)}
              maxLength={100}
            />
          </label>
          <datalist id="databases">
            {names.map((d) => (
              <option key={d}>{d}</option>
            ))}
          </datalist>
          {!creatingDB && (
            <label>
              Table name
              <input
                value={name}
                onChange={(e) => table(e.target.value)}
                maxLength={100}
              />
            </label>
          )}
        </div>
        {!creatingDB && (
          <>
            <div className="scroll">
              <table>
                <thead>
                  <tr>
                    {[
                      "Column name",
                      "Type",
                      "Primary",
                      "Not null",
                      "Unique",
                      "",
                    ].map((v) => (
                      <th key={v}>{v}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {columns.map((c, i) => (
                    <tr key={i}>
                      <td>
                        <input
                          aria-label={"Column name " + (i + 1)}
                          value={c.name}
                          maxLength={100}
                          onChange={(e) => patch(i, { name: e.target.value })}
                        />
                      </td>
                      <td>
                        <select
                          aria-label={"Type " + (i + 1)}
                          value={c.type}
                          onChange={(e) => patch(i, { type: e.target.value })}
                        >
                          {types.map((t) => (
                            <option key={t}>{t}</option>
                          ))}
                        </select>
                      </td>
                      <td>
                        <input
                          aria-label={"Primary " + (i + 1)}
                          type="radio"
                          name="primary"
                          checked={pk === i}
                          onChange={() => primary(i)}
                        />
                      </td>
                      <td>
                        <input
                          aria-label={"Not null " + (i + 1)}
                          type="checkbox"
                          checked={pk === i || c.required}
                          disabled={pk === i}
                          onChange={(e) =>
                            patch(i, { required: e.target.checked })
                          }
                        />
                      </td>
                      <td>
                        <input
                          aria-label={"Unique " + (i + 1)}
                          type="checkbox"
                          checked={pk === i || c.unique}
                          disabled={pk === i}
                          onChange={(e) =>
                            patch(i, { unique: e.target.checked })
                          }
                        />
                      </td>
                      <td>
                        <button
                          className="icon"
                          title={"Remove column " + (i + 1)}
                          disabled={columns.length === 1}
                          onClick={() => remove(i)}
                        >
                          <Trash2 />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <button
              className="quiet"
              onClick={() => edit([...columns, newColumn])}
            >
              <Plus />
              Add column
            </button>
          </>
        )}
        <h3>SQL preview</h3>
        {warning ? <p>{warning}</p> : <pre>{ddl}</pre>}
        <div className="bar">
          <div className="spacer" />
          <button onClick={() => ref.current?.close()}>Cancel</button>
          <button
            disabled={busy || !ddl}
            className="primary"
            onClick={() => {
              ref.current?.close();
              prepare(ddl);
            }}
          >
            Open in SQL editor
          </button>
        </div>
      </dialog>
    </>
  );
}

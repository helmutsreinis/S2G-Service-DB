import React, { useEffect, useRef, useState } from "react";
import {
  ArrowUpRight,
  Database,
  Search,
  Square,
  Table2,
  X,
} from "lucide-react";
import type { Api, OpenQuery } from "./schema";

type Hit = {
  key: string | null;
  path: string;
  left: boolean;
  prefix: string;
  match: string;
  suffix: string;
  right: boolean;
};
type Matches = { table: string; pk: string; hits: Hit[]; truncated: boolean };
type Report = {
  groups: Matches[];
  scanned: number;
  total: number;
  errors: string[];
  status: string;
};
const maxHits = 500;

// Build only from validated catalog identifiers. Key values remain parameters.
// Keep the original JSON key text for display, including large integer keys.
function rowQuery(table: string, pk: string, key: string | null) {
  if (!key || !/^[a-z_]\w*\.[a-z_]\w*$/i.test(table)) return;
  const cols = pk.split(",");
  if (!cols.every((c) => /^[a-z_]\w*$/i.test(c))) return;
  const parsed = JSON.parse(key);
  const values = Array.isArray(parsed) ? parsed : [parsed];
  if (
    values.length !== cols.length ||
    values.some((v) => typeof v !== "string" && !Number.isSafeInteger(v))
  )
    return;
  const where = cols.map((c, i) => c + " = @key" + i).join(" AND ");
  const params = Object.fromEntries(values.map((v, i) => ["key" + i, v]));
  return {
    sql: "SELECT * FROM " + table + "\nWHERE " + where + ";",
    params: JSON.stringify(params),
  };
}

export function DataSearch({
  api,
  tables,
  visible,
  busy,
  openRow,
}: {
  api: Api;
  tables: string[];
  visible: boolean;
  busy: boolean;
  openRow: OpenQuery;
}) {
  const input = useRef<HTMLInputElement>(null);
  const request = useRef<string>("");
  const [term, setTerm] = useState("");
  const [database, setDatabase] = useState("");
  const [table, setTable] = useState("");
  const [exact, setExact] = useState(false);
  const [sensitive, setSensitive] = useState(false);
  const [running, setRunning] = useState(false);
  const [report, setReport] = useState<Report>();
  const [focus, setFocus] = useState("");
  const databases = Array.from(new Set(tables.map((t) => t.split(".")[0])));
  const candidates = tables.filter(
    (t) => !database || t.startsWith(database + "."),
  );
  const scope = candidates.filter((t) => !table || t === table);
  const results = report?.groups ?? [];
  const count = results.reduce((sum, group) => sum + group.hits.length, 0);
  const limited =
    results.some((g) => g.truncated) ||
    (report && count === maxHits && report.scanned < report.total);
  const tooLong = new TextEncoder().encode(term).length > 512;

  function stop() {
    const id = request.current;
    request.current = "";
    if (!id) return;
    void api({ op: "cancel", statement_id: id }).catch(() => {});
    setRunning(false);
    setReport((r) => r && { ...r, status: "Stopped" });
  }
  useEffect(() => {
    if (visible && !busy) input.current?.focus();
    if (!visible) stop();
  }, [visible, busy]);

  async function search() {
    if (!term || tooLong || running || busy || !scope.length) return;
    setRunning(true);
    setFocus("");
    const summary: Report = {
      groups: [],
      scanned: 0,
      total: scope.length,
      status: "",
      errors: [],
    };
    let remaining = maxHits;
    for (const name of scope) {
      const id = crypto.randomUUID();
      request.current = id;
      setReport({ ...summary, status: "Searching " + name });
      try {
        const r: Matches = await api({
          op: "search_values",
          table: name,
          term,
          exact,
          case_sensitive: sensitive,
          limit: Math.min(100, remaining),
          statement_id: id,
          statement_timeout_ms: 30000,
        });
        if (request.current !== id) return;
        if (!Array.isArray(r?.hits) || typeof r.pk !== "string")
          throw Error("Update the PulseDB server to search data.");
        if (r.hits.length) {
          summary.groups = [...summary.groups, { ...r, table: name }];
          remaining -= r.hits.length;
        }
      } catch (e) {
        if (request.current !== id) return;
        const message = (e as Error).message;
        summary.errors = [...summary.errors, name + " · " + message];
        if (
          /unknown operation|unsupported operation|sign in again|editor transaction|update the pulsedb server/i.test(
            message,
          )
        )
          break;
      }
      summary.scanned++;
      if (remaining <= 0) break;
    }
    request.current = "";
    setRunning(false);
    setReport({
      ...summary,
      status: summary.errors.length
        ? "Incomplete"
        : remaining === 0 && summary.scanned < summary.total
          ? "Result limit reached"
          : "Finished",
    });
  }

  return (
    <section
      hidden={!visible}
      className="data-search"
      aria-label="Database-wide search"
    >
      <div className="bar">
        <h2>Search data</h2>
        <span className="muted">
          {scope.length} {scope.length === 1 ? "table" : "tables"} in scope
        </span>
      </div>
      <form
        className="search-form"
        onSubmit={(e) => {
          e.preventDefault();
          void search();
        }}
        onChange={() => {
          setReport(undefined);
          setFocus("");
        }}
      >
        <div className="search-input">
          <Search />
          <input
            type="search"
            ref={input}
            value={term}
            disabled={running || busy}
            aria-label="Search for a value"
            placeholder="Search text, numbers and nested JSON values"
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => setTerm(e.target.value)}
          />
          {running ? (
            <button
              key="stop"
              type="button"
              className="stop"
              onClick={(e) => {
                e.preventDefault();
                stop();
              }}
            >
              <Square />
              Stop
            </button>
          ) : (
            <button
              key="search"
              className="primary"
              type="submit"
              disabled={busy || !term || tooLong || !scope.length}
            >
              Search
            </button>
          )}
        </div>
        {tooLong && (
          <p role="alert">
            Use a shorter value. Search accepts up to 512 UTF-8 bytes.
          </p>
        )}
        <div className="search-scope">
          <label>
            <Database />
            <select
              aria-label="Search database"
              disabled={running}
              value={database}
              onChange={(e) => {
                setDatabase(e.target.value);
                setTable("");
              }}
            >
              <option value="">All databases</option>
              {databases.map((d) => (
                <option key={d}>{d}</option>
              ))}
            </select>
          </label>
          <label>
            <Table2 />
            <select
              aria-label="Search table"
              disabled={running}
              value={table}
              onChange={(e) => setTable(e.target.value)}
            >
              <option value="">All tables</option>
              {candidates.map((t) => (
                <option key={t}>{t}</option>
              ))}
            </select>
          </label>
          <label>
            <input
              type="checkbox"
              disabled={running}
              checked={exact}
              onChange={(e) => setExact(e.target.checked)}
            />
            Exact value
          </label>
          <label>
            <input
              type="checkbox"
              disabled={running}
              checked={sensitive}
              onChange={(e) => setSensitive(e.target.checked)}
            />
            Match case
          </label>
          <div className="spacer" />
          <button
            type="button"
            className="quiet"
            disabled={running}
            onClick={() => {
              setTerm("");
              setTable("");
              setDatabase("");
              setExact(false);
              setSensitive(false);
              setFocus("");
              setReport(undefined);
              input.current?.focus();
            }}
          >
            <X />
            Clear
          </button>
        </div>
      </form>
      {!report ? (
        <div className="search-empty">
          <Search />
          <h3>Find a value across tables</h3>
          <p>
            Search readable fields and JSON values. Open a match in a new SQL
            tab using its primary key.
          </p>
          <p>
            Each table is scanned separately. Choose a smaller scope for large
            stores.
          </p>
        </div>
      ) : (
        <>
          <div className="search-status" role="status">
            <strong>
              {count} {count === 1 ? "match" : "matches"} in {results.length}{" "}
              {results.length === 1 ? "table" : "tables"}
            </strong>
            <span>
              {report.status} · {report.scanned}/{report.total} tables
            </span>
            {running && (
              <progress
                max={report.total}
                value={report.scanned}
                aria-label="Search progress"
              />
            )}
          </div>
          {limited && (
            <p className="gold">
              Partial results. Studio shows up to 100 matches per table and 500
              overall. Narrow the scope or use Exact value.
            </p>
          )}
          {!!report.errors.length && (
            <details className="search-errors" open>
              <summary>
                {report.errors.length}{" "}
                {report.errors.length === 1 ? "table" : "tables"} could not be
                searched
              </summary>
              {report.errors.map((e) => (
                <div key={e}>{e}</div>
              ))}
            </details>
          )}
          {!count && report.status === "Finished" && (
            <p>No matching values in the selected tables.</p>
          )}
          {count > 0 && (
            <div className="search-results">
              <div
                className="impact-tables"
                aria-label="Filter matching tables"
              >
                <button aria-pressed={!focus} onClick={() => setFocus("")}>
                  All matches<b>{count}</b>
                </button>
                {results.map((g) => (
                  <button
                    key={g.table}
                    aria-pressed={focus === g.table}
                    onClick={() => setFocus(g.table)}
                  >
                    {g.table}
                    <b>
                      {g.hits.length}
                      {g.truncated ? "+" : ""}
                    </b>
                  </button>
                ))}
              </div>
              <div className="search-matches" key={focus}>
                {results
                  .filter((g) => !focus || g.table === focus)
                  .map((g) => (
                    <div key={g.table}>
                      <h3>
                        <Table2 />
                        {g.table}
                        <span>
                          {g.hits.length}
                          {g.truncated ? "+" : ""}
                        </span>
                      </h3>
                      {g.hits.map((hit, i) => {
                        const query = rowQuery(g.table, g.pk, hit.key);
                        return (
                          <div className="search-hit" key={i}>
                            <div>
                              <code>{hit.path}</code>
                              <small>
                                {hit.key === null
                                  ? "Key hidden"
                                  : g.pk + " = " + hit.key}
                              </small>
                            </div>
                            <code>
                              {hit.left && "…"}
                              {hit.prefix}
                              <mark>{hit.match}</mark>
                              {hit.suffix}
                              {hit.right && "…"}
                            </code>
                            <button
                              className="quiet"
                              disabled={busy || running || !query}
                              title={
                                query
                                  ? "Open the current row in a new SQL tab"
                                  : "A readable, safe primary key is required"
                              }
                              onClick={() =>
                                query && openRow(query.sql, query.params, true)
                              }
                            >
                              Open row
                              <ArrowUpRight />
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  ))}
              </div>
            </div>
          )}
        </>
      )}
    </section>
  );
}

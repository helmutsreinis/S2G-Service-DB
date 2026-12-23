import type { Api, Catalog, Row, Schema } from "./schema";
export type Target = { table: string; key: unknown };
export type RecordImage = Target & { row: Row };
export type Snapshot = Map<string, RecordImage>;
type Event = Target & {
  eventId: string;
  seq: number;
  operation: "INSERT" | "UPDATE" | "DELETE";
};
export type Entry = Target & {
  seq: number;
  operation: string;
  observed: string;
  before?: Row;
  after?: Row;
  uncertain: boolean;
  eventId?: string;
};
type Edge = { child: string; fk: Schema["foreign"][number] };
const keyOf = (table: string, key: unknown) => JSON.stringify([table, key]);
function checkKey(v: unknown) {
  if (typeof v !== "string" && !Number.isSafeInteger(v))
    throw Error(
      "A relationship key is missing or cannot be represented exactly.",
    );
}
function tuple(row: Row, columns: string) {
  const parts = columns.split(",").map((k) => row[k]);
  parts.forEach(checkKey);
  return parts.length === 1 ? parts[0] : parts;
}
function name(s: string) {
  if (!/^[a-z_][a-z0-9_]{0,99}$/.test(s))
    throw Error("Unsupported relationship identifier.");
  return s;
}
function qualify(table: string) {
  const parts = table.split(".");
  if (parts.length !== 2) throw Error("Expected a qualified table.");
  return parts.map(name).join(".");
}
export function differences(before?: Row, after?: Row) {
  return [
    ...new Set([...Object.keys(before ?? {}), ...Object.keys(after ?? {})]),
  ].filter((k) => JSON.stringify(before?.[k]) !== JSON.stringify(after?.[k]));
}
export function compare(
  previous: Snapshot,
  next: Snapshot,
  events: Event[],
  through: number,
) {
  const observed = new Date().toISOString();
  const groups = new Map<string, Event[]>();
  for (const event of events) {
    const id = keyOf(event.table, event.key);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id)!.push(event);
  }
  const entries: Entry[] = [];
  let unresolved = 0;
  for (const [id, list] of groups) {
    const old = previous.get(id),
      current = next.get(id);
    if (!old && !current) {
      // A short-lived child may have disappeared before its FK could be inspected.
      if (list.length > 1) unresolved++;
      continue;
    }
    list.forEach((event, i) => {
      const before = i === 0 ? old?.row : undefined;
      const after = i === list.length - 1 ? current?.row : undefined;
      const uncertain =
        (event.operation !== "INSERT" && !before) ||
        (event.operation !== "DELETE" && !after);
      entries.push({ ...event, before, after, uncertain, observed });
    });
  }
  for (const id of new Set([...previous.keys(), ...next.keys()])) {
    if (groups.has(id)) continue;
    const old = previous.get(id),
      current = next.get(id);
    if (!old || !current || differences(old.row, current.row).length) {
      const { table, key } = (old ?? current)!;
      entries.push({
        table,
        key,
        seq: through,
        operation: !old ? "LINKED" : !current ? "UNLINKED" : "OBSERVED",
        observed,
        before: old?.row,
        after: current?.row,
        uncertain: true,
      });
    }
  }
  entries.sort(
    (a, b) =>
      a.seq - b.seq ||
      Number(a.eventId?.split("-")[1] ?? Infinity) -
        Number(b.eventId?.split("-")[1] ?? Infinity),
  );
  return { entries, unresolved };
}

// The feed carries committed row keys, not document bodies. Never assign the
// latest value to an intermediate event just because both share a primary key.
export class TraceReader {
  private catalog: Catalog = {};
  private edges = new Map<string, Edge[]>();
  tables: string[] = [];
  constructor(
    private api: Api,
    readonly target: Target,
  ) {}
  private async sequence() {
    const { seq } = await this.api({ op: "operation_window" });
    if (!Number.isSafeInteger(seq) || seq < 0)
      throw Error("Invalid database sequence.");
    return seq as number;
  }
  async discover() {
    this.catalog = {};
    this.edges.clear();
    const names: string[] = await this.api({ op: "list" });
    if (!names.includes(this.target.table))
      throw Error("The selected table is unavailable.");
    for (const table of names)
      this.catalog[table] = await this.api({ op: "describe", table });
    this.tables = [this.target.table];
    for (const parent of this.tables) {
      const edges: Edge[] = [];
      for (const [child, schema] of Object.entries(this.catalog)) {
        for (const fk of schema.foreign ?? []) {
          if (fk.parent !== parent) continue;
          if (!schema.pk)
            throw Error(
              "A related table has no readable primary key: " + child,
            );
          edges.push({ child, fk });
          if (!this.tables.includes(child)) this.tables.push(child);
        }
      }
      this.edges.set(parent, edges);
    }
  }
  private async snapshot() {
    const rows: Snapshot = new Map();
    let bytes = 0;
    let frontier = new Map<string, Row[]>();
    function add(table: string, key: unknown, row: Row) {
      const id = keyOf(table, key);
      if (rows.has(id)) return;
      bytes += JSON.stringify(row).length;
      if (rows.size >= 10000 || bytes > 16 * 1024 * 1024)
        throw Error(
          "Snapshot exceeds 10,000 rows or 16 million characters. Trace a narrower record.",
        );
      rows.set(id, { table, key, row });
      if (!frontier.has(table)) frontier.set(table, []);
      frontier.get(table)!.push(row);
    }
    const { table, key } = this.target;
    const root = await this.api({ op: "get", table, id: key });
    if (root != null) add(table, key, root);
    while (frontier.size) {
      const level = frontier;
      frontier = new Map();
      for (const [parent, parents] of level)
        for (const { child, fk } of this.edges.get(parent) ?? []) {
          const fields = fk.col.split(",").map(name),
            targets = fk.target.split(",").map(name);
          if (fields.length !== targets.length)
            throw Error("Incomplete foreign key metadata.");
          const keys = parents
            .map((r) => targets.map((k) => r[k]))
            .filter((parts) => parts.every((v) => v !== null));
          const size = fields.length === 1 ? 64 : 1;
          for (let i = 0; i < keys.length; i += size) {
            const args = keys.slice(i, i + size).flat();
            args.forEach(checkKey);
            const placeholders = args.map((_, j) => "@k" + j);
            const where =
              fields.length === 1 && args.length > 1
                ? fields[0] + " IN (" + placeholders.join(", ") + ")"
                : fields
                    .map((f, j) => f + " = " + placeholders[j])
                    .join(" AND ");
            const sql = "SELECT * FROM " + qualify(child) + " WHERE " + where;
            const params = Object.fromEntries(args.map((v, j) => ["k" + j, v]));
            let cursor: unknown;
            do {
              const result = await this.api({
                op: "sql",
                sql,
                params,
                page: { size: 250, cursor },
                result_bytes: 1048576,
              });
              const batch = Array.isArray(result) ? result : result.rows;
              if (!Array.isArray(batch))
                throw Error("Incomplete related row response.");
              for (const row of batch)
                add(child, tuple(row, this.catalog[child].pk), row);
              cursor = result.next;
            } while (cursor);
          }
        }
    }
    return rows;
  }
  private async changes(after: number, through: number, firstOnly = false) {
    const events: Event[] = [];
    if (through < after)
      throw Error("Database sequence moved backwards. Start a new trace.");
    if (through === after) return events;
    for (const table of this.tables) {
      let cursor: string | undefined;
      while (true) {
        const block: Event[] = await this.api({
          op: "changes",
          table,
          ...(cursor ? { cursor } : { after }),
          limit: 500,
        });
        if (!Array.isArray(block)) throw Error("Change feed unavailable.");
        for (const event of block) {
          if (event.seq > through) break;
          if (
            !Number.isSafeInteger(event.seq) ||
            event.table !== table ||
            event.seq <= after
          )
            throw Error("Invalid change sequence.");
          (Array.isArray(event.key) ? event.key : [event.key]).forEach(
            checkKey,
          );
          events.push(event);
          if (firstOnly) return events;
          if (events.length > 20000)
            throw Error("Too many pending changes. Start a new trace.");
        }
        if (block.length < 500 || block.at(-1)!.seq > through) break;
        cursor = block.at(-1)!.eventId;
      }
    }
    return events;
  }
  async capture(since?: number) {
    let retries = 0;
    while (retries < 4) {
      const start = await this.sequence();
      const events =
        since === undefined ? [] : await this.changes(since, start);
      if (since !== undefined && !events.length)
        return { seq: start, events, retries };
      const rows = await this.snapshot();
      const end = await this.sequence();
      if (!(await this.changes(start, end, true)).length)
        return { seq: end, rows, events, retries };
      retries++;
    }
    throw Error(
      "Related tables kept changing during capture. Retry when writes slow down.",
    );
  }
}

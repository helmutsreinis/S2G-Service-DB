// The server sends only validated identifiers, masked SQL and explicit counts.
// A table can appear under multiple aliases. Keep node identity separate from table identity.
export type Source = {
  table: string;
  alias: string;
  on: [string, string] | null;
  left: boolean;
  matches: number | null;
};
export type OrbitEvent = {
  id: number;
  at: number;
  op: string;
  state: "running" | "done" | "failed";
  ms: number | null;
  sql: string | null;
  partial: boolean;
  sources: Source[];
  rows: number | null;
  total: number | null;
};
export type OrbitLogin = {
  id: number;
  user: string;
  login: number;
  calls: number;
  last: number;
};
export type OrbitFeed = {
  sessions: OrbitLogin[];
  events?: OrbitEvent[];
  revision: number | null;
  truncated: boolean;
};
export type Link = {
  child: string;
  parent: string;
  col: string;
  target: string;
  action: string;
};
export type Extra = {
  from: string;
  table: string;
  link: Link;
  column: number;
  row: number;
};
export type Selection = { table: string; id?: string };
export type Card = Selection & {
  id: string;
  column: number;
  row: number;
  source?: Source;
  index?: number;
  link?: Link;
};
export type Edge = {
  from: string;
  to: string;
  label: string;
  kind: "inner" | "left" | "empty" | "extra";
};
export const short = (table: string) => table.split(".").at(-1)!;
export const label = (l: Link) =>
  short(l.child) + "." + l.col + " → " + short(l.parent) + "." + l.target;
export const peer = (l: Link, t: string) =>
  l.child === t ? l.parent : l.child;
export const fmt = (n: number) => n.toLocaleString();
export const ms = (n: number | null) =>
  n === null ? "" : n === 0 ? "<1 ms" : fmt(n) + " ms";
export const count = (n: number, label: string) =>
  fmt(n) + " " + label + (n === 1 ? "" : "s");
export const eventTitle = (e: OrbitEvent) =>
  ({
    select: "Select",
    explain: "Explain",
    list_tables: "List tables",
    describe_table: "Describe",
    get_record: "Get record",
    get_record_tree: "Record tree",
    preview_delete: "Preview delete",
    submit_delete: "Request delete",
    execute_approved_delete: "Approved delete",
    rejected: "Rejected SQL",
  })[e.op] || e.op;

export function relationships(links: Link[]) {
  const byTable = new Map<string, Link[]>();
  for (const link of links)
    for (const key of new Set([link.child, link.parent])) {
      const items = byTable.get(key) ?? [];
      items.push(link);
      byTable.set(key, items);
    }
  return byTable;
}

// Resolve the equality in either order. Unqualified columns belong to the first
// table in PulseDB. Never infer the SQL edges from unrelated schema metadata.
export function queryCards(sources: Source[]) {
  const cards: Card[] = [],
    edges: Edge[] = [];
  const children: number[][] = sources.map(() => []);
  const roots: number[] = [];
  for (const [index, source] of sources.entries()) {
    const id = "q" + index;
    const earlier = source.on?.find(
      (term) => !term.startsWith(source.alias + "."),
    );
    const parent =
      earlier == null
        ? -1
        : earlier.includes(".")
          ? sources.findIndex((s) => s.alias === earlier.split(".")[0])
          : 0;
    const from = cards[parent];
    if (from && source.on) {
      children[parent].push(index);
      edges.push({
        from: from.id,
        to: id,
        label: source.on.join(" = "),
        kind: source.left ? (source.matches === 0 ? "empty" : "left") : "inner",
      });
    } else roots.push(index);
    cards.push({
      index,
      id,
      source,
      table: source.table,
      column: from ? from.column + 1 : 0,
      row: 0,
    });
  }
  let leaf = 0;
  function arrange(i: number): number {
    const ys = children[i].map(arrange);
    return (cards[i].row = ys.length ? (ys[0] + ys.at(-1)!) / 2 : leaf++);
  }
  roots.forEach(arrange);
  // Long chains can use a second row without changing their query order.
  // Keep the original fan-out for trees with parallel join branches.
  if (cards.length > 4 && cards.every((card) => card.row === 0)) {
    const split = Math.ceil(cards.length / 2);
    for (let i = split; i < cards.length; i++) {
      cards[i].column = 2 * split - 1 - i;
      cards[i].row = 1;
    }
  }
  return { cards, edges };
}

export type Diagram = ReturnType<typeof queryCards>;
export function withExtras(
  query: Diagram,
  extras: Extra[],
  links: Map<string, Link[]>,
): Diagram {
  const cards = query.cards.slice(),
    edges = query.edges.slice();
  const connect = (from: string, to: string, link: Link) =>
    edges.push({ from, to, label: label(link), kind: "extra" });
  for (const extra of extras) {
    const id = "x:" + extra.table;
    const node = { ...extra, id };
    const known = links.get(extra.table) ?? [];
    connect(extra.from, id, extra.link);
    for (const link of known) {
      if (link === extra.link) continue;
      const dest = cards.find((n) => n.table === peer(link, extra.table));
      if (dest) connect(dest.id, id, link);
    }
    cards.push(node);
  }
  return { cards, edges };
}

// Connect an off-query table by the shortest declared path, or reveal the next
// layer around a visible card. New columns never reflow the actual SQL tree.
export function expand(
  cards: Card[],
  links: Map<string, Link[]>,
  target: Selection,
  side: -1 | 1,
): Extra[] {
  const visible = cards.find((n) =>
    target.id ? target.id === n.id : n.table === target.table,
  );
  const seen = new Set(cards.map((n) => n.table));
  const column =
    side === 1
      ? Math.max(...cards.map((n) => n.column)) + 1
      : Math.min(...cards.map((n) => n.column)) - 1;
  const additions: Extra[] = [];
  if (visible) {
    for (const link of links.get(target.table) ?? []) {
      const table = peer(link, target.table);
      if (seen.has(table)) continue;
      seen.add(table);
      const i = additions.length;
      additions.push({
        from: visible.id,
        table,
        link,
        column,
        row: visible.row + (i % 2 ? -(i + 1) / 2 : i / 2),
      });
    }
    return additions;
  }
  const pending = cards.map((n) => ({
    id: n.id,
    table: n.table,
    row: n.row,
    path: [] as Extra[],
  }));
  for (const n of pending) {
    for (const link of links.get(n.table) ?? []) {
      const table = peer(link, n.table);
      if (seen.has(table)) continue;
      seen.add(table);
      const path = n.path.concat({
        from: n.id,
        table,
        link,
        column: column + side * n.path.length,
        row: n.row,
      });
      if (table === target.table) return path;
      pending.push({ id: "x:" + table, table, row: n.row, path });
    }
  }
  return [];
}

// Only presentation is formatted here. Do not recover SQL from the diagram.
export function statement(sql: string) {
  return sql
    .replace(
      /(?<!\.)\b((?:left |inner )?join|from|where|group by|having|order by|limit|offset|union(?: all)?|intersect|except)\s/gi,
      "\n$1 ",
    )
    .trim()
    .split("\n")
    .map((line) =>
      line.replace(
        /(?<!\.)\b(explain|select|distinct|count|as|from|join|inner|left|on|where|and|or|not|is|null|group by|having|order by|limit|offset|union|all|intersect|except)\b(?!\.)/gi,
        (v) => v.toUpperCase(),
      ),
    );
}

import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Columns3,
  Focus,
  Grid2X2,
  KeyRound,
  Link2,
  ListFilter,
  Maximize,
  Minus,
  Plus,
  Search,
  Table2,
} from "lucide-react";
import { Catalog } from "./schema";

type Point = { x: number; y: number };
type Positions = Record<string, Point>;
const width = 208,
  header = 35,
  row = 23;
function layout(schema: Catalog, root: string) {
  const positions: Positions = {};
  // Put the busiest relation in the middle and its direct neighbors on either side.
  const names = Object.keys(schema);
  const connected = names.filter(
    (n) =>
      n !== root &&
      (schema[n].foreign.some((f) => f.parent === root) ||
        schema[root].foreign.some((f) => f.parent === n)),
  );
  const order = [
    root,
    ...connected,
    ...names.filter((n) => n !== root && !connected.includes(n)),
  ];
  const columns = Math.max(
    1,
    Math.min(names.length, Math.round(Math.sqrt(names.length * 0.96))),
  );
  const bottom = Array(columns).fill(0);
  const center = Math.floor((columns - 1) / 2);
  for (const [i, n] of order.entries()) {
    const col =
      i === 0
        ? center
        : i <= connected.length && columns > 1
          ? i % 2 === 1
            ? (center + 1) % columns
            : (center + columns - 1) % columns
          : bottom.indexOf(Math.min(...bottom));
    const y = bottom[col];
    positions[n] = { x: col * (width + 76), y };
    bottom[col] += header + row * Object.keys(schema[n].fields).length + 45;
  }
  return positions;
}
function line(start: Point, end: Point, offset: number, top: number) {
  const dy = end.y - start.y;
  if (Math.abs(start.x - end.x) < width + 6) {
    const x = Math.max(start.x, end.x) + width + 24 + offset;
    return (
      "M" +
      (start.x + width) +
      " " +
      start.y +
      " C" +
      x +
      " " +
      (start.y - (dy === 0 ? 35 : 0)) +
      " " +
      x +
      " " +
      (end.y + (dy === 0 ? 35 : 0)) +
      " " +
      (end.x + width) +
      " " +
      end.y
    );
  }
  const a = start.x < end.x ? start.x + width : start.x,
    b = start.x < end.x ? end.x : end.x + width;
  // Long routes go around the intervening column of tables.
  if (Math.abs(a - b) > width) {
    const gap = Math.sign(b - a) * (20 + offset);
    return [
      "M",
      a,
      start.y,
      "h",
      gap,
      "V",
      top - offset,
      "H",
      b - gap,
      "V",
      end.y,
      "H",
      b,
    ].join(" ");
  }
  const mid = (a + b) / 2 + offset;
  return (
    "M" +
    a +
    " " +
    start.y +
    " C" +
    mid +
    " " +
    start.y +
    " " +
    mid +
    " " +
    end.y +
    " " +
    b +
    " " +
    end.y
  );
}

export function Diagram({
  related = false,
  schema,
  active,
  focus,
  select,
  browse,
  build,
}: {
  schema: Catalog;
  related?: boolean;
  active: boolean;
  focus: string;
  select: (name: string) => void;
  browse: (name: string) => void;
  build: (name: string) => void;
}) {
  const names = Object.keys(schema);
  const edges = useMemo(
    () =>
      Object.entries(schema).flatMap(([from, s]) =>
        s.foreign.filter((f) => schema[f.parent]).map((f) => ({ ...f, from })),
      ),
    [schema],
  );
  const root = useMemo(() => {
    const degree = new Map(names.map((n) => [n, 0]));
    for (const edge of edges)
      for (const n of [edge.from, edge.parent])
        degree.set(n, degree.get(n)! + 1);
    return [...names].sort((a, b) => degree.get(b)! - degree.get(a)!)[0];
  }, [schema]);
  const selected = schema[focus] ? focus : root;
  const [positions, set] = useState(() =>
      layout(schema, related ? selected : root),
    ),
    [scale, zoom] = useState(1),
    [pan, move] = useState({ x: 28, y: 28 });
  const [search, filter] = useState(""),
    [neighbors, local] = useState(related),
    [edge, pick] = useState(-1);
  const relation = edges[edge];
  const area = useRef<HTMLDivElement>(null);
  const drag = useRef<{ name: string; mouse: Point; initial: Point } | null>(
    null,
  );
  const connected = edges.filter(
    (e) => e.from === selected || e.parent === selected,
  );
  const visible = names.filter(
    (n) =>
      !neighbors ||
      n === selected ||
      connected.some((e) => e.parent === n || e.from === n),
  );
  const top = Math.min(...visible.map((n) => positions[n].y)) - 14;
  function fit(pos = positions) {
    const box = area.current;
    if (!box?.clientWidth) return;
    const x = Math.min(...visible.map((n) => pos[n].x)),
      y = Math.min(...visible.map((n) => pos[n].y));
    const w = Math.max(...visible.map((n) => pos[n].x + width)) - x;
    const h =
      Math.max(
        ...visible.map(
          (n) => pos[n].y + header + row * Object.keys(schema[n].fields).length,
        ),
      ) - y;
    const k = Math.max(
      0.15,
      Math.min(1.1, (box.clientWidth - 64) / w, (box.clientHeight - 58) / h),
    );
    zoom(k);
    move({
      x: (box.clientWidth - w * k) / 2 - x * k,
      y: (box.clientHeight - h * k) / 2 - y * k,
    });
  }
  const fitLatest = useRef(fit);
  fitLatest.current = fit;
  useEffect(() => {
    if (!active) return;
    const observer = new ResizeObserver(() => fitLatest.current());
    observer.observe(area.current!);
    return () => observer.disconnect();
  }, [active, neighbors, neighbors ? selected : "", schema]);
  function center(name: string) {
    pick(-1);
    select(name);
    const box = area.current!,
      k = Math.max(1, scale);
    zoom(k);
    move({
      x: box.clientWidth / 2 - (positions[name].x + width / 2) * k,
      y: Math.max(30, box.clientHeight / 2 - 90 * k) - positions[name].y * k,
    });
  }
  function scaleAt(
    factor: number,
    x = area.current!.clientWidth / 2,
    y = area.current!.clientHeight / 2,
  ) {
    const k = Math.max(0.15, Math.min(2, scale * factor));
    zoom(k);
    move({
      x: x - ((x - pan.x) * k) / scale,
      y: y - ((y - pan.y) * k) / scale,
    });
  }
  function start(e: React.PointerEvent, name = "") {
    if (e.button !== 0) return;
    e.stopPropagation();
    const target = e.currentTarget;
    target.setPointerCapture(e.pointerId);
    drag.current = {
      name,
      mouse: { x: e.clientX, y: e.clientY },
      initial: name ? positions[name] : pan,
    };
    if (name) {
      select(name);
      pick(-1);
    }
  }
  function pointer(e: React.PointerEvent) {
    const d = drag.current;
    if (!d) return;
    const k = d.name ? scale : 1;
    const next = {
      x: d.initial.x + (e.clientX - d.mouse.x) / k,
      y: d.initial.y + (e.clientY - d.mouse.y) / k,
    };
    if (d.name) set((prev) => ({ ...prev, [d.name]: next }));
    else move(next);
  }
  function anchor(name: string, col: string) {
    const p = positions[name],
      i = Object.keys(schema[name].fields).indexOf(col.split(",")[0]);
    return { x: p.x, y: p.y + header + (Math.max(0, i) + 0.5) * row };
  }
  const matches = names.filter((n) =>
    n.split(".")[1].includes(search.trim().toLowerCase()),
  );
  return (
    <div hidden={!active} className="diagram">
      <div className="diagram-tools">
        <div className="searchbox">
          <Search />
          <input
            placeholder="Find table"
            aria-label="Find diagram table"
            value={search}
            onChange={(e) => filter(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && matches.length) center(matches[0]);
            }}
          />
        </div>
        <button
          className="quiet"
          aria-pressed={neighbors}
          onClick={() => local(!neighbors)}
        >
          <Focus />
          Related only
        </button>
        <button
          className="quiet"
          onClick={() => {
            const pos = layout(schema, selected);
            set(pos);
            fit(pos);
          }}
        >
          <Grid2X2 />
          Arrange
        </button>
        <div className="spacer" />
        <button className="icon" title="Zoom out" onClick={() => scaleAt(0.8)}>
          <Minus />
        </button>
        <span>{Math.round(scale * 100)}%</span>
        <button className="icon" title="Zoom in" onClick={() => scaleAt(1.25)}>
          <Plus />
        </button>
        <button className="icon" title="Fit diagram" onClick={() => fit()}>
          <Maximize />
        </button>
      </div>
      <div className="diagram-space">
        <div
          className="canvas"
          ref={area}
          onPointerDown={(e) => start(e)}
          onPointerMove={pointer}
          onPointerUp={() => (drag.current = null)}
          onPointerCancel={() => (drag.current = null)}
          onWheel={(e) => {
            const box = e.currentTarget.getBoundingClientRect();
            scaleAt(
              e.deltaY < 0 ? 1.1 : 1 / 1.1,
              e.clientX - box.left,
              e.clientY - box.top,
            );
          }}
        >
          <div
            className="world"
            style={{
              transform:
                "translate(" +
                pan.x +
                "px," +
                pan.y +
                "px) scale(" +
                scale +
                ")",
            }}
          >
            <svg className="edges" width="1" height="1" overflow="visible">
              <defs>
                <marker
                  id="arrow"
                  markerWidth="7"
                  markerHeight="7"
                  refX="6"
                  refY="3"
                  orient="auto"
                >
                  <path
                    d="M0 0L6 3L0 6"
                    fill="none"
                    stroke="var(--teal, #74e8c1)"
                    strokeWidth="1.2"
                  />
                </marker>
                <marker
                  id="many"
                  markerWidth="8"
                  markerHeight="12"
                  refX="0"
                  refY="6"
                  orient="auto"
                >
                  <path
                    d="M0 1L7 6L0 11"
                    fill="none"
                    stroke="var(--blue, #7ea7c7)"
                    strokeWidth="1.2"
                  />
                </marker>
              </defs>
              {edges.map((f, i) => {
                if (!visible.includes(f.from) || !visible.includes(f.parent))
                  return null;
                const path = line(
                  anchor(f.from, f.col),
                  anchor(f.parent, f.target),
                  (i % 4) * 4,
                  top,
                );
                const highlight = relation ? i === edge : connected.includes(f);
                return (
                  <g
                    key={i}
                    className={highlight ? "chosen" : ""}
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={() => {
                      pick(i);
                      select(f.from);
                    }}
                  >
                    <title>
                      {f.from}.{f.col} → {f.parent}.{f.target}
                    </title>
                    <path
                      className="wire"
                      d={path}
                      markerStart="url(#many)"
                      markerEnd="url(#arrow)"
                    />
                    <path className="hit" d={path} />
                  </g>
                );
              })}
            </svg>
            {visible.map((n) => {
              const s = schema[n],
                fks = s.foreign.flatMap((f) => f.col.split(","));
              return (
                <div
                  className={
                    "entity " +
                    (n === selected ? "chosen " : "") +
                    (matches.includes(n) ? "" : "dimmed")
                  }
                  key={n}
                  style={{ left: positions[n].x, top: positions[n].y, width }}
                  onPointerDown={(e) => e.stopPropagation()}
                >
                  <button
                    className="entity-name"
                    title={n}
                    aria-label={"Diagram table " + n}
                    onPointerDown={(e) => start(e, n)}
                    onDoubleClick={() => browse(n)}
                    onClick={() => {
                      select(n);
                      pick(-1);
                    }}
                  >
                    <Table2 />
                    {n.split(".")[1]}
                    <small>{Object.keys(s.fields).length}</small>
                  </button>
                  {Object.entries(s.fields).map(([field, type]) => {
                    const index = edges.findIndex(
                      (f) => f.from === n && f.col.split(",").includes(field),
                    );
                    const lit =
                      relation &&
                      ((relation.from === n &&
                        relation.col.split(",").includes(field)) ||
                        (relation.parent === n &&
                          relation.target.split(",").includes(field)));
                    return (
                      <button
                        key={field}
                        className={"attribute " + (lit ? "lit" : "")}
                        onClick={() => {
                          select(n);
                          pick(index);
                        }}
                        title={field}
                      >
                        {s.pk.split(",").includes(field) ? (
                          <KeyRound className="gold" />
                        ) : fks.includes(field) ? (
                          <Link2 className="mint" />
                        ) : (
                          <Columns3 />
                        )}
                        <span>{field}</span>
                        <code>{type}</code>
                      </button>
                    );
                  })}
                </div>
              );
            })}
          </div>
          <div className="legend">
            <KeyRound className="gold" />
            Primary key <Link2 className="mint" />
            Foreign key <span>{edges.length} relationships</span>
          </div>
        </div>
        <div className="diagram-info">
          <h3>
            <Table2 />
            {selected}
          </h3>
          <div className="diagram-buttons">
            <button onClick={() => browse(selected)}>View data</button>
            <button onClick={() => build(selected)}>
              <ListFilter />
              Build query
            </button>
          </div>
          <h4>Relationships · {connected.length}</h4>
          {!connected.length && <p>No visible references in this database.</p>}
          {connected.map((f) => (
            <button
              key={edges.indexOf(f)}
              className={"edge-button " + (relation === f ? "chosen" : "")}
              onClick={() => pick(edges.indexOf(f))}
            >
              <span>
                {f.from.split(".")[1]}.{f.col}
              </span>
              <span>
                → {f.parent.split(".")[1]}.{f.target}
              </span>
              <small>On delete · {f.action}</small>
            </button>
          ))}
          <h4>Tables · {matches.length}</h4>
          {matches.map((n) => (
            <button
              key={n}
              className={"quiet " + (n === selected ? "chosen" : "")}
              onClick={() => center(n)}
            >
              <Table2 />
              {n.split(".")[1]}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Focus,
  Minus,
  Plus,
  RotateCcw,
} from "lucide-react";
import { Card, Diagram, Edge, count, fmt, label, short } from "./orbit-model";

// Keep the labels and click targets at their natural size on a roomy canvas.
// Only scale down when the entire query would otherwise overflow.
const w = 196,
  h = 90,
  stepX = 248,
  stepY = 112;
type Camera = { x: number; y: number; k: number };
type Size = { width: number; height: number };
const xy = (n: Card) => ({ x: n.column * stepX, y: n.row * stepY });
function fit(cards: Card[], box: Size): Camera {
  const width = Math.max(...cards.map((n) => xy(n).x), 0) + w;
  const height = Math.max(...cards.map((n) => xy(n).y), 0) + h;
  const k = Math.max(
    0.25,
    Math.min(1, (box.width - 40) / width, (box.height - 24) / height),
  );
  return {
    x: Math.max(14, (box.width - width * k) / 2),
    y: Math.max(10, (box.height - height * k) / 2),
    k,
  };
}
function connector(a: Card, b: Card, edge: Edge, selected: boolean) {
  const { x, y } = xy(a),
    to = xy(b),
    dx = to.x - x;
  const turn = dx === 0 && edge.kind !== "extra";
  const start = turn ? x + w / 2 : dx >= 0 ? x + w : x,
    end = turn ? to.x + w / 2 : dx > 0 ? to.x : to.x + w;
  const ay = turn ? y + h : y + h / 2,
    by = turn ? to.y : to.y + h / 2,
    midX = (start + end) / 2;
  const sign = dx >= 0 ? 1 : -1;
  const bend = dx ? midX : start + 56;
  let d = `M ${start} ${ay} C ${bend} ${ay} ${bend} ${by} ${end} ${by}`;
  if (turn) d = `M ${start} ${ay} V ${by}`;
  if (edge.kind === "extra" && Math.abs(dx) > stepX) {
    const lane = Math.floor(a.row) * stepY - (stepY - h) / 2;
    const offset = (sign * (stepX - w)) / 2;
    d = `M ${start} ${ay} h ${offset} V ${lane} H ${end - offset} V ${by} H ${end}`;
  }
  return (
    <g className={"oc-edge oc-" + edge.kind + (selected ? " picked" : "")}>
      <title>{edge.label}</title>
      <path d={d} />
      <path className="oc-flow" d={d} />
      <circle cx={start} cy={ay} r="3.5" />
      <path
        className="oc-arrow"
        d={
          turn
            ? `M ${end} ${by} l -5 -8 h 10 Z`
            : `M ${end} ${by} l ${-sign * 8} -5 v 10 Z`
        }
      />
    </g>
  );
}

export function OrbitCanvas({
  query,
  diagram,
  selected,
  inspect,
  add,
  clear,
  tip,
  total,
  reading,
  sql,
}: {
  query: Diagram;
  diagram: Diagram;
  selected?: string;
  inspect: (card: Card) => void;
  add: (n: Card, d: -1 | 1) => void;
  clear: () => void;
  tip: string;
  total: number | null;
  reading: boolean;
  sql: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, measure] = useState<Size>({ width: 840, height: 440 });
  const [manual, setCamera] = useState<Camera>();
  const camera = manual ?? fit(query.cards, size);
  const drag = useRef<{
    x: number;
    y: number;
    start: Camera;
    id: number;
  } | null>(null);
  const nodes = new Map(diagram.cards.map((n) => [n.id, n]));
  const selectedEdges = new Set(
    diagram.edges.filter((e) => e.from === selected || e.to === selected),
  );
  const [grab, grabbing] = useState(false);
  const prev = useRef(query.cards.length);
  const { x, y, k } = camera;
  const pan = (a: number, b: number) =>
    setCamera({ ...camera, x: x + a, y: y + b });
  const scale = (factor: number) => {
    const next = Math.max(0.25, Math.min(1.85, factor * k)),
      r = next / k;
    setCamera({
      k: next,
      x: size.width / 2 - (size.width / 2 - x) * r,
      y: size.height / 2 - (size.height / 2 - y) * r,
    });
  };
  useLayoutEffect(() => {
    const el = ref.current!;
    // The portal has its own viewport. A resize of Orbit need not cause a
    // layout pass in the Studio window that owns this React tree.
    const view = el.ownerDocument.defaultView!;
    const resize = () => {
      const width = el.clientWidth,
        height = el.clientHeight;
      if (width && height)
        measure((old) =>
          old.width === width && old.height === height
            ? old
            : { width, height },
        );
    };
    const observer = new view.ResizeObserver(resize);
    observer.observe(el);
    view.addEventListener("resize", resize);
    resize();
    return () => {
      view.removeEventListener("resize", resize);
      observer.disconnect();
    };
  }, []);
  useEffect(() => {
    const el = ref.current!;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      if (e.ctrlKey) scale(e.deltaY < 0 ? 1.1 : 1 / 1.1);
      else pan(e.shiftKey ? -e.deltaY : -e.deltaX, e.shiftKey ? 0 : -e.deltaY);
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  });
  // Reveal the nearest new card without changing the layout of any prior card.
  useLayoutEffect(() => {
    const first = diagram.cards[prev.current];
    prev.current = diagram.cards.length;
    if (!first || !first.link) return;
    const last = diagram.cards.at(-1)!;
    const n = xy(first.column === last.column ? first : last);
    const a = n.x * k + x,
      b = n.y * k + y;
    const adjust = (p: number, len: number, limit: number) =>
      p < 20 ? 20 - p : Math.min(0, limit - 20 - p - len);
    pan(adjust(a, w * k, size.width), adjust(b, h * k, size.height));
  }, [diagram.cards.length]);
  return (
    <div className="oc-scene">
      <div
        ref={ref}
        className={"oc-canvas" + (grab ? " dragging" : "")}
        tabIndex={0}
        role="region"
        aria-label="Query map. Drag or use arrow keys to pan."
        onKeyDown={(e) => {
          const d: Record<string, [number, number]> = {
            ArrowLeft: [94, 0],
            ArrowRight: [-94, 0],
            ArrowUp: [0, 78],
            ArrowDown: [0, -78],
          };
          if (d[e.key]) {
            e.preventDefault();
            pan(...d[e.key]);
          }
          if (e.key === "Home") setCamera(undefined);
        }}
        onPointerDown={(e) => {
          if ((e.target as Element).closest("button") || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = {
            x: e.clientX,
            y: e.clientY,
            start: camera,
            id: e.pointerId,
          };
          grabbing(true);
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (d && d.id === e.pointerId)
            setCamera({
              ...d.start,
              x: d.start.x + e.clientX - d.x,
              y: d.start.y + e.clientY - d.y,
            });
        }}
        onLostPointerCapture={() => {
          drag.current = null;
          grabbing(false);
        }}
        style={{ backgroundPosition: x + "px " + y + "px" }}
      >
        <div
          className="oc-stage"
          style={{
            transform: "translate(" + x + "px," + y + "px) scale(" + k + ")",
          }}
        >
          <svg className="oc-pipes" width="1" height="1" aria-hidden="true">
            {diagram.edges.map((edge, i) => (
              <React.Fragment key={i}>
                {connector(
                  nodes.get(edge.from)!,
                  nodes.get(edge.to)!,
                  edge,
                  selectedEdges.has(edge),
                )}
              </React.Fragment>
            ))}
          </svg>
          {diagram.cards.map((n) => {
            const { x: left, y: top } = xy(n);
            const s = n.source,
              amount = s?.matches;
            const kind = n.link
              ? "extra"
              : !s?.on
                ? "source"
                : s.left
                  ? amount === 0
                    ? "empty"
                    : "left"
                  : "inner";
            const head = n.link
              ? "Schema only"
              : !s?.on
                ? sql
                  ? "From"
                  : "Table"
                : s.left
                  ? "Left join"
                  : "Inner join";
            const formula = n.link
              ? label(n.link)
              : s?.on?.join(" = ") || n.table;
            return (
              <div
                key={n.id}
                data-table={n.table}
                className={
                  "oc-card oc-" + kind + (selected === n.id ? " picked" : "")
                }
                style={{ top, left, width: w, height: h }}
              >
                <button
                  className="oc-body"
                  aria-pressed={selected === n.id}
                  onClick={() => inspect(n)}
                  title={n.table + " · " + formula}
                >
                  <span className="oc-type">
                    {head} {s && s.alias !== short(n.table) && <b>{s.alias}</b>}
                  </span>
                  <strong>{short(n.table)}</strong>
                  <span className="oc-key">{formula}</span>
                  <span className="oc-values">
                    {n.link ? (
                      "Outside this statement"
                    ) : reading ? (
                      "Running…"
                    ) : !s?.on ? (
                      total != null ? (
                        count(total, "row") + " counted"
                      ) : sql ? (
                        "Starting table"
                      ) : (
                        "MCP request"
                      )
                    ) : amount != null ? (
                      <>
                        {fmt(amount)} matched{" "}
                        {total != null && amount <= total && (
                          <em> · {fmt(total - amount)} null</em>
                        )}
                      </>
                    ) : s.left ? (
                      "Keeps unmatched rows"
                    ) : (
                      "Matching rows only"
                    )}
                  </span>
                </button>
                {([-1, 1] as const).map((d) => (
                  <button
                    key={d}
                    className={"oc-add " + (d < 0 ? "before" : "after")}
                    aria-label={
                      "Expand " +
                      (s?.alias || short(n.table)) +
                      " to the " +
                      (d < 0 ? "left" : "right")
                    }
                    title={
                      "Show related tables on the " + (d < 0 ? "left" : "right")
                    }
                    onClick={() => add(n, d)}
                  >
                    <Plus />
                  </button>
                ))}
              </div>
            );
          })}
        </div>
      </div>
      <div className="oc-tools">
        <span role="status">
          {tip || "Drag to pan · Use + on a table to explore"}
        </span>
        <button
          className="icon"
          title="Pan left"
          onClick={() => pan(size.width * 0.45, 0)}
        >
          <ArrowLeft />
        </button>
        <button
          className="icon"
          title="Pan right"
          onClick={() => pan(-size.width * 0.45, 0)}
        >
          <ArrowRight />
        </button>
        <button
          className="icon"
          title="Zoom out"
          onClick={() => scale(1 / 1.14)}
        >
          <Minus />
        </button>
        <button className="icon" title="Zoom in" onClick={() => scale(1.14)}>
          <Plus />
        </button>
        <button onClick={() => setCamera(undefined)}>
          <Focus />
          Center query
        </button>
        {diagram.cards.length > query.cards.length && (
          <button
            onClick={() => {
              setCamera(undefined);
              clear();
            }}
          >
            <RotateCcw />
            Clear extras
          </button>
        )}
      </div>
    </div>
  );
}

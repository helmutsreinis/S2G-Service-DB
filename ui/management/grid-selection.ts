import { useEffect, useRef, useState } from "react";
type Item = { row: Record<string, any>; index: number };
type Point = { index: number; field?: string };
type Modifiers = { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean };
// A null field set represents a whole row, including columns currently off screen.
type Picked = Map<number, Set<string> | null>;
export function useSelection(
  shown: Item[],
  fields: string[],
  source: unknown,
  needle: string,
) {
  const [picked, pick] = useState<Picked>(new Map());
  const anchor = useRef<Point | null>(null);
  const drag = useRef<{ start: Point; base: Picked; moving: boolean } | null>(
    null,
  );
  const [notice, notify] = useState("");
  function clear() {
    pick(new Map());
    anchor.current = null;
    drag.current = null;
    notify("");
  }
  useEffect(clear, [source, needle]);
  function has(index: number, field: string) {
    const set = picked.get(index);
    return set === null || !!set?.has(field);
  }
  function rectangle(start: Point, end: Point, base: Picked) {
    const a = shown.findIndex((r) => r.index === start.index),
      b = shown.findIndex((r) => r.index === end.index);
    if (a < 0 || b < 0) return;
    const left = fields.indexOf(start.field ?? ""),
      right = fields.indexOf(end.field ?? "");
    const columns =
      left < 0 || right < 0
        ? null
        : fields.slice(Math.min(left, right), Math.max(left, right) + 1);
    const next = new Map(base);
    for (const { index } of shown.slice(Math.min(a, b), Math.max(a, b) + 1)) {
      if (!columns) next.set(index, null);
      else if (next.get(index) !== null)
        next.set(index, new Set([...(next.get(index) ?? []), ...columns]));
    }
    pick(next);
    notify("");
  }
  function choose(index: number, e: Modifiers, field?: string) {
    const next: Picked = e.ctrlKey || e.metaKey ? new Map(picked) : new Map();
    const point = { index, field };
    if (e.shiftKey && anchor.current) {
      rectangle(anchor.current, point, next);
      return;
    }
    anchor.current = point;
    if (field === undefined) {
      if (next.get(index) === null) next.delete(index);
      else next.set(index, null);
    } else {
      const set = new Set(next.get(index) === null ? fields : next.get(index));
      if (set.has(field)) set.delete(field);
      else set.add(field);
      if (set.size) next.set(index, set);
      else next.delete(index);
    }
    pick(next);
    notify("");
  }
  function startDrag(index: number, field: string, e: React.MouseEvent) {
    drag.current = null;
    if (e.button !== 0) return;
    const start =
      e.shiftKey && anchor.current ? anchor.current : { index, field };
    drag.current = {
      start,
      base: e.ctrlKey || e.metaKey ? picked : new Map(),
      moving: false,
    };
  }
  function enter(index: number, field: string, e: React.MouseEvent) {
    const d = drag.current;
    if (!d || e.buttons !== 1) return;
    anchor.current = d.start;
    d.moving = true;
    rectangle(d.start, { index, field }, d.base);
  }
  function dragged() {
    const moved = !!drag.current?.moving;
    drag.current = null;
    return moved;
  }
  function all() {
    pick(new Map(shown.map((r) => [r.index, null])));
    anchor.current = shown.length ? { index: shown[0].index } : null;
    notify("");
  }
  const selected = shown.filter((r) => picked.has(r.index));
  const partial = selected.some((r) => picked.get(r.index) !== null);
  const columns = partial
    ? fields.filter((k) => selected.some((r) => has(r.index, k)))
    : fields;
  const count = partial
    ? selected.reduce(
        (n, r) => n + (picked.get(r.index)?.size ?? fields.length),
        0,
      )
    : selected.length;
  const items = () =>
    selected.map(({ row, index }) => ({
      index,
      row: Object.fromEntries(
        columns
          .filter((k) => has(index, k))
          .map((k) => [k, Object.hasOwn(row, k) ? row[k] : null]),
      ),
    }));
  return {
    has,
    choose,
    selected,
    columns,
    count,
    partial,
    items,
    all,
    clear,
    startDrag,
    enter,
    dragged,
    picked,
    notice,
    notify,
  };
}

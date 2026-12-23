import type { Target, Snapshot, Entry } from "./trace";
import { desktopRequest, profileUser } from "./desktop";

export type Task = {
  id: string;
  name: string;
  target: Target;
  phase: "Capturing baseline" | "Ready" | "Stopped" | "Interrupted" | "Paused";
  baseline?: Snapshot;
  latest?: Snapshot;
  seq?: number;
  start?: number;
  started?: string;
  checked?: string;
  tables: string[];
  entries: Entry[];
  retries: number;
  unresolved: number;
  error?: string;
};
export type Meta = {
  id: string;
  kind: "task" | "run";
  name: string;
  target: Target;
  at: string;
  count?: number;
};
type List = { summaries: Meta[]; damaged: number };
type Request =
  | { operation: "list" }
  | { operation: "get"; key: string }
  | { operation: "remove"; key: string }
  | { operation: "put"; key: string; meta: Meta; payload: unknown };
export function pack(task: Task) {
  return {
    ...task,
    baseline: [...task.baseline!.values()],
    latest: [...task.latest!.values()],
  };
}
function unpack(data: ReturnType<typeof pack>, meta: Meta): Task {
  if (
    !data ||
    data.id !== meta.id ||
    data.phase !== "Stopped" ||
    !Array.isArray(data.entries)
  )
    throw Error("Invalid saved execution.");
  const restore = (rows: typeof data.baseline) =>
    new Map(rows.map((r) => [JSON.stringify([r.table, r.key]), r]));
  return {
    ...data,
    baseline: restore(data.baseline),
    latest: restore(data.latest),
  };
}
async function browserStorage(account: string, op: Request) {
  const db = await new Promise<IDBDatabase>((resolve, reject) => {
    const req = indexedDB.open("pulsedb-trace-library-v1", 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore("index");
      req.result.createObjectStore("runs");
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  try {
    return await new Promise<unknown>((resolve, reject) => {
      const tx = db.transaction(
        ["index", "runs"],
        op.operation === "get" || op.operation === "list"
          ? "readonly"
          : "readwrite",
      );
      tx.onabort = () =>
        reject(tx.error ?? Error("Trace storage unavailable."));
      const index = tx.objectStore("index"),
        runs = tx.objectStore("runs");
      if (op.operation === "list") {
        const req = index.getAll(IDBKeyRange.bound([account], [account, []]));
        tx.oncomplete = () => resolve({ summaries: req.result, damaged: 0 });
        return;
      }
      const key = [account, op.key];
      if (op.operation === "get") {
        const req = runs.get(key);
        tx.oncomplete = () => resolve(req.result);
        return;
      }
      if (op.operation === "remove") {
        index.delete(key);
        runs.delete(key);
      } else {
        index.put(op.meta, key);
        if (op.meta.kind === "run") runs.put(op.payload, key);
      }
      tx.oncomplete = () => resolve(true);
    });
  } finally {
    db.close();
  }
}
export function library(account: string) {
  async function request<T>(op: Request): Promise<T> {
    const data = profileUser
      ? (
          await desktopRequest<{ result: unknown }>({
            action: "traces",
            account,
            ...op,
          })
        ).result
      : await browserStorage(account, op);
    if (!data || (data as { failed?: boolean }).failed)
      throw Error(
        "Local trace storage unavailable. Check your profile and available space.",
      );
    return data as T;
  }
  return {
    list: () => request<List>({ operation: "list" }),
    save: (meta: Meta, run?: Task) =>
      request({
        operation: "put",
        key: meta.id,
        meta,
        payload: run ? pack(run) : null,
      }),
    load: async (meta: Meta) =>
      unpack(
        await request<ReturnType<typeof pack>>({
          operation: "get",
          key: meta.id,
        }),
        meta,
      ),
    remove: (key: string) => request({ operation: "remove", key }),
  };
}

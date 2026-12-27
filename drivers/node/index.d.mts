/** Native PulseDB v1 client for server-side Node.js. */
export class PulseError extends Error {
  constructor(code: string, message?: string, options?: ErrorOptions);
  code: string;
  step?: number;
  missing?: boolean;
}

export interface PoolOptions {
  port: number;
  user: string;
  password: string;
  /** Trusted server.der bytes or PEM certificate. */
  certificate: Uint8Array | string;
  losslessNumbers?: boolean;
  size?: number;
  maxQueue?: number;
  timeout?: number;
  acquireTimeout?: number;
}

export interface PoolStats {
  connections: number;
  transactions: number;
  commits: number;
  conflicts: number;
  unknown: number;
  peakQueue: number;
  requests: number;
  queueTimeouts: number;
  queueFull: number;
  queueMs: number;
  maxWaitMs: number;
  connectMs: number;
  waiting: number;
  active: number;
}

export interface Session {
  bulkInsert(
    table: string,
    columns: readonly string[],
    rows: readonly (readonly unknown[])[],
    options?: { upsert?: boolean; operationId?: string },
  ): Promise<{ inserted: number; updated: number; skipped: number }>;
  run<Result = unknown>(command: {
    op: string;
    [field: string]: unknown;
  }): Promise<Result>;
  sql<Result = unknown>(
    text: string,
    params?: Record<string, unknown>,
  ): Promise<Result>;
  readBatch(
    table: string,
    commands: readonly {
      op: "get" | "get_many" | "select";
      table?: never;
      join?: never;
      [field: string]: unknown;
    }[],
  ): Promise<unknown[]>;
  /** Preserves key order. Missing and hidden rows are null. */
  getMany<Row extends object = Record<string, unknown>>(
    table: string,
    ids: readonly (string | number | bigint)[],
    select?: readonly string[],
  ): Promise<(Row | null)[]>;
}

type Target =
  | { id: string | number | bigint; by?: never }
  | { by: Record<string, string | number | bigint | boolean>; id?: never };
export type AtomicStep = { table: string } & (
  | ({ op: "guard"; equals: Record<string, unknown> } & Target)
  | { op: "insert"; row: Record<string, unknown> }
  | { op: "upsert"; row: Record<string, unknown>; target?: string[]; set?: string[]; nothing?: boolean }
  | { op: "insert_many"; rows: readonly Record<string, unknown>[] }
  | ({ op: "update"; row: Record<string, unknown> } & Target)
  | ({ op: "decrement" | "increment"; column: string; amount: number | bigint } & Target)
  | ({ op: "delete"; budget?: number } & Target)
);
export interface MonitorStats {
  halted: boolean;
  queue_depth: number;
  writes: Record<string, number | bigint>;
  automatic: Record<string, number | bigint | boolean>;
  audit_export: Record<string, number | bigint | boolean | null>;
  deliveries: Record<string, number | bigint | null>;
  history: Record<string, number | bigint>;
}
export interface Transaction extends Session {
  pages<Row = Record<string, unknown>>(
    sql: string,
    params?: Record<string, unknown>,
    size?: number,
  ): AsyncIterable<Row[]>;
}
export type PipelineWrite = (
  | { op: "sql"; sql: string; params?: Record<string, unknown> }
  | { op: "atomic"; commands: readonly Exclude<AtomicStep, { op: "delete" | "upsert" | "insert_many" }>[] }
  | { op: "increment"; table: string; id: string | number | bigint; column: string; amount: number | bigint }
  | { op: "insert" | "update" | "patch"; table: string; [field: string]: unknown }
) & { operation_id?: string; operation_seq?: number };

export interface Pool extends Session {
  writePipeline(commands: readonly PipelineWrite[]): Promise<
    ({ ok: unknown; error?: never } | { error: string; ok?: never })[]
  >;
  increment(
    table: string,
    id: string | number | bigint,
    column: string,
    amount?: number | bigint,
    operationId?: string,
  ): Promise<{ affected: 0 | 1 }>;
  prepared<Result = unknown>(
    sql: string,
    params?: Record<string, unknown>,
    operationId?: string,
  ): Promise<Result>;
  atomic(
    commands: readonly AtomicStep[],
    operationId?: string,
  ): Promise<{ applied: number }>;
  monitor(): Promise<MonitorStats>;
  ready(): Promise<void>;
  stats(): PoolStats;
  transaction<T>(callback: (session: Transaction) => T): Promise<Awaited<T>>;
  close(): void;
}

export function createPool(options: PoolOptions): Pool;

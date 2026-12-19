/** Native PulseDB v1 client for server-side Node.js. */
export class PulseError extends Error {
  constructor(code: string, message?: string, options?: ErrorOptions);
  code: string;
}

export interface PoolOptions {
  port: number;
  user: string;
  password: string;
  /** Trusted server.der bytes or PEM certificate. */
  certificate: Uint8Array | string;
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
  run<Result = unknown>(command: {
    op: string;
    [field: string]: unknown;
  }): Promise<Result>;
  sql<Result = unknown>(
    text: string,
    params?: Record<string, unknown>,
  ): Promise<Result>;
  /** Preserves key order. Missing and hidden rows are null. */
  getMany<Row extends object = Record<string, unknown>>(
    table: string,
    ids: readonly (string | number | bigint)[],
    select?: readonly string[],
  ): Promise<(Row | null)[]>;
}

export interface Pool extends Session {
  ready(): Promise<void>;
  stats(): PoolStats;
  transaction<T>(callback: (session: Session) => T): Promise<Awaited<T>>;
  close(): void;
}

export function createPool(options: PoolOptions): Pool;

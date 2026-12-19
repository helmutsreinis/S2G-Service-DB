// Receipts, the "recent orders" change-feed consumer and the ops status report.
import { setTimeout as delay } from "node:timers/promises";
import { retryRead } from "./db.mjs";

const LINES_BY_ORDER =
  "SELECT id, productid, quantity, unit_cents FROM shop.order_lines WHERE orderid = @id LIMIT 100";

/** Read-only order lookup through the `ops` account. */
export function createReceipts(db) {
  let names;
  async function productNames() {
    if (!names) {
      const rows = await db.sql(
        "SELECT id, sku, name FROM shop.products LIMIT 1000",
      );
      names = new Map(rows.map((r) => [r.id, r]));
    }
    return names;
  }
  return (id) => retryRead(() => receipt(id));
  async function receipt(id) {
    // Three point reads. They are separate snapshots, which is acceptable
    // here: an order and its lines commit together and never change.
    const order = await db.run({ op: "get", table: "shop.orders", id });
    if (!order) return null;
    const [lines, payment, products] = [
      await db.sql(LINES_BY_ORDER, { id }),
      await db.run({ op: "get", table: "shop.payments", id }),
      await productNames(),
    ];
    return {
      id: order.id,
      location: order.locationid,
      customer: order.customer,
      placed: order.placed,
      totalCents: order.total_cents,
      lines: lines
        .map((l) => ({
          productId: l.productid,
          sku: products.get(l.productid)?.sku,
          name: products.get(l.productid)?.name,
          quantity: l.quantity,
          unitCents: l.unit_cents,
        }))
        .sort((a, b) => a.productId - b.productId),
      payment: payment
        ? { status: payment.status, recorded: payment.recorded }
        : { status: "pending" },
    };
  }
}

/**
 * Durable change-feed consumer. PulseDB keeps the position per account, table
 * and consumer name, so a restarted site resumes where it stopped. Events
 * carry keys only, so each page needs a second read for the rows.
 */
export function createRecentOrders(
  db,
  { consumer = "recent_orders", keep = 25, intervalMs = 400, log } = {},
) {
  const table = "shop.orders";
  const recent = [];
  const state = {
    polls: 0,
    events: 0,
    acked: null,
    lastError: null,
    lastPoll: null,
  };
  let stopped = false,
    loop;

  async function poll() {
    const events = await db.run({ op: "changes", table, consumer, limit: 100 });
    state.polls++;
    state.lastPoll = new Date().toISOString();
    if (!events.length) return 0;
    const ids = [
      ...new Set(
        events.filter((e) => e.operation !== "DELETE").map((e) => e.key),
      ),
    ];
    const rows = ids.length
      ? await db.getMany(table, ids, [
          "id",
          "locationid",
          "total_cents",
          "placed",
          "customer",
        ])
      : [];
    // Redelivery is possible until the acknowledgement lands. Stay idempotent.
    for (const row of rows) {
      if (!row || recent.some((r) => r.id === row.id)) continue;
      recent.unshift({
        id: row.id,
        location: row.locationid,
        totalCents: row.total_cents,
        placed: row.placed,
        customer: row.customer,
      });
    }
    recent.length = Math.min(recent.length, keep);
    const cursor = events.at(-1).eventId;
    await db.run({ op: "ack_changes", table, consumer, cursor });
    state.acked = cursor;
    state.events += events.length;
    return events.length;
  }
  async function run() {
    while (!stopped) {
      try {
        const n = await poll();
        state.lastError = null;
        if (n === 100) continue; // drain a backlog without sleeping
      } catch (error) {
        state.lastError = error.code ?? error.message;
        log?.("change feed: " + state.lastError);
      }
      await delay(intervalMs);
    }
  }
  return {
    start() {
      loop ??= run();
    },
    poll,
    list: () => recent.slice(),
    async status() {
      const lag = await db
        .run({ op: "consumer_status", table, consumer })
        .catch((error) => ({ error: error.code ?? error.message }));
      return { consumer, table, ...state, ...lag };
    },
    async stop() {
      stopped = true;
      await loop;
    },
  };
}

/**
 * Webhook, audit-export and maintenance status.
 *
 * The figures come from `monitor` through the read-only ops account, which
 * holds the restricted monitoring grant (engine 4023056+). They are store-wide
 * aggregates. The per-delivery list still needs a human administrator, so it
 * appears only when the launcher is asked to pass one in (SHOP_OPS_DETAIL=1).
 */
export function createOpsReport({ db, admin, feed, receiver, pools = {} }) {
  return async function report() {
    const part = (promise) =>
      promise.catch((error) => ({ error: error.code ?? error.message }));
    const [stats, history, consumer] = await Promise.all([
      part(db.monitor()),
      admin ? part(admin({ op: "delivery_history" })) : null,
      feed ? feed.status() : null,
    ]);
    const d = stats.deliveries;
    return {
      at: new Date().toISOString(),
      webhooks: stats.error
        ? stats
        : {
            pending: d.pending,
            deadLetters: d.dead_letters,
            records: d.records,
            oldestMs: d.oldest_ms,
            limits: { maxPending: d.max_pending, maxBytes: d.max_bytes },
            counts: history && !history.error ? history.counts : undefined,
            recent:
              history && !history.error
                ? history.records.slice(-15).map((r) => ({
                    id: r.id,
                    status: r.status,
                    attempts: r.attempts,
                    code: r.code,
                    replays: r.replays ?? 0,
                  }))
                : null,
          },
      auditExport: stats.error
        ? stats
        : stats.audit_export?.attached
          ? stats.audit_export
          : null,
      automatic: stats.error ? stats : (stats.automatic ?? null),
      writes: stats.error
        ? null
        : {
            halted: stats.halted,
            queueDepth: stats.queue_depth,
            ...stats.writes,
            history: stats.history,
          },
      changeFeed: consumer,
      recentOrders: feed?.list() ?? [],
      paymentReceiver: receiver?.stats() ?? null,
      pools: Object.fromEntries(
        Object.entries(pools).map(([name, pool]) => [name, pool.stats()]),
      ),
    };
  };
}

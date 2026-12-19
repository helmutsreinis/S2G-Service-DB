// Atomic, idempotent checkout.
//
// Default ("atomic", engine 4023056+): one request carrying one guarded batch.
// Insert the order under its UUID, guard every price, decrement each stock row
// through the (productid, locationid) index only if enough is left, insert the
// lines and one payment request (the outbox row). All or nothing, evaluated at
// one position in the writer queue, so there is no optimistic retry.
//
// "transaction" keeps the original path for comparison: an explicit
// transaction that reads, checks and writes over nine or more round trips and
// retries on CONFLICT.
//
// Nothing here calls the payment receiver. PulseDB's webhook does that after
// commit.
import { setTimeout as delay } from "node:timers/promises";

export class Declined extends Error {
  constructor(code) {
    super(code);
    this.code = code;
  }
}
const UUID =
  /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const MAX_LINES = 20;
const MAX_QTY = 99;

function valid(condition) {
  if (!condition) throw new Declined("INVALID_CART");
}
const plain = (o) => o && typeof o === "object" && !Array.isArray(o);

/** Validates browser input and produces a canonical cart for comparison. */
export function normalize(input) {
  valid(plain(input));
  const { id, location, items, customer = "Guest", ...rest } = input;
  valid(Object.keys(rest).length === 0);
  valid(typeof id === "string" && UUID.test(id));
  valid(Number.isSafeInteger(location) && location >= 1 && location <= 9999);
  valid(
    typeof customer === "string" &&
      customer.trim().length > 0 &&
      customer.length <= 80,
  );
  valid(Array.isArray(items) && items.length > 0 && items.length <= MAX_LINES);
  const lines = items
    .map((item) => {
      valid(plain(item) && Object.keys(item).length === 3);
      const { id, qty, cents } = item;
      valid(
        [id, qty, cents].every(Number.isSafeInteger) &&
          id >= 1 &&
          qty >= 1 &&
          qty <= MAX_QTY &&
          cents >= 0,
      );
      return { id, qty, cents };
    })
    // A fixed order also means two carts lock their rows in the same order.
    .sort((a, b) => a.id - b.id);
  valid(new Set(lines.map((l) => l.id)).size === lines.length);
  return {
    id,
    location,
    customer: customer.trim(),
    lines,
    cart: JSON.stringify({ location, lines }),
  };
}

const STOCK_BY_PAIR =
  "SELECT id, available FROM shop.stock WHERE productid = @p AND locationid = @l";

export function createCheckout(
  db,
  {
    mode = "atomic",
    conflictAttempts = 24,
    unknownAttempts = 4,
    unknownBackoffMs = 150,
    now = () => new Date().toISOString(),
  } = {},
) {
  const metrics = {
    placed: 0,
    replays: 0,
    declined: 0,
    conflicts: 0,
    conflictExhausted: 0,
    guardRaces: 0,
    unknown: 0,
    verifying: 0,
    unavailable: 0,
  };

  function receipt(order, quote, replay) {
    if (order.cart !== quote.cart) throw new Declined("KEY_MISMATCH");
    return {
      status: "PLACED",
      id: order.id,
      location: order.locationid,
      totalCents: order.total_cents,
      placed: order.placed,
      replay,
    };
  }

  // No side effects outside the transaction: safe to run again after CONFLICT.
  async function place(tx, quote) {
    const prior = await tx.run({
      op: "get",
      table: "shop.orders",
      id: quote.id,
    });
    if (prior) return receipt(prior, quote, true);
    const products = await tx.getMany(
      "shop.products",
      quote.lines.map((l) => l.id),
      ["id", "price_cents"],
    );
    let total = 0;
    for (const [i, line] of quote.lines.entries()) {
      if (!products[i]) throw new Declined("UNKNOWN_PRODUCT");
      if (products[i].price_cents !== line.cents)
        throw new Declined("PRICE_CHANGED");
      total += line.qty * line.cents;
      valid(Number.isSafeInteger(total));
    }
    // Read every stock row before the first write so a sold-out cart never
    // stages anything.
    const stock = [];
    for (const line of quote.lines) {
      const rows = await tx.sql(STOCK_BY_PAIR, {
        p: line.id,
        l: quote.location,
      });
      if (rows.length !== 1) throw new Declined("NOT_STOCKED_HERE");
      if (
        !Number.isSafeInteger(rows[0].available) ||
        rows[0].available < line.qty
      )
        throw new Declined("OUT_OF_STOCK");
      stock.push(rows[0]);
    }
    for (const [i, line] of quote.lines.entries())
      await tx.run({
        op: "update",
        table: "shop.stock",
        id: stock[i].id,
        row: { available: stock[i].available - line.qty },
      });
    const order = {
      id: quote.id,
      locationid: quote.location,
      cart: quote.cart,
      total_cents: total,
      placed: now(),
      customer: quote.customer,
    };
    await tx.run({ op: "insert", table: "shop.orders", row: order });
    await tx.run({
      op: "insert_many",
      table: "shop.order_lines",
      rows: quote.lines.map((line) => ({
        id: quote.id + ":" + line.id,
        orderid: quote.id,
        productid: line.id,
        quantity: line.qty,
        unit_cents: line.cents,
      })),
    });
    // The outbox row. The order UUID is the idempotency key end to end.
    await tx.run({
      op: "insert",
      table: "shop.payment_requests",
      row: { id: quote.id, cents: total },
    });
    return receipt(order, quote, false);
  }

  const STOCK_AT = "shop.stock";
  // One request. The order insert comes first so that a repeated UUID answers
  // DUPLICATE_KEY before any guard can report GUARD_FAILED.
  async function placeAtomic(quote) {
    let total = 0;
    for (const line of quote.lines) total += line.qty * line.cents;
    valid(Number.isSafeInteger(total));
    const order = {
      id: quote.id,
      locationid: quote.location,
      cart: quote.cart,
      total_cents: total,
      placed: now(),
      customer: quote.customer,
    };
    try {
      await db.atomic([
        { op: "insert", table: "shop.orders", row: order },
        ...quote.lines.map((line) => ({
          op: "guard",
          table: "shop.products",
          id: line.id,
          equals: { price_cents: line.cents },
        })),
        ...quote.lines.map((line) => ({
          op: "decrement",
          table: STOCK_AT,
          by: { productid: line.id, locationid: quote.location },
          column: "available",
          amount: line.qty,
        })),
        {
          op: "insert_many",
          table: "shop.order_lines",
          rows: quote.lines.map((line) => ({
            id: quote.id + ":" + line.id,
            orderid: quote.id,
            productid: line.id,
            quantity: line.qty,
            unit_cents: line.cents,
          })),
        },
        // The outbox row. The order UUID is the idempotency key end to end.
        {
          op: "insert",
          table: "shop.payment_requests",
          row: { id: quote.id, cents: total },
        },
      ]);
      return receipt(order, quote, false);
    } catch (error) {
      if (error.code === "DUPLICATE_KEY") {
        const prior = await db.run({
          op: "get",
          table: "shop.orders",
          id: quote.id,
        });
        if (prior) return receipt(prior, quote, true);
      }
      if (error.code === "GUARD_FAILED") {
        const n = quote.lines.length;
        if (typeof error.missing === "boolean" && error.step >= 1 && error.step <= 2 * n) {
          if (error.step <= n)
            throw new Declined(error.missing ? "UNKNOWN_PRODUCT" : "PRICE_CHANGED");
          throw new Declined(error.missing ? "NOT_STOCKED_HERE" : "OUT_OF_STOCK");
        }
        throw await explain(quote);
      }
      throw error;
    }
  }
  // Older servers omit the failing step. These reads only choose the
  // message for the buyer. Nothing is ever written on the strength of them.
  async function explain(quote) {
    const products = await db.getMany(
      "shop.products",
      quote.lines.map((l) => l.id),
      ["id", "price_cents"],
    );
    for (const [i, line] of quote.lines.entries()) {
      if (!products[i]) return new Declined("UNKNOWN_PRODUCT");
      if (products[i].price_cents !== line.cents)
        return new Declined("PRICE_CHANGED");
    }
    for (const line of quote.lines) {
      const rows = await db.sql(STOCK_BY_PAIR, {
        p: line.id,
        l: quote.location,
      });
      if (rows.length !== 1) return new Declined("NOT_STOCKED_HERE");
      if (!(rows[0].available >= line.qty)) return new Declined("OUT_OF_STOCK");
    }
    // Everything looks fine now: the state moved between the batch and these
    // reads. Send the batch again, a bounded number of times.
    metrics.guardRaces++;
    const again = new Error("GUARD_RACE");
    again.code = "CONFLICT";
    return again;
  }
  const attemptOnce =
    mode === "transaction"
      ? (quote) => db.transaction((tx) => place(tx, quote))
      : placeAtomic;

  /**
   * Resolves to {status:"PLACED",...}, {status:"VERIFYING"} when the outcome
   * cannot be confirmed, or {status:"UNAVAILABLE"} when nothing was sent.
   * Rejects with Declined for a definite business refusal.
   */
  async function submit(input) {
    const quote = normalize(input);
    let conflicts = 0,
      uncertain = false,
      lastError;
    for (let unknown = 0; unknown <= unknownAttempts; ) {
      try {
        const result = await attemptOnce(quote);
        if (result.replay) metrics.replays++;
        else metrics.placed++;
        return result;
      } catch (error) {
        if (error instanceof Declined) {
          // After an UNKNOWN, a decline can still be a truthful answer: the
          // order row would have been found first had the commit landed.
          metrics.declined++;
          throw error;
        }
        lastError = error;
        if (error.code === "CONFLICT") {
          metrics.conflicts++;
          if (++conflicts > conflictAttempts) {
            metrics.conflictExhausted++;
            break;
          }
          await delay(Math.random() * Math.min(40, 2 ** conflicts));
          continue;
        }
        if (error.code === "UNKNOWN") {
          // The commit may have landed. Rerun the whole checkout with the same
          // UUID: the order is found first (DUPLICATE_KEY, or the lookup at the
          // top of the transaction) and the primary key forbids a second copy.
          metrics.unknown++;
          uncertain = true;
        } else if (
          !["CONNECT_FAILED", "DISCONNECTED", "POOL_TIMEOUT"].includes(
            error.code,
          )
        )
          throw error;
        unknown++;
        await delay(unknownBackoffMs * 2 ** (unknown - 1) * (0.5 + Math.random()));
      }
    }
    if (uncertain) {
      metrics.verifying++;
      return { status: "VERIFYING", id: quote.id };
    }
    metrics.unavailable++;
    return {
      status: "UNAVAILABLE",
      id: quote.id,
      reason: lastError?.code ?? "UNKNOWN",
    };
  }
  return { submit, stats: () => ({ ...metrics }) };
}

// Simulated payment provider. It is a separate loopback HTTP server that only
// PulseDB's webhook worker calls. Checkout code never talks to it.
//
// For each signed delivery it "charges" the order once and records the outcome
// through its own least-privilege database account. PulseDB delivers at least
// once, so every step here is idempotent on the order UUID.
import { createServer } from "node:http";
import { createHmac, timingSafeEqual } from "node:crypto";
import { once } from "node:events";

const MAX_BODY = 64 * 1024;
const MAX_SKEW_S = 300;

export async function startPaymentReceiver({ key, db, port = 0, log }) {
  if (typeof key !== "string" || Buffer.byteLength(key) < 32)
    throw Error("The signing key needs at least 32 bytes.");
  // Business effects, keyed by order UUID. A real provider keeps this durably.
  const charges = new Map();
  const seen = []; // every authenticated request, for the tests and ops page
  const counters = {
    requests: 0,
    rejectedSignature: 0,
    charged: 0,
    duplicates: 0,
    recorded: 0,
    failuresInjected: 0,
  };
  // Test hook: return "fail", "timeout", "reject", "lost-ack" or nothing.
  let behaviour = () => undefined;
  const hanging = new Set();

  function verify(headers, body) {
    const id = headers["idempotency-key"],
      stamp = headers["x-pulsedb-timestamp"],
      given = headers["x-pulsedb-signature"];
    if (
      typeof id !== "string" ||
      typeof given !== "string" ||
      !/^\d+$/.test(stamp ?? "") ||
      Math.abs(Date.now() / 1000 - Number(stamp)) > MAX_SKEW_S
    )
      return null;
    const expected = createHmac("sha256", key)
      .update("v1." + stamp + "." + id + ".")
      .update(body)
      .digest();
    const actual = Buffer.from(given, "hex");
    return actual.length === expected.length &&
      timingSafeEqual(actual, expected)
      ? id
      : null;
  }

  // Record the outcome. Safe to repeat: the order UUID is the primary key.
  async function record(orderId, cents, delivery) {
    const row = {
      id: orderId,
      status: "captured",
      cents,
      delivery,
      recorded: new Date().toISOString(),
    };
    const lookup = { op: "get", table: "shop.payments", id: orderId };
    if (await db.run(lookup)) return false;
    try {
      await db.run({ op: "insert", table: "shop.payments", row });
      return true;
    } catch (error) {
      // A concurrent duplicate or a lost reply: the row decides.
      if (await db.run(lookup).catch(() => null)) return false;
      throw error;
    }
  }

  const server = createServer(async (req, res) => {
    try {
      if (req.method !== "POST" || req.url !== "/events")
        return res.writeHead(404).end();
      const chunks = [];
      let size = 0;
      for await (const chunk of req) {
        if ((size += chunk.length) > MAX_BODY) return res.writeHead(413).end();
        chunks.push(chunk);
      }
      const body = Buffer.concat(chunks);
      counters.requests++;
      const delivery = verify(req.headers, body);
      if (!delivery) {
        counters.rejectedSignature++;
        return res.writeHead(401).end();
      }
      const { orderId, cents } = JSON.parse(body.toString("utf8"));
      if (typeof orderId !== "string" || !Number.isSafeInteger(cents))
        return res.writeHead(422).end();
      const attempt = Number(req.headers["x-pulsedb-delivery-attempt"]);
      const event = { orderId, delivery, attempt, at: Date.now() };
      seen.push(event);
      const mode = behaviour(event);
      event.mode = mode ?? "ok";
      if (mode) counters.failuresInjected++;
      if (mode === "fail") return res.writeHead(503).end();
      if (mode === "reject") return res.writeHead(422).end();
      if (mode === "timeout") {
        // Hold the socket past PulseDB's attempt timeout.
        hanging.add(res);
        res.on("close", () => hanging.delete(res));
        return;
      }
      // Charge exactly once per order, whatever the delivery ID says.
      if (charges.has(orderId)) counters.duplicates++;
      else {
        charges.set(orderId, { cents, delivery, at: Date.now() });
        counters.charged++;
      }
      // A failed write makes PulseDB retry, and the retry lands here again.
      if (await record(orderId, charges.get(orderId).cents, delivery))
        counters.recorded++;
      // "lost-ack": the work is done but the sender never learns about it.
      if (mode === "lost-ack") return res.writeHead(503).end();
      res.writeHead(204).end();
    } catch (error) {
      log?.("payment receiver: " + (error.code ?? error.message));
      if (!res.headersSent) res.writeHead(503).end();
    }
  });
  server.listen(port, "127.0.0.1");
  await once(server, "listening");
  return {
    port: server.address().port,
    address: "127.0.0.1:" + server.address().port,
    charges,
    seen,
    stats: () => ({ ...counters, orders: charges.size }),
    setBehaviour(fn) {
      behaviour = fn ?? (() => undefined);
    },
    async close() {
      for (const res of hanging) res.destroy();
      server.closeAllConnections();
      const ended = once(server, "close");
      server.close();
      await ended;
    },
  };
}

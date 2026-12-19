const $ = (id) => document.getElementById(id);
const cell = (tag, text) =>
  Object.assign(document.createElement(tag), { textContent: text });

// Flatten nested status objects into "a.b.c" rows.
function flatten(value, prefix = "", out = []) {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    for (const [k, v] of Object.entries(value))
      flatten(v, prefix ? prefix + "." + k : k, out);
  } else out.push([prefix, Array.isArray(value) ? JSON.stringify(value) : String(value)]);
  return out;
}
function keyValues(target, value, empty = "Not enabled for this run.") {
  const table = document.createElement("table");
  table.className = "kv";
  if (value == null) return target.replaceChildren(cell("p", empty));
  for (const [k, v] of flatten(value)) {
    const row = table.insertRow();
    row.append(cell("td", k), cell("td", v));
  }
  target.replaceChildren(table);
}
function rows(target, headers, list, empty) {
  if (!list?.length) return target.replaceChildren(cell("p", empty));
  const table = document.createElement("table");
  table.createTHead().insertRow().append(...headers.map((h) => cell("th", h)));
  const body = table.createTBody();
  for (const item of list) body.insertRow().append(...item.map((v) => cell("td", String(v ?? ""))));
  target.replaceChildren(table);
}

async function refresh() {
  try {
    const response = await fetch("/api/ops");
    if (!response.ok) throw Error("HTTP " + response.status);
    const s = await response.json();
    $("error").hidden = true;
    $("stamp").textContent = new Date(s.at).toLocaleTimeString();
    const w = s.webhooks;
    const box = $("webhooks");
    if (w.error) keyValues(box, w);
    else {
      const summary = document.createElement("div");
      keyValues(summary, { pending: w.pending, deadLetters: w.deadLetters, records: w.records, oldestMs: w.oldestMs, ...(w.counts ? { counts: w.counts } : {}) });
      const list = document.createElement("div");
      if (w.recent)
        rows(
          list,
          ["Delivery", "Status", "Attempts", "HTTP", "Replays"],
          w.recent.slice().reverse().map((r) => [r.id, r.status, r.attempts, r.code, r.replays]),
          "No deliveries yet. Place an order.",
        );
      else list.append(cell("p", "Per-delivery detail needs an administrator session. Start with SHOP_OPS_DETAIL=1."));
      box.replaceChildren(summary, list);
    }
    rows(
      $("orders"),
      ["Order", "Placed", "Customer", "Total"],
      s.recentOrders.map((o) => [o.id, new Date(o.placed).toLocaleTimeString(), o.customer, "€" + (o.totalCents / 100).toFixed(2)]),
      "No orders seen on the change feed yet.",
    );
    keyValues($("feed"), s.changeFeed);
    keyValues($("audit"), s.auditExport, "Audit export is off. Start with SHOP_AUDIT_EXPORT=1.");
    keyValues($("automatic"), s.automatic, "Automatic maintenance is off. Start with SHOP_MAINTENANCE=1.");
    keyValues($("site"), { receiver: s.paymentReceiver, site: s.site, writes: s.writes, pools: s.pools });
  } catch (error) {
    $("error").hidden = false;
    $("error").textContent = "Status unavailable: " + error.message;
  }
}
await refresh();
setInterval(refresh, 2000);

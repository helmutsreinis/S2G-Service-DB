// Storefront client. It talks only to this site's JSON routes.
const $ = (id) => document.getElementById(id);
const money = (cents) => "€" + (cents / 100).toFixed(2);
const el = (tag, props = {}, ...children) => {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
};

const state = {
  catalogue: null,
  category: "",
  q: "",
  location: Number(localStorage.getItem("shop.location")) || 1,
  cart: JSON.parse(localStorage.getItem("shop.cart") || "{}"),
  // The order being submitted. It keeps its UUID until a definite answer.
  pending: JSON.parse(localStorage.getItem("shop.pending") || "null"),
};
const save = () => {
  localStorage.setItem("shop.cart", JSON.stringify(state.cart));
  localStorage.setItem("shop.location", String(state.location));
  if (state.pending)
    localStorage.setItem("shop.pending", JSON.stringify(state.pending));
  else localStorage.removeItem("shop.pending");
};

function notice(node, text, kind = "info") {
  node.hidden = !text;
  node.textContent = text || "";
  node.dataset.kind = kind;
}

async function loadCatalogue() {
  const params = new URLSearchParams();
  if (state.q) params.set("q", state.q);
  if (state.category) params.set("category", state.category);
  try {
    const response = await fetch("/api/catalogue?" + params);
    if (!response.ok) throw Error();
    state.catalogue = await response.json();
    notice(
      $("notice"),
      state.catalogue.stale
        ? "Showing the last known stock levels. Live data is reconnecting."
        : "",
      "warn",
    );
  } catch {
    notice($("notice"), "The catalogue is unavailable right now.", "error");
  }
  render();
}

function render() {
  const data = state.catalogue;
  if (!data) return;
  const select = $("location");
  if (!select.options.length) {
    for (const l of data.locations)
      select.append(el("option", { value: l.id, textContent: `${l.name}, ${l.city}` }));
    select.value = String(state.location);
  }
  const chips = $("categories");
  chips.replaceChildren(
    ...["", ...data.categories].map((name) =>
      el("button", {
        type: "button",
        className: "chip" + (state.category === name ? " on" : ""),
        textContent: name || "All",
        onclick: () => {
          state.category = name;
          loadCatalogue();
        },
      }),
    ),
  );
  const grid = $("grid");
  grid.replaceChildren(
    ...data.products.map((p) => {
      const units = p.stock[state.location] ?? 0;
      const inCart = state.cart[p.id]?.qty ?? 0;
      return el(
        "article",
        { className: "card" },
        el("p", { className: "muted", textContent: `${p.category} · ${p.sku}` }),
        el("h3", { textContent: p.name }),
        el("p", { className: "desc", textContent: p.description }),
        el(
          "div",
          { className: "row" },
          el("strong", { textContent: money(p.priceCents) }),
          el("span", {
            className: "stock" + (units === 0 ? " out" : units < 5 ? " low" : ""),
            textContent: units === 0 ? "Sold out here" : `${units} in stock`,
          }),
        ),
        el("button", {
          type: "button",
          className: "primary",
          disabled: units === 0 || inCart >= units,
          textContent: inCart ? `In cart (${inCart}) · add` : "Add to cart",
          onclick: () => add(p),
        }),
      );
    }),
  );
  if (!data.products.length)
    grid.append(el("p", { className: "muted", textContent: "No products match." }));
  renderCart();
}

function add(p) {
  const line = (state.cart[p.id] ??= { id: p.id, name: p.name, qty: 0, cents: p.priceCents });
  line.qty++;
  line.cents = p.priceCents;
  save();
  render();
}

function renderCart() {
  const lines = Object.values(state.cart);
  $("cart-count").textContent = lines.reduce((n, l) => n + l.qty, 0);
  const loc = state.catalogue?.locations.find((l) => l.id === state.location);
  $("cart-location").textContent = loc ? `${loc.name}, ${loc.city}` : "";
  $("cart-lines").replaceChildren(
    ...lines.map((l) =>
      el(
        "li",
        {},
        el("span", { textContent: `${l.qty} × ${l.name}` }),
        el("span", { textContent: money(l.qty * l.cents) }),
        el("button", {
          type: "button",
          className: "link",
          textContent: "remove",
          onclick: () => {
            delete state.cart[l.id];
            save();
            render();
          },
        }),
      ),
    ),
  );
  $("cart-total").textContent = money(lines.reduce((n, l) => n + l.qty * l.cents, 0));
  $("place").disabled = !lines.length && !state.pending;
  $("place").textContent = state.pending ? "Check this order again" : "Place order";
}

const messages = {
  OUT_OF_STOCK: "Sorry, something in your cart just sold out at this location.",
  PRICE_CHANGED: "A price changed. Review your cart and try again.",
  NOT_STOCKED_HERE: "An item is not stocked at this pickup location.",
  UNKNOWN_PRODUCT: "An item is no longer sold.",
  KEY_MISMATCH: "This order ID was already used for a different cart.",
  INVALID_CART: "The cart could not be read. Please rebuild it.",
};

async function place() {
  const status = $("cart-status");
  // A fresh UUID per order, reused for every retry of that same order.
  state.pending ??= {
    id: crypto.randomUUID(),
    location: state.location,
    customer: $("customer").value.trim() || "Guest",
    items: Object.values(state.cart).map(({ id, qty, cents }) => ({ id, qty, cents })),
  };
  save();
  $("place").disabled = true;
  notice(status, "Placing your order…");
  let response, body;
  try {
    response = await fetch("/api/checkout", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(state.pending),
    });
    body = await response.json();
  } catch {
    response = null;
  }
  if (response?.status === 200) {
    const id = state.pending.id;
    state.pending = null;
    state.cart = {};
    save();
    notice(status, "");
    $("cart").hidden = true;
    location.hash = "#/order/" + id;
    loadCatalogue();
  } else if (response && [400, 409].includes(response.status)) {
    // A definite refusal: nothing was charged or reserved.
    state.pending = null;
    save();
    notice(status, messages[body.error] ?? "The order was declined.", "error");
    loadCatalogue();
  } else {
    // 202, 503 or a network error: the outcome is not known. Never say
    // "failed" here. Keep the same order ID so a retry cannot buy twice.
    notice(
      status,
      "Your order is being verified. Do not start a new one — press “Check this order again” in a moment.",
      "warn",
    );
  }
  renderCart();
}

async function showReceipt(id) {
  $("shop").hidden = true;
  $("receipt").hidden = false;
  const box = $("receipt-body");
  box.replaceChildren(el("p", { className: "muted", textContent: "Loading order…" }));
  let response, order;
  try {
    response = await fetch("/api/orders/" + encodeURIComponent(id));
    order = await response.json();
  } catch {
    response = null;
  }
  if (!response || response.status === 503)
    return box.replaceChildren(
      el("p", { className: "notice", textContent: "Order lookup is temporarily unavailable. Try again shortly." }),
    );
  if (response.status !== 200)
    return box.replaceChildren(
      el("p", { className: "notice", textContent: "No order with that ID was found." }),
    );
  const loc = state.catalogue?.locations.find((l) => l.id === order.location);
  box.replaceChildren(
    el("h2", { textContent: "Order confirmed" }),
    el("p", { className: "mono", textContent: order.id }),
    el("p", {
      className: "muted",
      textContent: `Placed ${new Date(order.placed).toLocaleString()} for ${order.customer} · pickup at ${loc ? loc.name + ", " + loc.city : "location " + order.location}`,
    }),
    el(
      "ul",
      { className: "lines" },
      ...order.lines.map((l) =>
        el(
          "li",
          {},
          el("span", { textContent: `${l.quantity} × ${l.name ?? "Item " + l.productId}` }),
          el("span", { textContent: money(l.quantity * l.unitCents) }),
        ),
      ),
    ),
    el("p", { className: "total" }, "Total ", el("strong", { textContent: money(order.totalCents) })),
    el("p", {
      className: "payment " + order.payment.status,
      textContent:
        order.payment.status === "captured"
          ? "Payment captured (simulated)."
          : "Payment is being processed (simulated)…",
    }),
  );
  if (order.payment.status !== "captured" && location.hash === "#/order/" + id)
    setTimeout(() => location.hash === "#/order/" + id && showReceipt(id), 1500);
}

function route() {
  const match = location.hash.match(/^#\/order\/([0-9a-f-]{36})$/);
  if (match) return showReceipt(match[1]);
  $("shop").hidden = false;
  $("receipt").hidden = true;
}

let typing;
$("q").addEventListener("input", (event) => {
  clearTimeout(typing);
  typing = setTimeout(() => {
    state.q = event.target.value.trim();
    loadCatalogue();
  }, 200);
});
$("filters").addEventListener("submit", (event) => event.preventDefault());
$("location").addEventListener("change", (event) => {
  state.location = Number(event.target.value);
  save();
  render();
});
$("cart-toggle").addEventListener("click", () => {
  $("cart").hidden = !$("cart").hidden;
});
$("place").addEventListener("click", place);
$("lookup").addEventListener("submit", (event) => {
  event.preventDefault();
  location.hash = "#/order/" + $("lookup-id").value.trim().toLowerCase();
});
addEventListener("hashchange", route);

await loadCatalogue();
route();
if (state.pending) {
  $("cart").hidden = false;
  notice($("cart-status"), "An earlier order is still being verified.", "warn");
}
setInterval(() => !$("shop").hidden && loadCatalogue(), 5000);

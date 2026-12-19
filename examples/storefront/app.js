"use strict";
const $ = (s) => document.querySelector(s);
const dlg = $("dialog");
const icons = {
  search: "M16 16l5 5M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0",
  saved:
    "M12 21C9 18 2 14 2 8A5.4 5.4 0 0 1 12 6 5.4 5.4 0 0 1 22 8c0 6-7 10-10 13Z",
  bag: "M4.5 7.5h15L21 21H3L4.5 7.5ZM8.5 10V6a3.5 3.5 0 0 1 7 0v4",
  pin: "M12 22S4.5 14 4.5 9A7.5 7.5 0 0 1 19.5 9C19.5 14 12 22 12 22ZM15 9a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
  down: "M6 9l6 6 6-6",
};
const icon = (name) =>
  `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${icons[name]}"/></svg>`;
for (const b of document.querySelectorAll(".tool"))
  b.innerHTML = icon(b.dataset.action);
const escapeText = (value) =>
  String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll('"', "&quot;")
    .replaceAll(">", "&gt;");
const euros = new Intl.NumberFormat("en-IE", {
  currency: "EUR",
  style: "currency",
  trailingZeroDisplay: "stripIfInteger",
});
const price = (cents) => euros.format(cents / 100);
const scenes = [
  ["Everyday\nobjects.", 3],
  ["A softer\nlight.", 6],
  ["A quiet\ncorner.", 17],
];
const order = [3, 2, 18, 12, 4, 7, 17, 6, 11, 8, 1, 14, 9, 10, 5, 15, 16, 13];
let checkout = false,
  submitting = false;
const state = { bag: {}, saved: {}, city: 1 };
let products = [],
  hubs = [],
  scene = 0,
  category = "",
  favorites = false,
  timer,
  loading = false;
const get = (id) => products.find((p) => p.id === id);
const inBag = () => products.filter((p) => state.bag[p.id]);
const locationName = () =>
  escapeText(hubs.find((h) => h.id === state.city)?.city);
const stock = (p) => p.stock[state.city] ?? 0;
const image = (p) => `<img alt="" src="/art/${encodeURIComponent(p.sku)}.svg">`;
const tool = (action) => $(`.tool[data-action="${action}"]`);

function restore() {
  try {
    const previous = JSON.parse(localStorage.getItem("forma"));
    if (checkout && previous?.pending?.id) state.pending = previous.pending;
    if (hubs.some((h) => h.id === previous?.city)) state.city = previous.city;
    for (const { id } of products) {
      if (previous?.saved?.[id] === true) state.saved[id] = true;
      const n = previous?.bag?.[id];
      if (Number.isInteger(n) && n > 0 && n <= 999) state.bag[id] = n;
    }
  } catch {
    /* Storage is optional. */
  }
}

function feature() {
  const [title, id] = scenes[scene];
  $("h1").textContent = title;
  $("#scene").src = `/art/room-${scene}.svg`;
  $("#page").textContent = `0${scene + 1}  /  03`;
  const item = get(id),
    b = $("#feature");
  b.hidden = !item;
  if (item) {
    b.dataset.id = id;
    b.innerHTML = `${escapeText(item.name)} <span aria-hidden="true">↗</span>`;
  }
}

function draw() {
  const count = inBag().reduce((n, p) => n + state.bag[p.id], 0);
  $("#location").disabled = tool("bag").disabled = false;
  $("#location").innerHTML = icon("pin") + locationName() + icon("down");
  tool("saved").setAttribute("aria-pressed", favorites);
  tool("bag").innerHTML = icon("bag") + (count ? `<sup>${count}</sup>` : "");
  tool("bag").setAttribute("aria-label", `Pickup list (${count})`);
  const filters = ["", ...new Set(products.map((p) => p.category))];
  $("#filters").innerHTML = filters
    .map(
      (c) =>
        `<button data-action="filter" data-category="${escapeText(c)}" aria-pressed="${category === c}">${escapeText(c || "All pieces")}</button>`,
    )
    .join("");
  grid();
}

function grid() {
  const term = $("#query").value.trim().toLowerCase();
  const result = products.filter(
    (p) =>
      (!favorites || state.saved[p.id]) &&
      (!category || category === p.category) &&
      `${p.name} ${p.category} ${p.sku}`.toLowerCase().includes(term),
  );
  const sort = $("#sort").value;
  if (sort === "name") result.sort((a, b) => a.name.localeCompare(b.name));
  if (["low", "high"].includes(sort))
    result.sort((a, b) => (a.cents - b.cents) * (sort === "low" ? 1 : -1));
  $("#heading").textContent = favorites ? "Saved pieces" : "The collection";
  $("#count").textContent = result.length;
  $("#grid").innerHTML =
    result
      .map(
        (p) => `<article>
    <button class="item" data-action="detail" data-id="${p.id}">
      <span class="photo">${image(p)}</span>
      <span class="row"><strong>${escapeText(p.name)}</strong>${price(p.cents)}</span>
      <small>${escapeText(p.category)} · ${stock(p) ? stock(p) + " in " + locationName() : "Out of stock"}</small>
    </button>
    <button class="heart" data-action="save" data-id="${p.id}" aria-pressed="${!!state.saved[p.id]}" aria-label="Save ${escapeText(p.name)}">${icon("saved")}</button>
  </article>`,
      )
      .join("") ||
    `<p class="empty">${favorites ? "No saved pieces here. Choose a heart to save a piece." : "No pieces match these filters."}
    <button data-action="reset">Show all pieces</button></p>`;
}

function panel(title, content) {
  dlg.innerHTML = `<div class="row"><h2 id="title">${title}</h2><button class="close" aria-label="Close" data-action="close">×</button></div>${content}`;
  if (!dlg.open) dlg.showModal();
  else $(".close").focus();
}

function places(action, p) {
  return hubs
    .map(
      ({
        id,
        city,
      }) => `<button class="place row" data-action="${action}" data-id="${id}" aria-pressed="${id === state.city}">
  <span>${id === state.city ? "✓ " : ""}${escapeText(city)}</span>
  <span>${p ? (p.stock[id] || 0) + " available" : action === "hub" ? (inBag().every((i) => state.bag[i.id] <= i.stock[id]) ? "All available" : "Limited stock") : ""}</span></button>`,
    )
    .join("");
}
function detail(p) {
  const maxed = stock(p) <= (state.bag[p.id] || 0);
  panel(
    escapeText(p.name),
    `<div class="photo">${image(p)}</div>
  <div class="row"><small>${escapeText(p.sku)} · ${escapeText(p.category)}</small><strong>${price(p.cents)}</strong></div>
  ${p.warranty ? `<small>${p.warranty}-month warranty</small>` : ""}
  <p>Ready for pickup in ${p.pickupDays} business ${p.pickupDays === 1 ? "day" : "days"} when in stock.</p>
  <h3>Choose pickup location</h3>${places("select", p)}
  <button class="primary" data-action="add" data-id="${p.id}" ${maxed ? "disabled" : ""}>${maxed ? "No more available here" : "Add to pickup list"}</button>`,
  );
  dlg.dataset.item = p.id;
}
function pendingOrder() {
  panel(
    "Demo order",
    submitting
      ? '<p role="status">Placing your order…</p>'
      : '<p role="status">We couldn’t confirm your order. Retry with the same order number to avoid a second purchase.</p><button class="primary" data-action="buy">Retry same order</button>',
  );
}

async function buy() {
  if (!checkout || submitting || loading) return;
  if (!state.pending) {
    state.pending = {
      id: crypto.randomUUID(),
      hub: state.city,
      items: inBag().map((p) => ({
        id: p.id,
        qty: state.bag[p.id],
        cents: p.cents,
      })),
    };
    try {
      localStorage.setItem("forma", JSON.stringify(state));
    } catch {
      delete state.pending;
      return bag(
        "Enable browser storage so we can recover interrupted orders.",
      );
    }
  }
  submitting = true;
  pendingOrder();
  let result;
  try {
    const response = await fetch("/checkout", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(state.pending),
      signal: AbortSignal.timeout(30000),
    });
    result = await response.json();
    if (response.ok) {
      if (result.id !== state.pending.id || !Number.isSafeInteger(result.cents))
        throw Error();
      state.bag = {};
    } else if (![409, 400].includes(response.status) || !result.error)
      throw Error();
    delete state.pending;
    try {
      localStorage.setItem("forma", JSON.stringify(state));
    } catch {
      /* Stored pending key still replays safely. */
    }
  } catch {
    submitting = false;
    return pendingOrder();
  }
  dlg.close();
  draw();
  await load();
  submitting = false;
  if (result.error)
    return bag(
      {
        OUT_OF_STOCK:
          "Stock changed. Review the quantities before trying again.",
        PRICE_CHANGED: "Prices changed. Review your updated total.",
        KEY_MISMATCH: "This number belongs to another order. Check your list.",
      }[result.error] || "Review your list.",
    );
  panel(
    "Demo order confirmed",
    `<p>Pickup in ${locationName()}</p><h3 class="row">Total <span>${price(result.cents)}</span></h3><p>Order <code>${escapeText(result.id)}</code></p><p>Demo stock updated. No money was taken.</p><button class="primary" data-action="browse">Continue browsing</button>`,
  );
}

function bag(message = "") {
  if (state.pending) return pendingOrder();
  const items = inBag();
  if (!items.length)
    return panel(
      "Pickup list",
      `<p>Your list is empty.</p><button class="primary" data-action="browse">Browse all pieces</button>`,
    );
  const total = items.reduce((sum, p) => sum + state.bag[p.id] * p.cents, 0);
  panel(
    "Pickup list",
    items
      .map((p) => {
        const n = state.bag[p.id],
          name = escapeText(p.name);
        return `<section class="line">${image(p)}
      <div><strong>${name}</strong><div class="qty">
      <button data-action="minus" data-id="${p.id}" aria-label="Decrease ${name}">−</button>
      <span>${n}</span>
      <button data-action="plus" data-id="${p.id}" aria-label="Increase ${name}" ${n >= stock(p) ? "disabled" : ""}>+</button>
      <button data-action="remove" data-id="${p.id}" aria-label="Remove ${name}">Remove</button></div>
      ${n > stock(p) ? `<small class="error">Only ${stock(p)} in ${locationName()}</small>` : ""}</div><span>${price(p.cents * n)}</span></section>`;
      })
      .join("") +
      `<h3 class="row">Total <span>${price(total)}</span></h3>
    <h3>Pickup in ${locationName()}</h3>${places("hub")}
    ${
      checkout
        ? `<p>Demo orders reduce sample stock. No money will be taken.</p>
    <button class="primary" data-action="buy" ${items.some((p) => state.bag[p.id] > stock(p) || state.bag[p.id] > 99) ? "disabled" : ""}>Place demo order</button>`
        : "<p>Planning only. This list doesn’t reserve stock.</p>"
    }
    <button data-action="refresh">Check availability</button>
    <p role="status">${escapeText(message)}</p>
    <button data-action="print">Print list</button>`,
  );
}
function notify(text) {
  clearTimeout(timer);
  $("#status").textContent = text;
  timer = setTimeout(() => ($("#status").textContent = ""), 4000);
}
async function load(initial = false) {
  if (loading) return;
  loading = true;
  const fromBag = dlg.open;
  if (fromBag) $('dialog [data-action="refresh"]').textContent = "Checking…";
  try {
    const response = await fetch("/catalogue");
    if (!response.ok) throw Error();
    ({ products, hubs, checkout } = await response.json());
    products.sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
    if (initial || $("#count").textContent === "") restore();
    if (!hubs.some((h) => h.id === state.city)) state.city = hubs[0].id;
    feature();
    draw();
    if (fromBag && dlg.open && $('[data-action="print"]'))
      bag("Stock updated from PulseDB.");
    else if (!initial) notify("Stock updated from PulseDB.");
  } catch {
    if (!products.length)
      $("#grid").innerHTML =
        `<p class="empty">Catalogue unavailable. <button data-action="refresh">Try again</button></p>`;
    else if (fromBag && dlg.open && $('[data-action="print"]'))
      bag("Couldn’t refresh. Showing previous quantities.");
    else notify("Couldn’t refresh. Showing previous quantities.");
  } finally {
    loading = false;
  }
}

function reset() {
  favorites = false;
  category = "";
  $("#query").value = "";
}
$("#query").oninput = grid;
$("#sort").onchange = grid;
$("#shop").onclick = () => {
  reset();
  if (hubs.length) draw();
};
dlg.onclick = (e) => {
  if (e.target !== dlg) return;
  const r = dlg.getBoundingClientRect();
  if (
    e.clientX < r.left ||
    e.clientX > r.right ||
    e.clientY < r.top ||
    e.clientY > r.bottom
  )
    dlg.close();
};
document.addEventListener("click", (event) => {
  const b = event.target.closest("[data-action]");
  if (!b) return;
  const { action, id } = b.dataset;
  const item = get(Number(id));
  let restoreFocus = null;
  if (
    (state.pending || submitting) &&
    ["city", "hub", "select", "plus", "minus", "remove", "add"].includes(action)
  )
    return pendingOrder();
  switch (action) {
    case "buy":
      return buy();
    case "prev":
    case "next":
      scene = (scene + (action === "next" ? 1 : 2)) % 3;
      return feature();
    case "about":
      return panel(
        "Our story",
        `<p>Forma is a fictional Baltic homeware shop. Explore our collection, save your favorite pieces and plan pickup in Rīga, Tallinn or Vilnius.</p><p>This local example reads prices and stock from PulseDB. Your list stays in this browser until you submit a demo order. No real payments or reservations are made.</p><button class="primary" data-action="browse">Explore the collection</button>`,
      );
    case "close":
      return dlg.close();
    case "refresh":
      return load();
    case "print":
      return window.print();
    case "bag":
      return bag();
    case "location":
      return panel("Pickup location", places("city"));
    case "detail":
      return detail(item);
    case "select":
    case "city":
    case "hub":
      state.city = Number(id);
      if (action === "city") dlg.close();
      if (action === "select") {
        detail(get(Number(dlg.dataset.item)));
        restoreFocus = ".place[aria-pressed=true]";
      }
      if (action === "hub") bag();
      break;
    case "add":
    case "plus":
      state.bag[id] = (state.bag[id] || 0) + 1;
      bag();
      if (action === "plus" && state.bag[id] < stock(item))
        restoreFocus = `[data-action="plus"][data-id="${id}"]`;
      break;
    case "minus":
    case "remove":
      if (action === "remove" || --state.bag[id] === 0) delete state.bag[id];
      bag();
      if (state.bag[id])
        restoreFocus = `[data-action="minus"][data-id="${id}"]`;
      break;
    case "save":
      state.saved[id] = !state.saved[id];
      restoreFocus = `.heart[data-id="${id}"]`;
      break;
    case "filter":
      category = b.dataset.category;
      restoreFocus = `#filters [aria-pressed=true]`;
      break;
    case "search":
      $("#search").hidden = !$("#search").hidden;

      tool("search").setAttribute("aria-expanded", !$("#search").hidden);
      $("#query").value = "";
      if (!$("#search").hidden) {
        $("#collection").scrollIntoView();
        $("#query").focus({ preventScroll: true });
      } else tool("search").focus();
      break;
    case "saved":
      favorites = !favorites;
      category = "";
      $("#query").value = "";
      $("#collection").scrollIntoView();
      break;
    case "reset":
    case "browse":
      reset();
      dlg.close();
      $("#collection").scrollIntoView();
      break;
  }
  if (hubs.length) draw();
  if (restoreFocus)
    ($(restoreFocus) || $("#filters button"))?.focus({ preventScroll: true });
  try {
    localStorage.setItem("forma", JSON.stringify(state));
  } catch {
    /* In-memory only. */
  }
});
feature();
load(true);

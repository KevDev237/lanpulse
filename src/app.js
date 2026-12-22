"use strict";

// ---------------------------------------------------------------------------
// Accès au backend Tauri (ou données de démonstration dans un navigateur)
// ---------------------------------------------------------------------------
const TAURI = window.__TAURI__;
const invoke = TAURI ? TAURI.core.invoke : (cmd, args) => Demo.invoke(cmd, args);
const listen = TAURI ? TAURI.event.listen : (ev, cb) => Demo.listen(ev, cb);

// ---------------------------------------------------------------------------
// Utilitaires
// ---------------------------------------------------------------------------
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

function fmtBytes(n) {
  const u = ["o", "Ko", "Mo", "Go", "To"];
  let i = 0, v = Number(n) || 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (i === 0 ? v.toFixed(0) : v < 10 ? v.toFixed(2) : v < 100 ? v.toFixed(1) : v.toFixed(0)) + " " + u[i];
}
const fmtRate = (n) => fmtBytes(n) + "/s";

function fmtAgo(ts) {
  const d = Math.max(0, Date.now() / 1000 - ts);
  if (d < 20) return "à l'instant";
  if (d < 3600) return `il y a ${Math.round(d / 60)} min`;
  if (d < 86400) return `il y a ${Math.round(d / 3600)} h`;
  return new Date(ts * 1000).toLocaleDateString("fr-FR", { day: "numeric", month: "short" });
}
function fmtTime(ts) {
  return new Date(ts * 1000).toLocaleString("fr-FR", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}
function toast(msg) {
  const t = $("#toast");
  t.textContent = msg;
  t.classList.remove("hidden");
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.add("hidden"), 2600);
}
async function call(cmd, args) {
  try { return await invoke(cmd, args); }
  catch (e) { toast(String(e)); throw e; }
}
const osShort = (os) => ({ Windows: "WIN", macOS: "MAC", Linux: "LNX" }[os] || "?");
const PERIOD_LABEL = { session: "Dernière connexion", day: "Aujourd'hui", week: "Cette semaine", month: "Ce mois" };

function cssVar(name) { return getComputedStyle(document.documentElement).getPropertyValue(name).trim(); }

// ---------------------------------------------------------------------------
// État de l'interface
// ---------------------------------------------------------------------------
const ui = {
  view: "live",
  snap: null,
  appsPeriod: "day",
  appsScope: "current",
  peersPeriod: "session",
  personsPeriod: "day",
  selectedNet: null,
  networks: [],
  processScope: "active",
  processPeriod: "day",
  processSearch: "",
  openApps: new Set(),
  processRows: [],
  processSort: null,
  localNoticeKey: "",
  editingLimit: null,
};

const BYTE_UNITS = [1073741824, 1048576, 1024, 1];

// ---------------------------------------------------------------------------
// Graphiques (canvas)
// ---------------------------------------------------------------------------
function prepCanvas(c) {
  const dpr = window.devicePixelRatio || 1;
  const w = c.clientWidth, h = c.clientHeight;
  if (c.width !== w * dpr || c.height !== h * dpr) { c.width = w * dpr; c.height = h * dpr; }
  const ctx = c.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  return { ctx, w, h };
}
function niceMax(v) {
  if (v <= 0) return 1024;
  const p = Math.pow(1024, Math.floor(Math.log(v) / Math.log(1024)));
  const n = v / p;
  const step = n <= 1 ? 1 : n <= 2 ? 2 : n <= 5 ? 5 : n <= 10 ? 10 : n <= 20 ? 20 : n <= 50 ? 50 : n <= 100 ? 100 : n <= 200 ? 200 : n <= 500 ? 500 : 1024;
  return step * p;
}
function axes(ctx, w, h, pad, max, fmt) {
  ctx.font = "11px system-ui, sans-serif";
  ctx.fillStyle = cssVar("--muted");
  ctx.strokeStyle = cssVar("--line");
  ctx.lineWidth = 1;
  ctx.textAlign = "right";
  ctx.textBaseline = "middle";
  for (let i = 0; i <= 4; i++) {
    const y = pad.t + (h - pad.t - pad.b) * (1 - i / 4);
    ctx.beginPath(); ctx.moveTo(pad.l, Math.round(y) + .5); ctx.lineTo(w - pad.r, Math.round(y) + .5); ctx.stroke();
    ctx.fillText(fmt(max * i / 4), pad.l - 8, y);
  }
}
function drawLive(history) {
  const c = $("#live-chart");
  if (!c.clientWidth) return;
  const { ctx, w, h } = prepCanvas(c);
  const pad = { l: 70, r: 10, t: 10, b: 22 };
  const pts = history.slice(-300);
  const max = niceMax(Math.max(1, ...pts.map((p) => Math.max(p[1], p[2]))));
  axes(ctx, w, h, pad, max, fmtRate);
  const n = 300, iw = w - pad.l - pad.r, ih = h - pad.t - pad.b;
  const X = (i) => pad.l + iw * (i + (n - pts.length)) / (n - 1);
  const Y = (v) => pad.t + ih * (1 - v / max);
  ctx.fillStyle = cssVar("--muted"); ctx.textAlign = "center"; ctx.textBaseline = "top";
  ["-5 min", "-4 min", "-3 min", "-2 min", "-1 min", "maintenant"].forEach((t, i) => {
    ctx.textAlign = i === 0 ? "left" : i === 5 ? "right" : "center";
    ctx.fillText(t, pad.l + iw * i / 5, h - pad.b + 6);
  });
  for (const [idx, color] of [[1, cssVar("--rx")], [2, cssVar("--tx")]]) {
    if (!pts.length) break;
    ctx.beginPath();
    pts.forEach((p, i) => (i ? ctx.lineTo(X(i), Y(p[idx])) : ctx.moveTo(X(i), Y(p[idx]))));
    ctx.strokeStyle = color; ctx.lineWidth = 2; ctx.lineJoin = "round"; ctx.stroke();
    ctx.lineTo(X(pts.length - 1), Y(0)); ctx.lineTo(X(0), Y(0)); ctx.closePath();
    ctx.globalAlpha = .10; ctx.fillStyle = color; ctx.fill(); ctx.globalAlpha = 1;
  }
}
function drawHistory(rows, days = 14) {
  const c = $("#hist-chart");
  if (!c.clientWidth) return;
  const { ctx, w, h } = prepCanvas(c);
  const pad = { l: 64, r: 8, t: 10, b: 24 };
  const byDay = Object.fromEntries(rows.map((r) => [r.day, r]));
  const list = [];
  for (let i = days - 1; i >= 0; i--) {
    const d = new Date(); d.setDate(d.getDate() - i);
    const key = d.toLocaleDateString("sv-SE");
    list.push({ key, label: d.toLocaleDateString("fr-FR", { day: "numeric" }), ...(byDay[key] || { rx: 0, tx: 0 }) });
  }
  const max = niceMax(Math.max(1, ...list.map((r) => Math.max(r.rx, r.tx))));
  axes(ctx, w, h, pad, max, fmtBytes);
  const iw = w - pad.l - pad.r, ih = h - pad.t - pad.b, gw = iw / days, bw = Math.max(3, Math.min(14, gw * .32));
  ctx.textAlign = "center"; ctx.textBaseline = "top"; ctx.fillStyle = cssVar("--muted");
  list.forEach((r, i) => {
    const cx = pad.l + gw * i + gw / 2;
    for (const [v, off, col] of [[r.rx, -bw - 1, cssVar("--rx")], [r.tx, 1, cssVar("--tx")]]) {
      const bh = ih * v / max;
      ctx.fillStyle = col;
      ctx.beginPath(); ctx.roundRect(cx + off, pad.t + ih - bh, bw, bh, [3, 3, 0, 0]); ctx.fill();
    }
    ctx.fillStyle = cssVar("--muted");
    ctx.fillText(r.label, cx, h - pad.b + 6);
  });
}

// ---------------------------------------------------------------------------
// Rendu : lignes avec barres
// ---------------------------------------------------------------------------
function barRows(el, items, { rate = false, emptyMsg = "Aucune donnée" } = {}) {
  if (!items.length) { el.innerHTML = `<div class="empty">${esc(emptyMsg)}</div>`; return; }
  const max = Math.max(...items.map((i) => i.rx + i.tx), 1);
  const f = rate ? fmtRate : fmtBytes;
  el.innerHTML = items.map((i) => {
    const r = (i.rx / max) * 100, t = (i.tx / max) * 100;
    return `<div class="row"><span class="name" title="${esc(i.name ?? i.app)}">${esc(i.name ?? i.app)}</span>
      <div class="bar"><i class="r" style="width:${r}%"></i><i class="t" style="width:${t}%"></i></div>
      <span class="num">↓ ${f(i.rx)} · ↑ ${f(i.tx)}</span></div>`;
  }).join("");
}

function totalCard(label, b, extra = "") {
  return `<div class="total"><div class="lbl">${esc(label)}</div>
    <div class="val">${fmtBytes(b.rx + b.tx)}</div>
    <div class="split"><span class="r">↓ ${fmtBytes(b.rx)}</span><span class="t">↑ ${fmtBytes(b.tx)}</span></div>${extra}</div>`;
}

// ---------------------------------------------------------------------------
// Vue temps réel
// ---------------------------------------------------------------------------
function renderLive(s) {
  ui.snap = s;
  const n = s.network;
  $("#net-name").textContent = n ? n.name : "Aucun réseau";
  $("#net-kind").textContent = n ? (n.kind === "wifi" ? "Wi-Fi" : n.kind === "ethernet" ? "Filaire" : "Réseau") : "Hors ligne";
  $("#net-meta").textContent = n ? [n.interface, n.local_ipv4 && "IP " + n.local_ipv4, n.gateway_ip && "passerelle " + n.gateway_ip].filter(Boolean).join(" · ") : "";
  $("#rate-rx").textContent = fmtRate(s.rate_rx);
  $("#rate-tx").textContent = fmtRate(s.rate_tx);

  $("#foot-dot").classList.toggle("on", !!n);
  $("#foot-net").textContent = n ? n.name : "Hors ligne";
  $("#foot-device").textContent = `${s.device_name} · ${s.os}`;
  renderSharing(s.sharing_enabled, s.sharing_active);
  renderLocalNotice(s.local_notices || []);
  const excluded = s.excluded_apps || [];
  const note = $("#excluded-note");
  note.classList.toggle("hidden", !excluded.length);
  note.innerHTML = excluded.length
    ? `Hors totaux : ${excluded.map(esc).join(", ")}. Leur trafic reste visible dans <a data-go="processes">Processus</a>.`
    : "";
  const np = $("#nav-peers");
  np.textContent = s.peers_online;
  np.classList.toggle("hidden", !s.peers_online);

  const banner = $("#capture-banner");
  if (s.capture.active) banner.classList.add("hidden");
  else {
    banner.classList.remove("hidden");
    banner.innerHTML = `Vue par application indisponible : ${esc(s.capture.message || "mesure inactive")} <a data-install-agent>Activer le service</a>`;
  }

  if (ui.view === "live") {
    const t = s.totals;
    const since = t.session.since ? `<div class="muted small" style="margin-top:6px">depuis ${fmtTime(t.session.since)}</div>` : "";
    const net = ui.networks.find((x) => n && x.id === n.id);
    const q = (used, mb) => {
      if (!mb) return "";
      const pct = Math.min(100, (used / (mb * 1048576)) * 100);
      return `<div class="quota-bar ${pct >= 90 ? "hot" : ""}"><i style="width:${pct}%"></i></div><div class="muted small">${pct.toFixed(0)} % du quota (${mb} Mo)</div>`;
    };
    $("#totals").innerHTML =
      totalCard("Connexion en cours", t.session, since) +
      totalCard("Aujourd'hui", t.day, q(t.day.rx + t.day.tx, net?.daily_quota_mb)) +
      totalCard("Cette semaine", t.week) +
      totalCard("Ce mois", t.month, q(t.month.rx + t.month.tx, net?.monthly_quota_mb));
    drawLive(s.history);
    barRows($("#live-apps"), s.apps.slice(0, 10), { rate: true, emptyMsg: s.capture.active ? "Pas de trafic en ce moment" : "Capture inactive" });
    barRows($("#live-protos"), s.protocols, { rate: true, emptyMsg: s.capture.active ? "Pas de trafic en ce moment" : "Capture inactive" });
  }
}

// ---------------------------------------------------------------------------
// Transferts sur le réseau local
// ---------------------------------------------------------------------------
const localPercent = (n) => Math.round((n.local_bytes / Math.max(1, n.total_bytes)) * 100);
const localSummary = (n) => `${fmtBytes(n.local_bytes)} échangés aujourd'hui avec des appareils du réseau local, soit ${localPercent(n)} % de son trafic`;

/**
 * FR — Affiche l'alerte pour la première application signalée. La structure n'est refaite
 *      que si la liste change, pour ne pas voler le focus des boutons à chaque seconde.
 * EN — Shows the notice for the first reported application. The structure is rebuilt only
 *      when the list changes, so the buttons keep their focus every second.
 */
function renderLocalNotice(notices) {
  const box = $("#local-notice");
  const key = notices.map((n) => n.app).join("\u0000");
  if (!notices.length) {
    box.classList.add("hidden");
    ui.localNoticeKey = "";
    return;
  }
  const first = notices[0];
  if (key !== ui.localNoticeKey) {
    ui.localNoticeKey = key;
    const others = notices.length > 1 ? ` Également concerné${notices.length > 2 ? "s" : ""} : ${notices.slice(1).map((n) => esc(n.app)).join(", ")}.` : "";
    box.innerHTML = `<h2>« ${esc(first.app)} » transfère surtout sur le réseau local</h2>
      <p><span data-local-summary>${esc(localSummary(first))}</span>. Ces transferts ne passent pas par Internet : les compter fausse la consommation, les quotas et ce que voient les autres machines.${others}</p>
      <div class="notice-actions">
        <button class="primary" data-accounting="EXCLUDED" data-app="${esc(first.app)}">Exclure des totaux</button>
        <button class="ghost" data-accounting="COUNTED" data-app="${esc(first.app)}">Continuer à compter</button>
        <span class="muted">Exclue, l'application reste analysée dans Applications et Processus, sans entrer dans les totaux</span>
      </div>`;
  } else {
    $("[data-local-summary]", box).textContent = localSummary(first);
  }
  box.classList.remove("hidden");
}

/**
 * FR — Exclut une application des totaux ou la compte à nouveau.
 * EN — Excludes an application from the totals or counts it again.
 */
async function setAccounting(app, mode) {
  await call("set_app_accounting", { app, mode });
  if (ui.snap) {
    ui.snap.local_notices = (ui.snap.local_notices || []).filter((n) => n.app !== app);
    const excluded = new Set(ui.snap.excluded_apps || []);
    if (mode === "EXCLUDED") excluded.add(app); else excluded.delete(app);
    ui.snap.excluded_apps = [...excluded].sort();
    renderLive(ui.snap);
  }
  toast(mode === "EXCLUDED" ? `${app} est exclu des totaux à partir de maintenant` : `${app} est de nouveau compté dans les totaux`);
  if (ui.view === "processes") renderProcessTable();
}

// ---------------------------------------------------------------------------
// Partage sur le réseau
// ---------------------------------------------------------------------------
/**
 * FR — Met l'interrupteur et les messages en accord avec le réglage de partage.
 * EN — Aligns the switch and the messages with the sharing setting.
 */
function renderSharing(enabled, active = ui.snap?.sharing_active) {
  const toggle = $("#sharing-switch");
  if (toggle.disabled) return;
  toggle.setAttribute("aria-checked", String(enabled));
  $("#sharing-state").textContent = !enabled ? "Cette machine est masquée" : active ? "Les autres machines vous voient" : "En attente d'une autre machine";
  $("#sharing-banner").classList.toggle("hidden", enabled);
}

async function setSharing(enabled) {
  const toggle = $("#sharing-switch");
  toggle.disabled = true;
  try {
    await call("set_sharing", { enabled });
    toggle.disabled = false;
    if (ui.snap) ui.snap.sharing_enabled = enabled;
    renderSharing(enabled);
    toast(enabled ? "Partage réactivé" : "Partage arrêté : les autres machines vous ont retiré de leur liste");
  } finally {
    toggle.disabled = false;
  }
}

// ---------------------------------------------------------------------------
// Vue applications
// ---------------------------------------------------------------------------
async function renderApps() {
  const net = ui.appsScope === "current" ? ui.snap?.network?.id ?? null : null;
  const [rows, daily] = await Promise.all([
    call("get_app_usage", { networkId: net, period: ui.appsPeriod }),
    call("get_app_history", { networkId: net, days: 14 }),
  ]);
  const emptyMessage = "Aucune consommation enregistrée sur cette période";
  barRows($("#apps-table"), rows, { emptyMsg: emptyMessage });
  donutChart($("#apps-donut"), rows.map((r) => ({ label: r.app, value: r.rx + r.tx })), { scope: "apps", emptyMessage, centerLabel: PERIOD_LABEL[ui.appsPeriod].toLowerCase() });
  stackedDailyChart($("#apps-daily"), daily, 14, { scope: "apps", emptyMessage: "Pas encore d'historique par application" });
}

// ---------------------------------------------------------------------------
// Vue processus
// ---------------------------------------------------------------------------
/**
 * FR — Regroupe les processus par application, les plus consommatrices en tête.
 * EN — Groups processes by application, heaviest consumers first.
 */
function groupProcesses(rows) {
  const groups = new Map();
  rows.forEach((row) => {
    const group = groups.get(row.app) || { app: row.app, name: row.app, rows: [], rate_rx: 0, rate_tx: 0, rx: 0, tx: 0, local: 0 };
    group.rows.push(row);
    group.rate_rx += row.rate_rx;
    group.rate_tx += row.rate_tx;
    group.rx += row.rx;
    group.tx += row.tx;
    group.local += localBytes(row);
    groups.set(row.app, group);
  });
  const compare = processComparator(ui.processSort);
  groups.forEach((group) => group.rows.sort(compare));
  return [...groups.values()].sort(compare);
}

const localBytes = (p) => (p.local_rx || 0) + (p.local_tx || 0);

/** FR — Colonnes triables de la table des processus. EN — Sortable columns of the process table. */
const PROCESS_COLUMNS = [
  { key: "name", label: "Application et processus", value: (x) => x.name ?? x.app },
  { key: "rate_rx", label: "Réception", value: (x) => x.rate_rx },
  { key: "rate_tx", label: "Envoi", value: (x) => x.rate_tx },
  { key: "rx", label: "Reçu", value: (x) => x.rx },
  { key: "tx", label: "Envoyé", value: (x) => x.tx },
  { key: "local", label: "Réseau local", value: (x) => x.local ?? localBytes(x) },
];

/**
 * FR — Ordre de tri : la colonne choisie, sinon les plus actifs en tête.
 * EN — Sort order: the chosen column, otherwise the most active first.
 */
function processComparator(sort) {
  if (!sort) {
    const load = (x) => x.rate_rx + x.rate_tx + (x.rx + x.tx) / 1e9;
    return (a, b) => load(b) - load(a);
  }
  const column = PROCESS_COLUMNS.find((c) => c.key === sort.key);
  const sign = sort.dir === "asc" ? 1 : -1;
  if (sort.key === "name") return (a, b) => sign * String(column.value(a)).localeCompare(String(column.value(b)), "fr", { sensitivity: "base" });
  return (a, b) => sign * (column.value(a) - column.value(b)) || String(a.name ?? a.app).localeCompare(String(b.name ?? b.app), "fr");
}

/**
 * FR — Un clic trie par la colonne ; un second clic inverse l'ordre. Les nombres partent du
 *      plus grand, les noms de A à Z.
 * EN — A click sorts by the column; a second click reverses the order. Numbers start from
 *      the largest, names from A to Z.
 */
function toggleProcessSort(key) {
  const first = key === "name" ? "asc" : "desc";
  const current = ui.processSort;
  ui.processSort = current?.key === key ? { key, dir: current.dir === "asc" ? "desc" : "asc" } : { key, dir: first };
  renderProcessTable();
  $(`.proc-table th[data-sort-key="${key}"] button`)?.focus();
}

function renderProcessTable() {
  const search = ui.processSearch.toLowerCase();
  const hasTraffic = (p) => p.rx + p.tx > 0 || p.rate_rx + p.rate_tx >= 1;
  const matches = (p) => !search || p.name.toLowerCase().includes(search) || p.app.toLowerCase().includes(search) || String(p.pid) === search;
  const visible = ui.processRows.filter((p) => matches(p) && (ui.processScope === "all" || hasTraffic(p)));
  const groups = groupProcesses(visible);

  const running = ui.processRows.filter((p) => p.running);
  $("#processes-sub").textContent = `${running.length} processus en cours, ${new Set(running.map((p) => p.app)).size} applications`;
  const active = ui.processRows.filter((p) => p.rate_rx + p.rate_tx >= 1);
  const top = groupProcesses(ui.processRows)[0];
  const rateSum = active.reduce((sum, p) => sum + p.rate_rx + p.rate_tx, 0);
  $("#process-tiles").innerHTML = [
    ["Processus actifs sur le réseau", String(active.length)],
    ["Débit cumulé", fmtRate(rateSum)],
    ["Application la plus active", top && top.rate_rx + top.rate_tx >= 1 ? top.app : "Aucune"],
  ].map(([label, value]) => `<div class="total"><div class="lbl">${esc(label)}</div><div class="val" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(value)}">${esc(value)}</div></div>`).join("");

  if (!groups.length) {
    $("#process-table").innerHTML = `<div class="empty">${ui.snap?.capture.active ? "Aucun processus à afficher" : "Mesure inactive : activez le service dans Réglages"}</div>`;
    return;
  }
  const excluded = new Set(ui.snap?.excluded_apps || []);
  const local = (x) => { const n = x.local ?? localBytes(x); return n ? fmtBytes(n) : "—"; };
  const cells = (x) => `<td>${fmtRate(x.rate_rx)}</td><td>${fmtRate(x.rate_tx)}</td><td>${fmtBytes(x.rx)}</td><td>${fmtBytes(x.tx)}</td><td>${local(x)}</td>`;
  const body = groups.map((group) => {
    const open = ui.openApps.has(group.app) || !!search;
    const isExcluded = excluded.has(group.app);
    const children = open ? group.rows.map((p) => `<tr class="proc-child ${p.running ? "" : "proc-gone"}">
      <td>${esc(p.name)} <span class="muted small">· PID ${p.pid}${p.running ? "" : " · terminé"}</span></td>${cells(p)}<td></td></tr>`).join("") : "";
    const identified = group.app !== "Système / non identifié";
    const actions = identified ? `<span class="proc-actions">
        <button class="proc-limit" data-limit-app="${esc(group.app)}">Limiter</button>
        <button class="proc-limit" data-accounting="${isExcluded ? "COUNTED" : "EXCLUDED"}" data-app="${esc(group.app)}">${isExcluded ? "Compter" : "Exclure"}</button></span>` : "";
    return `<tr class="proc-app ${isExcluded ? "proc-excluded" : ""}"><td><button class="proc-toggle" data-toggle-app="${esc(group.app)}" aria-expanded="${open}">${esc(group.app)}
        <span class="proc-count">${group.rows.length} processus</span></button>${isExcluded ? `<span class="tag muted" title="Analysée, mais retirée des totaux, du quota et du partage">Hors totaux</span>` : ""}</td>${cells(group)}
      <td>${actions}</td></tr>${children}`;
  }).join("");
  const sort = ui.processSort;
  const head = PROCESS_COLUMNS.map((c) => {
    const state = sort?.key === c.key ? ` aria-sort="${sort.dir === "asc" ? "ascending" : "descending"}"` : "";
    return `<th data-sort-key="${c.key}"${state}><button type="button" data-sort="${c.key}">${esc(c.label)}</button></th>`;
  }).join("");
  $("#process-table").innerHTML = `<table class="proc-table"><thead><tr>${head}<th><span class="sr-only">Actions</span></th></tr></thead><tbody>${body}</tbody></table>`;
}

async function renderProcesses() {
  const net = ui.snap?.network?.id ?? null;
  const [rows, usage] = await Promise.all([
    call("get_processes"),
    call("get_process_usage", { networkId: net, period: ui.processPeriod }),
  ]);
  ui.processRows = rows;
  renderProcessTable();
  barRows($("#process-usage"), usage.slice(0, 12).map((u) => ({ name: u.process === u.app ? u.app : `${u.app} › ${u.process}`, rx: u.rx, tx: u.tx })), { emptyMsg: "Aucune consommation enregistrée sur cette période" });
}

// ---------------------------------------------------------------------------
// Vue limites
// ---------------------------------------------------------------------------
/**
 * FR — Découpe un nombre d'octets en quantité et unité pour le formulaire.
 * EN — Splits a byte count into quantity and unit for the form.
 */
function splitBytes(bytes) {
  const unit = BYTE_UNITS.find((u) => bytes >= u && bytes % u === 0) || 1;
  return { qty: bytes / unit, unit };
}
function setQuantity(form, name, bytes) {
  form[`${name}_qty`].value = "";
  if (bytes == null) return;
  const { qty, unit } = splitBytes(bytes);
  form[`${name}_qty`].value = qty;
  form[`${name}_unit`].value = String(unit);
}
function readQuantity(form, name) {
  const raw = form[`${name}_qty`].value;
  if (raw === "") return null;
  return Math.round(parseFloat(raw) * Number(form[`${name}_unit`].value));
}

/**
 * FR — Vide les quantités et remet chaque unité à sa valeur d'origine, sans toucher au choix
 *      de l'application.
 * EN — Clears the quantities and puts every unit back to its original value, leaving the
 *      application choice untouched.
 */
function clearLimitFields() {
  const form = $("#limit-form");
  $$("input", form).forEach((input) => { input.value = ""; });
  $$("select", form).forEach((select) => {
    const initial = [...select.options].find((option) => option.defaultSelected) || select.options[0];
    select.value = initial.value;
  });
}

function resetLimitForm() {
  clearLimitFields();
  ui.editingLimit = null;
  $("#limit-app").value = "";
  $("#limit-form-title").textContent = "Nouvelle limite";
  $("#limit-cancel").classList.add("hidden");
}

/**
 * FR — Prépare le formulaire pour l'application choisie : ses limites si elle en a, sinon un
 *      formulaire vierge. Rien ne reste de l'application précédente.
 * EN — Prepares the form for the chosen application: its limits when it has some, otherwise a
 *      blank form. Nothing is left from the previous application.
 */
function selectLimitApp(app) {
  const existing = limitsCache.find((l) => l.app === app);
  if (existing) return editLimit(existing);
  resetLimitForm();
  $("#limit-app").value = app;
}

function editLimit(limit) {
  const form = $("#limit-form");
  clearLimitFields();
  ui.editingLimit = limit;
  $("#limit-app").value = limit.app;
  $("#limit-form-title").textContent = `Modifier la limite de ${limit.app}`;
  $("#limit-cancel").classList.remove("hidden");
  setQuantity(form, "down", limit.down_bytes_per_sec);
  setQuantity(form, "up", limit.up_bytes_per_sec);
  setQuantity(form, "day", limit.daily_quota_bytes);
  setQuantity(form, "month", limit.monthly_quota_bytes);
}

function quotaLine(label, used, quota) {
  if (!quota) return "";
  const percent = Math.min(100, (used / quota) * 100);
  return `<div class="limit-quota"><span>${esc(label)}</span><span>${fmtBytes(used)} sur ${fmtBytes(quota)} · ${percent.toFixed(0)} %</span></div>
    <div class="quota-bar ${percent >= 80 ? "hot" : ""}"><i style="width:${percent}%"></i></div>`;
}

function limitCard(limit) {
  const blocked = limit.blocked_by;
  const rates = [
    limit.down_bytes_per_sec && `↓ ${fmtRate(limit.down_bytes_per_sec)}`,
    limit.up_bytes_per_sec && `↑ ${fmtRate(limit.up_bytes_per_sec)}`,
  ].filter(Boolean).join(" · ") || "Débit libre";
  const reason = blocked === "monthly" ? "Coupée : forfait du mois" : "Coupée : forfait du jour";
  const tag = !limit.enabled ? '<span class="tag off">désactivée</span>'
    : blocked ? `<span class="tag blocked">${reason}</span>` : '<span class="tag">active</span>';
  return `<div class="card limit-card ${blocked ? "blocked" : ""}">
    <div class="limit-head"><h3 title="${esc(limit.app)}">${esc(limit.app)}</h3>${tag}</div>
    <div class="limit-meta">${rates} · ${limit.process_count} processus, ${limit.connection_ports} ports</div>
    ${quotaLine("Aujourd'hui", limit.used_day, limit.daily_quota_bytes)}
    ${quotaLine("Ce mois", limit.used_month, limit.monthly_quota_bytes)}
    <div class="limit-actions">
      ${blocked ? `<button class="link-btn" data-unblock="${esc(limit.app)}">Débloquer jusqu'à la fin de la période</button>` : ""}
      <button class="link-btn" data-edit-limit="${esc(limit.app)}">Modifier</button>
      <button class="link-btn" data-switch-limit="${esc(limit.app)}">${limit.enabled ? "Désactiver" : "Activer"}</button>
      <button class="link-btn remove" data-delete-limit="${esc(limit.app)}">Supprimer</button>
    </div></div>`;
}

let limitsCache = [];
async function renderLimits() {
  const [limits, agent, apps] = await Promise.all([
    call("get_limits"),
    call("get_agent_status"),
    call("get_app_usage", { networkId: null, period: "month" }),
  ]);
  limitsCache = limits;
  const known = new Set([...apps.map((a) => a.app), ...ui.processRows.map((p) => p.app), ...limits.map((l) => l.app)]);
  known.delete("Système / non identifié");
  $("#limit-app").setAttribute("options", JSON.stringify([...known].sort((a, b) => a.localeCompare(b, "fr")).map((name) => ({ value: name, label: name }))));

  const banner = $("#limits-banner");
  banner.classList.toggle("hidden", agent.connected && !agent.enforcement_error);
  banner.innerHTML = !agent.connected
    ? `Le service LanPulse est inactif : les limites sont enregistrées mais pas appliquées. <a data-install-agent>Activer le service</a>`
    : `Limites non appliquées : ${esc(agent.enforcement_error || "")}`;
  $("#limits-list").innerHTML = limits.map(limitCard).join("") || `<div class="card empty">Aucune limite pour l'instant. Choisissez une application ci-dessus.</div>`;
}

async function installAgent() {
  toast("Autorisation demandée par le système…");
  await call("install_agent");
  toast("Service activé");
  RENDER[ui.view]?.();
}

// ---------------------------------------------------------------------------
// Vue réseaux
// ---------------------------------------------------------------------------
async function loadNetworks() { ui.networks = await call("get_networks"); }

async function renderNetworks() {
  await loadNetworks();
  const cur = ui.snap?.network?.id;
  // Un réseau fusionné dans un autre disparaît de la liste : on revient au réseau courant.
  if (!ui.networks.some((n) => n.id === ui.selectedNet)) ui.selectedNet = cur || ui.networks[0]?.id || null;
  const el = $("#networks-list");
  if (!ui.networks.length) { el.innerHTML = `<div class="card empty">Aucun réseau mémorisé pour l'instant</div>`; }
  else el.innerHTML = ui.networks.map((n) => {
    const t = n.totals;
    return `<div class="card net ${n.id === ui.selectedNet ? "selected" : ""}" data-id="${esc(n.id)}">
      <div class="net-top">
        <div><div class="net-title">${esc(n.name)} ${n.id === cur ? '<span class="tag">connecté</span>' : ""}</div>
        <div class="muted small">${n.kind === "wifi" ? "Wi-Fi" : n.kind === "ethernet" ? "Filaire" : "Réseau"} · ${n.sessions} connexion${n.sessions > 1 ? "s" : ""} · vu ${fmtAgo(n.last_seen)}</div></div>
        <button class="link-btn" data-rename="${esc(n.id)}">Renommer</button>
      </div>
      <div class="mini">
        <div>Dernière connexion<b>${fmtBytes(t.session.rx + t.session.tx)}</b></div>
        <div>Jour<b>${fmtBytes(t.day.rx + t.day.tx)}</b></div>
        <div>Semaine<b>${fmtBytes(t.week.rx + t.week.tx)}</b></div>
        <div>Mois<b>${fmtBytes(t.month.rx + t.month.tx)}</b></div>
      </div>
      <form class="quota-form" data-quota="${esc(n.id)}">Quota
        <input type="number" min="0" name="d" placeholder="aucun" value="${n.daily_quota_mb ?? ""}"> Mo/jour
        <input type="number" min="0" name="m" placeholder="aucun" value="${n.monthly_quota_mb ?? ""}"> Mo/mois
        <button class="ghost" type="submit">Appliquer</button>
      </form>
    </div>`;
  }).join("");
  const sel = ui.networks.find((n) => n.id === ui.selectedNet);
  $("#hist-title").textContent = sel ? `${sel.name} : 14 derniers jours` : "Consommation des 14 derniers jours";
  drawHistory(sel ? await call("get_history", { networkId: sel.id, days: 14 }) : []);
  $("#heat-title").textContent = sel ? `${sel.name} : heures de consommation, 4 dernières semaines` : "Heures de consommation, 4 dernières semaines";
  weekHeatmap($("#network-heatmap"), sel ? await call("get_hourly_usage", { networkId: sel.id, days: 28 }) : [], { emptyMessage: "Pas encore assez d'historique sur ce réseau" });
}

// ---------------------------------------------------------------------------
// Vue machines (pairs)
// ---------------------------------------------------------------------------
let personsCache = [];
/**
 * FR — Liste des personnes d'un appareil, avec création d'une nouvelle personne en bas de liste.
 * EN — Person list of a device, with creation of a new person at the bottom of the list.
 */
function personSelect(p) {
  const options = personsCache.map((x) => ({ value: String(x.id), label: x.name }));
  return `<lp-creatable-select data-assign="${esc(p.device_id)}" value="${p.person_id ?? ""}" empty-label="Non regroupé"
    new-placeholder="Nouvelle personne" options="${esc(JSON.stringify(options))}"></lp-creatable-select>`;
}
function peerCard(p, period) {
  const b = p.totals[period] || { rx: 0, tx: 0 };
  const sinceTxt = period === "session" && p.totals.session.since ? `depuis ${fmtTime(p.totals.session.since)}` : PERIOD_LABEL[period];
  return `<div class="card peer ${p.is_self ? "self" : ""} ${p.online ? "" : "offline"}">
    <div class="peer-head"><div class="os">${osShort(p.os)}</div>
      <div style="min-width:0"><div class="peer-name">${esc(p.device_name)}${p.is_self ? " (cette machine)" : ""}</div>
      <div class="peer-meta"><span class="dot ${p.online ? "on" : ""}" style="display:inline-block;width:7px;height:7px;margin-right:4px"></span>${p.online ? "en ligne" : "vu " + fmtAgo(p.last_seen)}${p.ip ? " · " + esc(p.ip) : ""}</div></div></div>
    <div class="peer-big">${fmtBytes(b.rx + b.tx)}</div>
    <div class="muted small">${esc(sinceTxt)} · ↓ ${fmtBytes(b.rx)} · ↑ ${fmtBytes(b.tx)}</div>
    ${p.online ? `<div class="small" style="margin-top:6px">Débit : ↓ ${fmtRate(p.rate_rx)} · ↑ ${fmtRate(p.rate_tx)}</div>` : ""}
    <div class="peer-foot">${personSelect(p)}${p.is_self ? "" : `<button class="link-btn" data-forget="${esc(p.device_id)}">Oublier</button>`}</div>
  </div>`;
}
async function renderPeers() {
  const [peers, persons] = await Promise.all([call("get_peers"), call("get_persons")]);
  personsCache = persons;
  const cur = ui.snap?.network?.id;
  const here = peers.filter((p) => p.is_self || p.network_id === cur);
  const other = peers.filter((p) => !p.is_self && p.network_id !== cur);
  const online = here.filter((p) => !p.is_self && p.online).length;
  barRows($("#peers-compare"), here.map((p) => {
    const b = p.totals[ui.peersPeriod] || { rx: 0, tx: 0 };
    return { name: p.device_name + (p.is_self ? " (cette machine)" : ""), rx: b.rx, tx: b.tx };
  }).sort((a, b) => b.rx + b.tx - a.rx - a.tx), { emptyMsg: "Aucune machine sur ce réseau" });
  $("#peers-sub").textContent = ui.snap?.network
    ? `${online} autre${online > 1 ? "s" : ""} machine${online > 1 ? "s" : ""} en ligne sur « ${ui.snap.network.name} » avec LanPulse`
    : "Aucun réseau";
  $("#peers-grid").innerHTML = here.map((p) => peerCard(p, ui.peersPeriod)).join("") +
    (here.length === 1 ? `<div class="card empty">Aucune autre machine avec LanPulse détectée sur ce réseau.<br>Installez l'application sur un autre appareil connecté au même Wi-Fi.</div>` : "");
  $("#peers-other-wrap").classList.toggle("hidden", !other.length);
  $("#peers-other").innerHTML = other.map((p) =>
    peerCard(p, ui.peersPeriod).replace('<div class="peer-big">', `<div class="muted small" style="margin-top:8px">Réseau : ${esc(p.network_name)}</div><div class="peer-big">`)).join("");
}

// ---------------------------------------------------------------------------
// Vue personnes
// ---------------------------------------------------------------------------
async function renderPersons() {
  const [peers, persons] = await Promise.all([call("get_peers"), call("get_persons")]);
  personsCache = persons;
  const cur = ui.snap?.network?.id;
  const period = ui.personsPeriod;
  const el = $("#persons-list");
  const shares = persons.map((x) => ({
    label: x.name,
    value: peers.filter((p) => p.person_id === x.id && p.network_id === cur).reduce((sum, p) => sum + (p.totals[period]?.rx || 0) + (p.totals[period]?.tx || 0), 0),
  }));
  const unassigned = peers.filter((p) => !p.person_id && p.network_id === cur).reduce((sum, p) => sum + (p.totals[period]?.rx || 0) + (p.totals[period]?.tx || 0), 0);
  donutChart($("#persons-donut"), [...shares, { label: "Non regroupé", value: unassigned }], { scope: "persons", emptyMessage: "Aucune consommation sur cette période", centerLabel: PERIOD_LABEL[period].toLowerCase() });
  el.innerHTML = persons.map((x) => {
    const devs = peers.filter((p) => p.person_id === x.id);
    const sum = devs.filter((p) => p.network_id === cur).reduce((a, p) => {
      const b = p.totals[period] || { rx: 0, tx: 0 };
      return { rx: a.rx + b.rx, tx: a.tx + b.tx };
    }, { rx: 0, tx: 0 });
    const live = devs.filter((p) => p.online && p.network_id === cur).reduce((a, p) => a + p.rate_rx + p.rate_tx, 0);
    return `<div class="card person">
      <div class="net-top"><h3>${esc(x.name)}</h3>
        <div><button class="link-btn" data-rename-person="${x.id}">Renommer</button> · <button class="link-btn" data-del-person="${x.id}">Supprimer</button></div></div>
      <div class="peer-big">${fmtBytes(sum.rx + sum.tx)}</div>
      <div class="muted small">${PERIOD_LABEL[period]} · ↓ ${fmtBytes(sum.rx)} · ↑ ${fmtBytes(sum.tx)}${live ? " · débit actuel " + fmtRate(live) : ""}</div>
      <div class="chips">${devs.length ? devs.map((d) => `<span class="chip"><span class="dot ${d.online ? "on" : ""}"></span>${esc(d.device_name)}<button title="Retirer" data-unassign="${esc(d.device_id)}">×</button></span>`).join("") : '<span class="muted small">Aucun appareil. Choisissez-les ci-dessous ou depuis « Machines ».</span>'}</div>
    </div>`;
  }).join("") || `<div class="card empty">Créez une personne pour regrouper ses appareils (ordinateur portable, PC de bureau…).</div>`;

  const un = peers.filter((p) => !p.person_id);
  $("#unassigned").innerHTML = un.length ? un.map((p) => `<div class="row" style="grid-template-columns:1fr auto auto">
      <span class="name">${esc(p.device_name)}${p.is_self ? " (cette machine)" : ""} <span class="muted small">· ${esc(p.os)} · ${p.online ? "en ligne" : "vu " + fmtAgo(p.last_seen)}</span></span>
      <span class="num">${fmtBytes((p.totals[period]?.rx || 0) + (p.totals[period]?.tx || 0))}</span>${personSelect(p)}</div>`).join("")
    : `<div class="empty">Tous les appareils sont regroupés.</div>`;
}

// ---------------------------------------------------------------------------
// Vue réglages
// ---------------------------------------------------------------------------
async function renderSettings() {
  const s = ui.snap;
  if (!s) return;
  const agent = await call("get_agent_status");
  $("#agent-detail").innerHTML = agent.connected
    ? `<span class="tag">actif</span> Les limites sont appliquées par le système.`
    : `<span class="tag" style="background:var(--warn-bg);color:var(--warn-ink)">inactif</span> Les limites ne sont pas appliquées.`;
  $("#install-agent").classList.toggle("hidden", agent.connected);
  renderAutostart(await call("get_autostart"));
  const place = s.os === "macOS" ? "l'icône de la barre de menus, en haut de l'écran" : "l'icône de la zone de notification, près de l'horloge";
  $("#background-detail").textContent = `La mesure tourne dans ${place}. Fermer cette fenêtre ne l'arrête pas : seul « Arrêter LanPulse », dans le menu de l'icône, l'interrompt jusqu'au prochain démarrage.`;
  if (document.activeElement !== $("#device-name")) $("#device-name").value = s.device_name;
  $("#device-id").textContent = s.device_id;
  $("#capture-detail").innerHTML = s.capture.active
    ? `<span class="tag">active</span> sur l'interface <code>${esc(s.capture.interface || "par défaut")}</code>`
    : `<span class="tag" style="background:var(--warn-bg);color:var(--warn-ink)">inactive</span> ${esc(s.capture.message)}`;
}

/**
 * FR — Demande une confirmation ou un texte dans une boîte intégrée. Retourne `true`, le
 *      texte saisi, ou `null` si l'utilisateur annule. Le focus revient ensuite au bouton
 *      d'origine ; une action destructive place le focus sur « Annuler ».
 * EN — Asks for a confirmation or a text in a built-in box. Returns `true`, the typed text,
 *      or `null` when the user cancels. Focus then goes back to the original button; a
 *      destructive action puts the focus on "Cancel".
 */
function askUser({ title, message = "", confirmLabel = "Confirmer", danger = false, value = null, label = "" }) {
  const dialog = $("#ask-dialog");
  const input = $("#ask-input");
  const ok = $("#ask-ok");
  const cancel = $("#ask-cancel");
  const opener = document.activeElement;
  $("#ask-title").textContent = title;
  $("#ask-message").textContent = message;
  $("#ask-field").classList.toggle("hidden", value === null);
  $("#ask-label").textContent = label;
  input.value = value ?? "";
  ok.textContent = confirmLabel;
  ok.className = danger ? "danger" : "primary";
  return new Promise((resolve) => {
    const finish = (result) => {
      ok.onclick = cancel.onclick = dialog.oncancel = input.onkeydown = null;
      dialog.close();
      opener?.focus?.();
      resolve(result);
    };
    const confirmChoice = () => {
      if (value === null) return finish(true);
      const text = input.value.trim();
      if (!text) return input.focus();
      finish(text);
    };
    ok.onclick = confirmChoice;
    cancel.onclick = () => finish(null);
    dialog.oncancel = (e) => { e.preventDefault(); finish(null); };
    input.onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); confirmChoice(); } };
    dialog.showModal();
    (value !== null ? input : danger ? cancel : ok).focus();
    if (value !== null) input.select();
  });
}

/**
 * FR — Met l'interrupteur de démarrage en accord avec le système.
 * EN — Aligns the login switch with the system.
 */
function renderAutostart(enabled) {
  const toggle = $("#autostart-switch");
  if (toggle.disabled) return;
  toggle.setAttribute("aria-checked", String(enabled));
  $("#autostart-state").textContent = enabled
    ? "LanPulse démarre seul, sans fenêtre, et mesure dès l'ouverture de session"
    : "LanPulse ne mesure que si vous l'ouvrez vous-même";
}

async function setAutostart(enabled) {
  const toggle = $("#autostart-switch");
  toggle.disabled = true;
  try {
    await call("set_autostart", { enabled });
    toggle.disabled = false;
    renderAutostart(enabled);
    toast(enabled ? "LanPulse démarrera avec la session" : "LanPulse ne démarrera plus avec la session");
  } finally {
    toggle.disabled = false;
  }
}

// ---------------------------------------------------------------------------
// Navigation et événements
// ---------------------------------------------------------------------------
const RENDER = { live: () => ui.snap && renderLive(ui.snap), apps: renderApps, processes: renderProcesses, limits: renderLimits, networks: renderNetworks, peers: renderPeers, persons: renderPersons, settings: renderSettings };

function go(view) {
  ui.view = view;
  $$("nav button").forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === "view-" + view));
  RENDER[view]?.();
}

document.addEventListener("click", async (e) => {
  const t = e.target.closest("button, a, .net");
  if (!t) return;
  if (t.matches("nav button")) return go(t.dataset.view);
  if (t.dataset.go) return go(t.dataset.go);

  const seg = t.closest(".seg");
  if (seg && t.tagName === "BUTTON") {
    $$("button", seg).forEach((b) => b.classList.toggle("on", b === t));
    const v = t.dataset.v;
    if (seg.id === "apps-period") ui.appsPeriod = v;
    else if (seg.id === "apps-scope") ui.appsScope = v;
    else if (seg.id === "process-scope") { ui.processScope = v; return renderProcessTable(); }
    else if (seg.id === "process-period") ui.processPeriod = v;
    else if (seg.dataset.target === "peers") ui.peersPeriod = v;
    else if (seg.dataset.target === "persons") ui.personsPeriod = v;
    return RENDER[ui.view]();
  }
  if (t.id === "sharing-switch") return setSharing(t.getAttribute("aria-checked") !== "true");
  if (t.dataset.sort) return toggleProcessSort(t.dataset.sort);
  if (t.id === "autostart-switch") return setAutostart(t.getAttribute("aria-checked") !== "true");
  if (t.dataset.accounting) return setAccounting(t.dataset.app, t.dataset.accounting);
  if (t.dataset.enableSharing !== undefined) return setSharing(true);
  if (t.dataset.installAgent !== undefined || t.id === "install-agent") return installAgent();
  if (t.dataset.toggleApp) {
    const app = t.dataset.toggleApp;
    if (ui.openApps.has(app)) ui.openApps.delete(app); else ui.openApps.add(app);
    return renderProcessTable();
  }
  if (t.dataset.limitApp) {
    const app = t.dataset.limitApp;
    go("limits");
    await renderLimits();
    selectLimitApp(app);
    return;
  }
  if (t.id === "limit-cancel") return resetLimitForm();
  if (t.dataset.editLimit) {
    const limit = limitsCache.find((l) => l.app === t.dataset.editLimit);
    if (limit) editLimit(limit);
    return;
  }
  if (t.dataset.switchLimit) {
    const l = limitsCache.find((x) => x.app === t.dataset.switchLimit);
    if (!l) return;
    await call("set_app_limit", { limit: { app: l.app, enabled: !l.enabled, down_bytes_per_sec: l.down_bytes_per_sec, up_bytes_per_sec: l.up_bytes_per_sec, daily_quota_bytes: l.daily_quota_bytes, monthly_quota_bytes: l.monthly_quota_bytes } });
    return renderLimits();
  }
  if (t.dataset.deleteLimit) {
    const app = t.dataset.deleteLimit;
    const confirmed = await askUser({
      title: `Supprimer la limite de ${app} ?`,
      message: "Son débit et ses forfaits ne seront plus appliqués. Sa consommation reste dans l'historique.",
      confirmLabel: "Supprimer la limite",
      danger: true,
    });
    if (!confirmed) return;
    await call("delete_app_limit", { app });
    if (ui.editingLimit?.app === app || $("#limit-app").value === app) resetLimitForm();
    toast(`Limite de ${app} supprimée`);
    return renderLimits();
  }
  if (t.dataset.unblock) {
    await call("unblock_app", { app: t.dataset.unblock });
    toast("Application débloquée jusqu'à la fin de la période");
    return renderLimits();
  }
  if (t.id === "uninstall-all") {
    const confirmed = await askUser({
      title: "Tout désinstaller ?",
      message: "Le service, l'application, l'historique et les réglages seront supprimés définitivement.",
      confirmLabel: "Tout désinstaller",
      danger: true,
    });
    if (confirmed) await call("uninstall_everything");
    return;
  }
  if (t.dataset.rename) {
    e.stopPropagation();
    const n = ui.networks.find((x) => x.id === t.dataset.rename);
    const name = await askUser({ title: "Renommer le réseau", label: "Nouveau nom", value: n?.name || "", confirmLabel: "Renommer" });
    if (name) { await call("rename_network", { networkId: t.dataset.rename, name }); renderNetworks(); }
    return;
  }
  if (t.classList.contains("net") && !e.target.closest("form")) { ui.selectedNet = t.dataset.id; return renderNetworks(); }
  if (t.dataset.forget) {
    const confirmed = await askUser({ title: "Oublier cette machine ?", message: "Elle réapparaîtra si elle s'annonce de nouveau.", confirmLabel: "Oublier", danger: true });
    if (confirmed) { await call("forget_peer", { deviceId: t.dataset.forget }); renderPeers(); }
    return;
  }
  if (t.dataset.unassign) { await call("assign_device", { deviceId: t.dataset.unassign, personId: null }); return renderPersons(); }
  if (t.dataset.renamePerson) {
    const p = personsCache.find((x) => x.id === +t.dataset.renamePerson);
    const name = await askUser({ title: "Renommer la personne", label: "Nouveau nom", value: p?.name || "", confirmLabel: "Renommer" });
    if (name) { await call("rename_person", { id: +t.dataset.renamePerson, name }); renderPersons(); }
    return;
  }
  if (t.dataset.delPerson) {
    const confirmed = await askUser({ title: "Supprimer cette personne ?", message: "Ses appareils redeviennent non regroupés.", confirmLabel: "Supprimer", danger: true });
    if (confirmed) { await call("delete_person", { id: +t.dataset.delPerson }); renderPersons(); }
    return;
  }
  if (t.id === "save-name") {
    await call("set_device_name", { name: $("#device-name").value });
    toast("Nom enregistré");
  }
});

/**
 * FR — Choix dans une liste de personnes : une entrée nouvelle est d'abord créée, puis l'appareil y est rattaché.
 * EN — Choice in a person list: a new entry is created first, then the device is attached to it.
 */
document.addEventListener("lp-select", async (e) => {
  const select = e.target;
  if (select.dataset.assign === undefined) return;
  const { value, isNew } = e.detail;
  const personId = isNew ? await call("create_person", { name: value }) : value ? +value : null;
  await call("assign_device", { deviceId: select.dataset.assign, personId });
  toast(isNew ? `${value} ajouté et regroupement enregistré` : "Regroupement enregistré");
  RENDER[ui.view]();
});

document.addEventListener("lp-select", (e) => {
  if (e.target.id === "limit-app") selectLimitApp(e.detail.value);
});

document.addEventListener("input", (e) => {
  if (e.target.id === "process-search") {
    ui.processSearch = e.target.value.trim();
    renderProcessTable();
  }
});

document.addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target;
  if (f.id === "limit-form") {
    const limit = {
      app: $("#limit-app").value,
      enabled: ui.editingLimit?.enabled ?? true,
      down_bytes_per_sec: readQuantity(f, "down"),
      up_bytes_per_sec: readQuantity(f, "up"),
      daily_quota_bytes: readQuantity(f, "day"),
      monthly_quota_bytes: readQuantity(f, "month"),
    };
    await call("set_app_limit", { limit });
    toast("Limite enregistrée");
    resetLimitForm();
    return renderLimits();
  }
  if (f.id === "person-form") {
    const name = $("#person-name").value;
    await call("create_person", { name });
    $("#person-name").value = "";
    return renderPersons();
  }
  if (f.dataset.quota) {
    const v = (x) => (x.value === "" ? null : Math.max(0, parseInt(x.value, 10)));
    await call("set_quota", { networkId: f.dataset.quota, dailyMb: v(f.d), monthlyMb: v(f.m) });
    toast("Quota enregistré");
    loadNetworks();
  }
});

window.addEventListener("resize", () => {
  if (ui.view === "live" && ui.snap) drawLive(ui.snap.history);
  if (ui.view === "networks") renderNetworks();
  if (ui.view === "apps") renderApps();
});

// ---------------------------------------------------------------------------
// Démarrage
// ---------------------------------------------------------------------------
async function start() {
  renderLive(await call("get_snapshot"));
  loadNetworks();
  listen("tick", (ev) => {
    renderLive(ev.payload);
    if (ui.view === "settings") renderSettings();
  });
  listen("network-changed", () => { loadNetworks(); RENDER[ui.view](); });
  // Rafraîchissement périodique des vues alimentées par la base
  setInterval(() => {
    if (document.hidden || CreatableSelect.isOpen()) return;
    if (ui.view === "peers" && !document.activeElement?.matches("select")) renderPeers();
    if (ui.view === "persons" && !document.activeElement?.matches("select, input")) renderPersons();
    if (ui.view === "apps") renderApps();
    if (ui.view === "limits") renderLimits();
  }, 5000);
  setInterval(() => {
    if (!document.hidden && ui.view === "processes") renderProcesses();
  }, 2000);
  setInterval(loadNetworks, 30000);
}
// Lancé après l'évaluation complète du script (le mode démo est défini plus bas).
document.addEventListener("DOMContentLoaded", start);

// ---------------------------------------------------------------------------
// Mode démonstration (ouverture de index.html dans un navigateur, sans Tauri)
// ---------------------------------------------------------------------------
var Demo = (() => {
  const now = () => Math.floor(Date.now() / 1000);
  const MB = 1048576;
  const hist = [];
  for (let i = 0; i < 300; i++) hist.push([now() - 300 + i, (120 + 90 * Math.sin(i / 14) + Math.random() * 60) * 1024, (25 + Math.random() * 20) * 1024]);
  const net = { id: "gw-a4b1c2d3e4f5", name: "PAK-DSI", ssid: "PAK-DSI", kind: "wifi", interface: "wlan0", local_ipv4: "192.168.1.24", broadcast_ipv4: "192.168.1.255", gateway_ip: "192.168.1.1", gateway_mac: "a4:b1:c2:d3:e4:f5" };
  const T = (s, d, w, m) => ({ session: { rx: s * MB, tx: s * MB * .12, since: now() - 7400, until: null }, day: { rx: d * MB, tx: d * MB * .1 }, week: { rx: w * MB, tx: w * MB * .1 }, month: { rx: m * MB, tx: m * MB * .1 } });
  const persons = [{ id: 1, name: "Yvan" }, { id: 2, name: "Mme Ndongo" }];
  let sharing = true;
  const assign = { self: 1, p1: 1, p2: 2 };
  const peers = () => [
    { device_id: "self", device_name: "PC-Yvan", os: "Windows", network_id: net.id, network_name: net.name, online: true, last_seen: now(), ip: "192.168.1.24", rate_rx: 180000, rate_tx: 30000, totals: T(412, 860, 4200, 15800), is_self: true },
    { device_id: "p1", device_name: "MacBook-Yvan", os: "macOS", network_id: net.id, network_name: net.name, online: true, last_seen: now(), ip: "192.168.1.31", rate_rx: 52000, rate_tx: 8000, totals: T(95, 210, 1300, 5100), is_self: false },
    { device_id: "p2", device_name: "poste-compta", os: "Linux", network_id: net.id, network_name: net.name, online: true, last_seen: now(), ip: "192.168.1.40", rate_rx: 640000, rate_tx: 120000, totals: T(1320, 2410, 9800, 31000), is_self: false },
    { device_id: "p3", device_name: "Laptop-stagiaire", os: "Windows", network_id: net.id, network_name: net.name, online: false, last_seen: now() - 3600 * 5, ip: null, rate_rx: 0, rate_tx: 0, totals: T(220, 0, 640, 2900), is_self: false },
    { device_id: "p4", device_name: "PC-maison", os: "Linux", network_id: "gw-other", network_name: "Maison-Orange", online: false, last_seen: now() - 86400 * 2, ip: null, rate_rx: 0, rate_tx: 0, totals: T(540, 0, 900, 3200), is_self: false },
  ].map((p) => ({ ...p, person_id: assign[p.device_id] ?? null }));
  const apps = [["Chrome", 380, 40], ["Teams", 210, 90], ["OneDrive", 140, 220], ["Code", 60, 8], ["svchost", 45, 12], ["Spotify", 38, 2], ["Système / non identifié", 22, 6]];
  const dayKey = (i) => { const d = new Date(); d.setDate(d.getDate() - i); return d.toLocaleDateString("sv-SE"); };
  const limits = [
    { app: "OneDrive", enabled: true, down_bytes_per_sec: 2097152, up_bytes_per_sec: 524288, daily_quota_bytes: 1073741824, monthly_quota_bytes: null, unblocked_day: null, unblocked_month: null, blocked_by: null, used_day: 912 * MB, used_month: 5400 * MB, process_count: 3, connection_ports: 7 },
    { app: "Spotify", enabled: true, down_bytes_per_sec: null, up_bytes_per_sec: null, daily_quota_bytes: 209715200, monthly_quota_bytes: 3221225472, unblocked_day: null, unblocked_month: null, blocked_by: "daily", used_day: 209 * MB + 800000, used_month: 1100 * MB, process_count: 2, connection_ports: 4 },
  ];
  const processes = () => [
    ["Chrome", "Chrome", 4120, 1], ["Chrome", "Chrome Renderer", 4188, 4120], ["Chrome", "Chrome GPU", 4201, 4120], ["Chrome", "Chrome Network", 4233, 4120],
    ["Teams", "Teams", 5120, 1], ["Teams", "Teams Helper", 5144, 5120],
    ["OneDrive", "OneDrive", 6120, 1], ["OneDrive", "FileCoAuth", 6188, 6120], ["OneDrive", "OneDriveUpdater", 6201, 6120],
    ["Code", "Code", 7120, 1], ["Code", "Code Helper", 7144, 7120], ["Spotify", "Spotify", 8120, 1],
    ["LocalSend", "LocalSend", 9120, 1],
  ].map(([app, name, pid, parent_pid], i) => app === "LocalSend"
    ? { pid, parent_pid, name, app, running: true, rate_rx: 4200000, rate_tx: 36000, rx: 1840 * MB, tx: 14 * MB, local_rx: 1832 * MB, local_tx: 13 * MB }
    : { pid, parent_pid, name, app, running: i !== 8, rate_rx: i % 3 === 2 ? 0 : (140000 / (i + 1)) * (.8 + Math.random() * .4), rate_tx: (21000 / (i + 1)) * (.8 + Math.random() * .4), rx: (420 - i * 30) * MB, tx: (60 - i * 4) * MB, local_rx: i === 6 ? 96 * MB : 0, local_tx: i === 6 ? 210 * MB : 0 });
  const accounting = {};
  let autostart = true;
  return {
    invoke: async (cmd, a) => {
      switch (cmd) {
        case "get_snapshot": return { device_id: "6b1e9c2a-demo", device_name: "PC-Yvan", os: "Windows", network: net, rate_rx: hist.at(-1)[1], rate_tx: hist.at(-1)[2], history: hist, apps: apps.map(([n, r, t]) => ({ name: n, rx: r * 900, tx: t * 900 })), protocols: [{ name: "TCP", rx: 160000, tx: 26000 }, { name: "UDP", rx: 22000, tx: 5200 }, { name: "ICMP", rx: 120, tx: 120 }], capture: { active: true, message: "Capture active", interface: "wlan0" }, totals: T(412, 860, 4200, 15800), peers_online: 2, sharing_enabled: sharing, sharing_active: sharing,
          local_notices: accounting.LocalSend ? [] : [{ app: "LocalSend", local_bytes: 1845 * MB, total_bytes: 1854 * MB }],
          excluded_apps: Object.keys(accounting).filter((k) => accounting[k] === "EXCLUDED").sort() };
        case "get_peers": return peers();
        case "get_persons": return persons;
        case "get_networks": return [{ ...net, first_seen: now() - 86400 * 30, last_seen: now(), daily_quota_mb: 2048, monthly_quota_mb: 40960, totals: T(412, 860, 4200, 15800), sessions: 42 }, { id: "gw-other", name: "Maison-Orange", ssid: "Maison-Orange", kind: "wifi", gateway_ip: "192.168.0.1", first_seen: now() - 86400 * 60, last_seen: now() - 86400 * 2, daily_quota_mb: null, monthly_quota_mb: 20480, totals: T(310, 0, 0, 5400), sessions: 18 }];
        case "get_history": return Array.from({ length: 14 }, (_, i) => { const d = new Date(); d.setDate(d.getDate() - i); return { day: d.toLocaleDateString("sv-SE"), rx: (600 + Math.random() * 900) * MB, tx: (60 + Math.random() * 120) * MB }; });
        case "get_app_usage": return apps.map(([n, r, t]) => ({ app: n, rx: r * MB * 3, tx: t * MB * 3 }));
        case "get_app_history": return Array.from({ length: 14 }, (_, i) => apps.slice(0, 7).map(([n, r, t]) => ({ day: dayKey(i), app: n, rx: (r + t) * MB * (.5 + ((i * 7) % 5) * .25), tx: t * MB * .3 }))).flat();
        case "get_hourly_usage": return Array.from({ length: 28 }, (_, i) => Array.from({ length: 16 }, (_, k) => ({ day: dayKey(i), hour: k + 7, rx: (80 + 180 * Math.exp(-Math.pow(k - 7, 2) / 18)) * MB * (((i + 2) % 7) > 1 ? 1 : .35), tx: 12 * MB }))).flat();
        case "get_processes": return processes();
        case "get_process_usage": return processes().map((p) => ({ app: p.app, process: p.name, rx: p.rx * 2, tx: p.tx * 2 }));
        case "get_limits": return limits;
        case "delete_app_limit": limits.splice(limits.findIndex((l) => l.app === a.app) >>> 0, 1); return null;
        case "set_app_limit": {
          const i = limits.findIndex((l) => l.app === a.limit.app);
          const row = { unblocked_day: null, unblocked_month: null, blocked_by: null, used_day: 0, used_month: 0, process_count: 1, connection_ports: 0, ...(i >= 0 ? limits[i] : {}), ...a.limit };
          if (i >= 0) limits[i] = row; else limits.push(row);
          return null;
        }
        case "get_agent_status": return { connected: true, enforcement_error: null };
        case "set_sharing": sharing = a.enabled; return null;
        case "set_app_accounting": accounting[a.app] = a.mode; return null;
        case "get_autostart": return autostart;
        case "set_autostart": autostart = a.enabled; return null;
        case "assign_device": assign[a.deviceId] = a.personId; return null;
        case "create_person": persons.push({ id: persons.length + 1, name: a.name }); return persons.length;
        default: return null;
      }
    },
    listen: (ev, cb) => {
      if (ev !== "tick") return;
      setInterval(async () => {
        hist.push([now(), (120 + 90 * Math.sin(Date.now() / 14000) + Math.random() * 60) * 1024, (25 + Math.random() * 20) * 1024]);
        hist.shift();
        cb({ payload: await Demo.invoke("get_snapshot") });
      }, 1000);
    },
  };
})();

"use strict";

// FR — Graphiques SVG et HTML sans bibliothèque : anneau, barres empilées, carte de chaleur.
//      Une couleur suit toujours la même application, quel que soit son rang.
// EN — SVG and HTML charts with no library: donut, stacked bars, heatmap.
//      A colour always follows the same application, whatever its rank.

const SERIES_SLOTS = 6;
const SERIES_OTHER = "Autres";
const SVG_NS = "http://www.w3.org/2000/svg";
const seriesScopes = new Map();

/**
 * FR — Attribue une couleur à chaque série visible d'un groupe de graphiques. Une entité garde
 *      la sienne tant qu'elle reste visible ; une nouvelle reprend un emplacement libre.
 * EN — Gives a colour to each visible series of a chart group. An entity keeps its colour while
 *      it stays visible; a new one takes a free slot.
 */
function reserveColors(scope, names) {
  if (!seriesScopes.has(scope)) seriesScopes.set(scope, new Map());
  const slots = seriesScopes.get(scope);
  const visible = names.filter((name) => name !== SERIES_OTHER);
  const taken = new Set(visible.filter((name) => slots.has(name)).map((name) => slots.get(name)));
  visible.filter((name) => !slots.has(name)).forEach((name) => {
    for (let slot = 1; slot <= SERIES_SLOTS; slot++) {
      if (taken.has(slot)) continue;
      taken.add(slot);
      for (const [other, used] of slots) if (used === slot) slots.delete(other);
      slots.set(name, slot);
      break;
    }
  });
}

/**
 * FR — Variable CSS de la couleur d'une série dans son groupe de graphiques.
 * EN — CSS variable of a series colour within its chart group.
 */
function seriesColor(scope, name) {
  const slot = seriesScopes.get(scope)?.get(name);
  return slot ? `var(--series-${slot})` : "var(--series-other)";
}

/**
 * FR — Garde les séries les plus fortes et regroupe les autres dans « Autres ».
 * EN — Keeps the strongest series and folds the others into "Others".
 */
function foldSeries(items, limit = SERIES_SLOTS) {
  const sorted = [...items].filter((item) => item.value > 0).sort((a, b) => b.value - a.value);
  const kept = sorted.slice(0, limit);
  const rest = sorted.slice(limit).reduce((sum, item) => sum + item.value, 0);
  return rest > 0 ? [...kept, { label: SERIES_OTHER, value: rest }] : kept;
}

function svgNode(name, attributes = {}) {
  const node = document.createElementNS(SVG_NS, name);
  Object.entries(attributes).forEach(([key, value]) => node.setAttribute(key, value));
  return node;
}

function chartTip() {
  let tip = document.querySelector("#chart-tip");
  if (!tip) {
    tip = document.createElement("div");
    tip.id = "chart-tip";
    tip.className = "chart-tip hidden";
    document.body.append(tip);
  }
  return tip;
}

/**
 * FR — Affiche l'infobulle au survol d'une marque ; le contenu est du texte déjà échappé.
 * EN — Shows the tooltip while hovering a mark; the content is already escaped text.
 */
function bindTip(node, html) {
  node.addEventListener("mousemove", (e) => {
    const tip = chartTip();
    tip.innerHTML = html;
    tip.classList.remove("hidden");
    const flip = e.clientX + tip.offsetWidth + 20 > window.innerWidth;
    tip.style.left = `${flip ? e.clientX - tip.offsetWidth - 12 : e.clientX + 12}px`;
    tip.style.top = `${Math.max(8, e.clientY - tip.offsetHeight - 10)}px`;
  });
  node.addEventListener("mouseleave", () => chartTip().classList.add("hidden"));
}

function emptyChart(el, message) {
  el.innerHTML = `<div class="empty">${esc(message)}</div>`;
}

/**
 * FR — Anneau de répartition avec sa légende chiffrée, qui tient lieu de vue tabulaire.
 * EN — Share donut with its numeric legend, which doubles as the table view.
 */
function donutChart(el, items, { scope = "default", emptyMessage = "Aucune donnée", centerLabel = "total" } = {}) {
  const series = foldSeries(items);
  const total = series.reduce((sum, item) => sum + item.value, 0);
  if (!total) return emptyChart(el, emptyMessage);
  reserveColors(scope, series.map((item) => item.label));

  const size = 168, stroke = 26, radius = (size - stroke) / 2, center = size / 2;
  const circumference = 2 * Math.PI * radius;
  const gap = series.length > 1 ? 2 : 0;
  const svg = svgNode("svg", { viewBox: `0 0 ${size} ${size}`, class: "donut", role: "img", "aria-label": "Répartition de la consommation" });

  let offset = 0;
  series.forEach((item) => {
    const length = (item.value / total) * circumference;
    const arc = svgNode("circle", {
      cx: center, cy: center, r: radius, fill: "none", stroke: seriesColor(scope, item.label), "stroke-width": stroke,
      "stroke-dasharray": `${Math.max(1, length - gap)} ${circumference}`,
      "stroke-dashoffset": -offset, transform: `rotate(-90 ${center} ${center})`,
    });
    const share = ((item.value / total) * 100).toFixed(1);
    bindTip(arc, `<b>${esc(item.label)}</b><br>${fmtBytes(item.value)} · ${share} %`);
    svg.append(arc);
    offset += length;
  });
  const value = svgNode("text", { x: center, y: center - 2, class: "donut-value", "text-anchor": "middle" });
  value.textContent = fmtBytes(total);
  const label = svgNode("text", { x: center, y: center + 15, class: "donut-label", "text-anchor": "middle" });
  label.textContent = centerLabel;
  svg.append(value, label);

  const legend = series.map((item) => `<li><span class="sw" style="background:${seriesColor(scope, item.label)}"></span>
    <span class="legend-name" title="${esc(item.label)}">${esc(item.label)}</span>
    <span class="legend-num">${fmtBytes(item.value)} · ${((item.value / total) * 100).toFixed(0)} %</span></li>`).join("");
  el.innerHTML = `<div class="donut-wrap"><div class="donut-slot"></div><ul class="chart-legend">${legend}</ul></div>`;
  el.querySelector(".donut-slot").append(svg);
}

/**
 * FR — Barres empilées par jour. `rows` : `[{ day, app, rx, tx }]`, sur les `days` derniers jours.
 * EN — Stacked bars per day. `rows`: `[{ day, app, rx, tx }]`, over the last `days` days.
 */
function stackedDailyChart(el, rows, days, { scope = "default", emptyMessage = "Aucune donnée" } = {}) {
  const totals = new Map();
  rows.forEach((row) => totals.set(row.app, (totals.get(row.app) || 0) + row.rx + row.tx));
  // L'ordre d'empilement est celui de la période entière : il reste le même d'une colonne à l'autre.
  const order = foldSeries([...totals].map(([label, value]) => ({ label, value }))).map((item) => item.label);
  const kept = new Set(order);
  reserveColors(scope, order);

  const columns = [];
  for (let i = days - 1; i >= 0; i--) {
    const date = new Date();
    date.setDate(date.getDate() - i);
    columns.push({ key: date.toLocaleDateString("sv-SE"), label: date.toLocaleDateString("fr-FR", { day: "numeric", month: "short" }), parts: new Map() });
  }
  const byDay = new Map(columns.map((column) => [column.key, column]));
  rows.forEach((row) => {
    const column = byDay.get(row.day);
    if (!column) return;
    const name = kept.has(row.app) ? row.app : SERIES_OTHER;
    column.parts.set(name, (column.parts.get(name) || 0) + row.rx + row.tx);
  });
  const peak = Math.max(0, ...columns.map((c) => [...c.parts.values()].reduce((a, b) => a + b, 0)));
  if (!peak) return emptyChart(el, emptyMessage);

  const width = Math.max(320, el.clientWidth), height = 230;
  const pad = { l: 62, r: 6, t: 8, b: 24 };
  const max = niceMax(peak);
  const plotHeight = height - pad.t - pad.b, plotWidth = width - pad.l - pad.r;
  const svg = svgNode("svg", { width, height, role: "img", "aria-label": "Consommation quotidienne par application" });

  for (let i = 0; i <= 4; i++) {
    const y = Math.round(pad.t + plotHeight * (1 - i / 4)) + 0.5;
    svg.append(svgNode("line", { x1: pad.l, x2: width - pad.r, y1: y, y2: y, class: "chart-grid" }));
    const tick = svgNode("text", { x: pad.l - 8, y: y + 4, class: "chart-axis", "text-anchor": "end" });
    tick.textContent = fmtBytes((max * i) / 4);
    svg.append(tick);
  }
  const slotWidth = plotWidth / days;
  const barWidth = Math.min(26, slotWidth * 0.62);
  const labelEvery = slotWidth < 42 ? 2 : 1;
  columns.forEach((column, index) => {
    const x = pad.l + slotWidth * index + (slotWidth - barWidth) / 2;
    const parts = order.filter((name) => column.parts.has(name)).map((name) => [name, column.parts.get(name)]);
    let base = pad.t + plotHeight;
    parts.forEach(([name, value], partIndex) => {
      const barHeight = Math.max(1, (value / max) * plotHeight - (partIndex ? 2 : 0));
      base -= barHeight + (partIndex ? 2 : 0);
      const isTop = partIndex === parts.length - 1;
      const rect = svgNode("rect", { x, y: base, width: barWidth, height: barHeight, rx: isTop ? 4 : 0, fill: seriesColor(scope, name) });
      svg.append(rect);
    });
    const dayTotal = parts.reduce((sum, [, value]) => sum + value, 0);
    const detail = parts.map(([name, value]) => `${esc(name)} : ${fmtBytes(value)}`).join("<br>");
    const hit = svgNode("rect", { x: pad.l + slotWidth * index, y: pad.t, width: slotWidth, height: plotHeight, fill: "transparent" });
    bindTip(hit, `<b>${esc(column.label)} · ${fmtBytes(dayTotal)}</b>${detail ? `<br>${detail}` : ""}`);
    svg.append(hit);
    if (index % labelEvery === (days - 1) % labelEvery) {
      const label = svgNode("text", { x: pad.l + slotWidth * index + slotWidth / 2, y: height - 7, class: "chart-axis", "text-anchor": "middle" });
      label.textContent = column.label.split(" ")[0];
      svg.append(label);
    }
  });

  const legend = order.map((name) => `<span class="legend-item"><span class="sw" style="background:${seriesColor(scope, name)}"></span>${esc(name)}</span>`).join("");
  el.innerHTML = `<div class="chart-legend-row">${legend}</div>`;
  el.append(svg);
}

/**
 * FR — Carte de chaleur jour de la semaine × heure : moyenne par créneau, une seule teinte.
 * EN — Weekday × hour heatmap: average per slot, a single hue.
 */
function weekHeatmap(el, rows, { emptyMessage = "Aucune donnée" } = {}) {
  const weekdays = ["Lun", "Mar", "Mer", "Jeu", "Ven", "Sam", "Dim"];
  const sums = Array.from({ length: 7 }, () => new Array(24).fill(0));
  const counts = Array.from({ length: 7 }, () => new Array(24).fill(0));
  rows.forEach((row) => {
    const weekday = (new Date(`${row.day}T12:00:00`).getDay() + 6) % 7;
    sums[weekday][row.hour] += row.rx + row.tx;
    counts[weekday][row.hour] += 1;
  });
  const averages = sums.map((line, d) => line.map((value, h) => (counts[d][h] ? value / counts[d][h] : 0)));
  const peak = Math.max(...averages.flat());
  if (!peak) return emptyChart(el, emptyMessage);

  const grid = document.createElement("div");
  grid.className = "heatmap";
  grid.setAttribute("role", "img");
  grid.setAttribute("aria-label", "Consommation moyenne par jour de la semaine et par heure");
  grid.append(document.createElement("span"));
  for (let hour = 0; hour < 24; hour++) {
    const label = document.createElement("span");
    label.className = "heat-hour";
    label.textContent = hour % 6 === 0 ? `${hour} h` : "";
    grid.append(label);
  }
  averages.forEach((line, weekday) => {
    const name = document.createElement("span");
    name.className = "heat-day";
    name.textContent = weekdays[weekday];
    grid.append(name);
    line.forEach((value, hour) => {
      const cell = document.createElement("span");
      cell.className = "heat-cell";
      const level = value ? Math.ceil((value / peak) * 5) : 0;
      cell.dataset.level = level;
      bindTip(cell, `<b>${weekdays[weekday]}, ${hour} h</b><br>${value ? `${fmtBytes(value)} en moyenne` : "Aucune consommation"}`);
      grid.append(cell);
    });
  });
  const scale = [0, 1, 2, 3, 4, 5].map((level) => `<span class="heat-cell" data-level="${level}"></span>`).join("");
  el.innerHTML = `<div class="heat-scale muted small">Moins ${scale} Plus · maximum ${fmtBytes(peak)}</div>`;
  el.prepend(grid);
}

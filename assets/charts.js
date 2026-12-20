// Dependency-free inline SVG charts: smooth monotone-cubic line/area charts and sparklines
// with grid, axes, end markers and hover tips. No chart library, no external assets.

import { esc, isNum, spanSecs } from './format.js';

const PAD_L = 48;
const PAD_R = 14;
const PAD_T = 12;
const PAD_B = 24;

export function themeColor(name, fallback = '#5b9dff') {
  const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return value || fallback;
}

/** Shows the shared floating tooltip near a pointer or focused element. */
export function showTooltip(tip, html, clientX, clientY, owner = '', wide = false) {
  if (!tip) return;
  tip.innerHTML = html;
  tip.hidden = false;
  tip.classList.toggle('tip-wide', Boolean(wide));
  if (owner) tip.dataset.tipOwner = owner;
  else delete tip.dataset.tipOwner;
  const pad = 14;
  const left = Math.min(window.innerWidth - tip.offsetWidth - 8, clientX + pad);
  const top = Math.max(8, clientY - tip.offsetHeight - pad);
  tip.style.left = `${Math.max(8, left)}px`;
  tip.style.top = `${top}px`;
}

/** Hides the shared tooltip; with an owner, only when that owner is currently showing. */
export function hideTooltip(tip, owner = '') {
  if (!tip) return;
  if (owner && tip.dataset.tipOwner !== owner) return;
  tip.hidden = true;
  delete tip.dataset.tipOwner;
}

// The currently hovered or focused chart, remembered so a live state refresh can redraw its
// tooltip with the new values instead of leaving stale numbers on screen.
let activeChartTip = null;

/** Clears the active chart tooltip when its chart element disappeared (for example a view switch). */
export function pruneDetachedChartTooltip() {
  const active = activeChartTip;
  if (!active || !active.chartId) return;
  const present = [...document.querySelectorAll('[data-chart]')].some(
    (el) => el.dataset.chart === active.chartId,
  );
  if (present) return;
  hideTooltip(document.getElementById('tip'), active.owner);
  activeChartTip = null;
}

function niceStep(raw) {
  if (!(raw > 0) || !Number.isFinite(raw)) return 1;
  const exp = Math.floor(Math.log10(raw));
  const base = raw / 10 ** exp;
  const mult = base <= 1 ? 1 : base <= 2 ? 2 : base <= 2.5 ? 2.5 : base <= 5 ? 5 : 10;
  return mult * 10 ** exp;
}

function parseHex(hex) {
  const match = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(hex).trim());
  if (!match) return null;
  const body = match[1].length === 3 ? [...match[1]].map((c) => c + c).join('') : match[1];
  return [0, 2, 4].map((i) => parseInt(body.slice(i, i + 2), 16));
}

function mixHex(a, b, t) {
  const ca = parseHex(a);
  const cb = parseHex(b);
  if (!ca || !cb) return t < 0.5 ? a : b;
  const rgb = ca.map((v, i) => Math.round(v + (cb[i] - v) * t));
  return `#${rgb.map((v) => v.toString(16).padStart(2, '0')).join('')}`;
}

function colorGap(a, b) {
  const ca = parseHex(a);
  const cb = parseHex(b);
  if (!ca || !cb) return Infinity;
  return Math.hypot(ca[0] - cb[0], ca[1] - cb[1], ca[2] - cb[2]);
}

// Pick the warm average colour unless the chart already uses a colour too close to it;
// then use the contrasting average accent so the dashed overlay stays readable.
export function pickAverageColor(seriesColors, primary, alt, minGap = 95) {
  const gaps = (seriesColors || []).map((color) => colorGap(color, primary));
  if (!gaps.length) return primary;
  return Math.min(...gaps) < minGap ? alt : primary;
}

// Piecewise-linear colour for a value across sorted `stops: [{ value, color }]`.
function colorAtValue(stops, value) {
  if (!stops?.length) return null;
  const ordered = [...stops].sort((a, b) => a.value - b.value);
  if (value <= ordered[0].value) return ordered[0].color;
  const last = ordered[ordered.length - 1];
  if (value >= last.value) return last.color;
  for (let i = 0; i < ordered.length - 1; i += 1) {
    const lo = ordered[i];
    const hi = ordered[i + 1];
    if (value >= lo.value && value <= hi.value) {
      const ratio = hi.value === lo.value ? 0 : (value - lo.value) / (hi.value - lo.value);
      return mixHex(lo.color, hi.color, ratio);
    }
  }
  return last.color;
}

/**
 * Monotone cubic Hermite path (Fritsch-Carlson). Smooth but never overshoots the data, so
 * throughput, queue and latency lines cannot dip below zero or invent peaks between samples.
 * `points` are [x, y] pairs in ascending x order.
 */
function monotoneTangents(points) {
  const n = points.length;
  if (n === 0) return [];
  if (n === 1) return [0];
  const h = [];
  const d = [];
  for (let i = 0; i < n - 1; i += 1) {
    h.push(points[i + 1][0] - points[i][0]);
    d.push((points[i + 1][1] - points[i][1]) / h[i]);
  }
  const m = new Array(n).fill(0);
  m[0] = d[0];
  m[n - 1] = d[n - 2];
  for (let i = 1; i < n - 1; i += 1) {
    if (d[i - 1] === 0 || d[i] === 0 || Math.sign(d[i - 1]) !== Math.sign(d[i])) {
      m[i] = 0;
    } else {
      const w1 = 2 * h[i] + h[i - 1];
      const w2 = h[i] + 2 * h[i - 1];
      m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
    }
  }
  // Fritsch-Carlson clamp: keep each tangent from overshooting its adjacent secants.
  for (let i = 0; i < n - 1; i += 1) {
    if (d[i] === 0) {
      m[i] = 0;
      m[i + 1] = 0;
      continue;
    }
    const a = m[i] / d[i];
    const b = m[i + 1] / d[i];
    const radius = a * a + b * b;
    if (radius > 9) {
      const t = 3 / Math.sqrt(radius);
      m[i] = t * a * d[i];
      m[i + 1] = t * b * d[i];
    }
  }
  return m;
}

function pointText(point) {
  return `${point[0].toFixed(1)},${point[1].toFixed(1)}`;
}

function cubicTo(from, to, fromSlope, toSlope) {
  const step = (to[0] - from[0]) / 3;
  const c1 = `${(from[0] + step).toFixed(1)},${(from[1] + fromSlope * step).toFixed(1)}`;
  const c2 = `${(to[0] - step).toFixed(1)},${(to[1] - toSlope * step).toFixed(1)}`;
  return `C${c1} ${c2} ${pointText(to)}`;
}

function pathWithTangents(points, tangents) {
  if (!points.length) return '';
  let path = `M${pointText(points[0])}`;
  for (let i = 0; i < points.length - 1; i += 1) {
    path += cubicTo(points[i], points[i + 1], tangents[i], tangents[i + 1]);
  }
  return path;
}

export function smoothPath(points) {
  const n = points.length;
  if (n === 0) return '';
  if (n === 1) return `M${pointText(points[0])}`;
  if (n === 2) return `M${pointText(points[0])}L${pointText(points[1])}`;
  return pathWithTangents(points, monotoneTangents(points));
}

// Splits a series into contiguous runs of finite values, preserving gaps for missing samples.
// Exported so the gap behaviour can be tested without a DOM.
export function finiteSegments(values) {
  const out = [];
  let current = [];
  (values || []).forEach((v, j) => {
    if (isNum(v)) {
      current.push([j, v]);
    } else if (current.length) {
      out.push(current);
      current = [];
    }
  });
  if (current.length) out.push(current);
  return out;
}

// Maps finite samples to screen points, returning contiguous runs and bridges across gaps.
// The runs and bridges share one monotone tangent field so a gap continues the curve smoothly
// instead of meeting it at a sharp angle. Bridges are still drawn dashed to show missing samples.
export function chartCurves(values, offset, x, y) {
  const segments = finiteSegments(values).map((segment) =>
    segment.map(([index, value]) => [x(offset + index), y(value)]),
  );
  const bridges = [];
  for (let index = 1; index < segments.length; index += 1) {
    const previous = segments[index - 1];
    const next = segments[index];
    bridges.push([previous[previous.length - 1], next[0]]);
  }
  const points = [];
  const starts = segments.map((segment) => {
    const start = points.length;
    points.push(...segment);
    return start;
  });
  const tangents = monotoneTangents(points);
  const solidPaths = segments.map((segment, index) =>
    pathWithTangents(segment, tangents.slice(starts[index], starts[index] + segment.length)),
  );
  const bridgePaths = [];
  for (let index = 1; index < segments.length; index += 1) {
    const fromIndex = starts[index - 1] + segments[index - 1].length - 1;
    const toIndex = starts[index];
    const from = points[fromIndex];
    const to = points[toIndex];
    bridgePaths.push(`M${pointText(from)}${cubicTo(from, to, tangents[fromIndex], tangents[toIndex])}`);
  }
  return { segments, bridges, solidPaths, bridgePaths };
}

// Smooth path through every finite sample in order, connecting across missing bins.
// Used for the moving-average overlay: a trend line should stay continuous even when a window
// has no raw samples to average, while still ignoring bins with no finite average at all.
export function connectedPath(values, offset, x, y) {
  const points = [];
  (values || []).forEach((value, index) => {
    if (isNum(value)) points.push([x(offset + index), y(value)]);
  });
  return smoothPath(points);
}

// Geometry only: contiguous finite screen-point runs and the endpoint pair for each gap.
export function chartRuns(values, offset, x, y) {
  const { segments, bridges } = chartCurves(values, offset, x, y);
  return { segments, bridges };
}

// Fixed left/centre/right time ticks for a history chart window. Positions are constant
// fractions of the plot, so labels do not drift while the history buffer fills or scrolls.
export function timeAxisTicks(windowSecs) {
  const span = isNum(windowSecs) && windowSecs > 0 ? windowSecs : 0;
  return [0, 0.5, 1].map((fraction) => {
    const ageSecs = (1 - fraction) * span;
    return {
      fraction,
      ageSecs,
      label: fraction === 1 ? 'now' : `-${spanSecs(ageSecs)}`,
      anchor: fraction === 0 ? 'start' : fraction === 1 ? 'end' : 'middle',
    };
  });
}

// Number of visible bins in the trailing moving-average overlay. Target 10% of the visible
// time span using the chart's own time step (bins are already server-side averages), falling
// back to 10% of the points for sequence-based probe charts. Both use at least 7 points so the
// overlay reads as a trend instead of hugging or merely lagging the raw line (a 3-point window
// on sparse probe sequences is essentially the raw curve shifted by a sample or two), and the
// window never exceeds the number of points actually shown.
export function averageWindowSize(len, windowSecs = null, stepSecs = null) {
  const count = Number.isFinite(len) ? Math.max(0, Math.floor(len)) : 0;
  if (count <= 1) return count;
  const byTime =
    isNum(windowSecs) && isNum(stepSecs) && windowSecs > 0 && stepSecs > 0
      ? Math.round((windowSecs * 0.1) / stepSecs)
      : 0;
  const target = Math.max(7, byTime > 0 ? byTime : Math.round(count * 0.1));
  return Math.min(count, target);
}

// Trailing moving average over finite samples; gaps with no finite samples stay null so the
// average line remains honest and never treats missing data as zero. O(n) with prefix sums of
// finite values and counts.
export function movingAverage(values, windowSize = 5) {
  const list = values || [];
  const n = list.length;
  if (!n) return [];
  const size = Math.max(1, Math.floor(windowSize || 1));
  const sums = new Float64Array(n + 1);
  const counts = new Int32Array(n + 1);
  for (let i = 0; i < n; i += 1) {
    const finite = isNum(list[i]);
    sums[i + 1] = sums[i] + (finite ? list[i] : 0);
    counts[i + 1] = counts[i] + (finite ? 1 : 0);
  }
  const out = new Array(n).fill(null);
  for (let i = 0; i < n; i += 1) {
    const lo = Math.max(0, i - size + 1);
    const hi = i + 1;
    const count = counts[hi] - counts[lo];
    if (count > 0) out[i] = (sums[hi] - sums[lo]) / count;
  }
  return out;
}

function emptyChart(el, text) {
  el.innerHTML = `<div class="chart-empty">${esc(text)}</div>`;
}

/**
 * Renders a line/area chart into `el`.
 * opts: { series: [{ name, values, color, dashed? }], height, format, includeZero, area, empty,
 *         sampleSecs, windowSecs, showAverage, averageWindow, yTicks, yMin, yMax, xLabels,
 *         valueStops }
 *
 * `valueStops` ([{ value, color }]) paints the line (and first series area, markers and dots)
 * with a vertical value gradient, e.g. green at 0% through amber at 50% to red at 100%.
 */
function defaultChartHeight() {
  if (typeof window === 'undefined') return 140;
  if (window.matchMedia('(min-width: 1081px) and (max-height: 790px)').matches) return 124;
  if (window.matchMedia('(min-width: 1081px) and (max-height: 840px)').matches) return 134;
  return 140;
}

export function renderChart(el, opts) {
  const {
    series = [],
    height = defaultChartHeight(),
    format = (v) => Number(v).toFixed(0),
    includeZero = true,
    area = false,
    empty = 'waiting for samples…',
    sampleSecs = null,
    windowSecs = null,
    showAverage = false,
    averageWindow = null,
    yTicks = 4,
    yMin = null,
    yMax = null,
    xLabels = null,
    valueStops = null,
  } = opts;
  const specs = series.map((s) => ({ ...s, color: s.color || themeColor('--accent') }));
  const chartId = el.dataset?.chart || '';
  const owner = chartId ? `chart:${chartId}` : '';
  const tip = document.getElementById('tip');
  const prior = chartId && activeChartTip?.chartId === chartId ? activeChartTip : null;
  const len = specs.reduce((max, s) => Math.max(max, s.values.length), 0);
  let min = includeZero ? 0 : Infinity;
  let max = -Infinity;
  for (const s of specs) {
    for (const v of s.values) {
      if (!isNum(v)) continue;
      if (v < min) min = v;
      if (v > max) max = v;
    }
  }
  if (!Number.isFinite(max)) {
    emptyChart(el, empty);
    if (prior) {
      hideTooltip(tip, owner);
      if (activeChartTip === prior) activeChartTip = null;
    }
    return;
  }
  if (!Number.isFinite(min)) min = 0;
  if (isNum(yMin)) min = yMin;
  if (isNum(yMax)) max = Math.max(max, yMax);
  if (min === max) {
    if (max === 0) max = 1;
    else if (!includeZero) {
      min -= Math.abs(max) * 0.1 || 1;
      max += Math.abs(max) * 0.1 || 1;
    } else max += Math.abs(max) * 0.1 || 1;
  }
  const step = niceStep((max - min) / yTicks);
  min = includeZero ? Math.min(0, Math.floor(min / step) * step) : Math.floor(min / step) * step;
  max = Math.ceil(max / step) * step;
  if (max === min) max = min + step;

  const width = Math.max(260, Math.floor(el.clientWidth || 640));
  const plotW = width - PAD_L - PAD_R;
  const plotH = height - PAD_T - PAD_B;
  const x = (i) => PAD_L + (len === 1 ? plotW / 2 : (i / (len - 1)) * plotW);
  const y = (v) => PAD_T + (1 - (v - min) / (max - min)) * plotH;
  const baseY = y(Math.max(min, 0));
  const grid = themeColor('--border');
  const muted = themeColor('--muted');
  const surface = themeColor('--surface', '#111827');
  const uid = Math.random().toString(36).slice(2, 8);
  const parts = [];
  // Map value stops onto the vertical gradient range (top = PAD_T, bottom = PAD_T + plotH).
  const colorStops = Array.isArray(valueStops) && valueStops.length >= 2
    ? valueStops
        .map((stop) => ({
          offset: Math.max(0, Math.min(1, (y(stop.value) - PAD_T) / plotH)),
          color: stop.color,
        }))
        .sort((a, b) => a.offset - b.offset)
    : null;
  for (let tick = min; tick <= max + step * 0.001; tick += step) {
    const ty = y(tick);
    parts.push(
      `<line x1="${PAD_L}" y1="${ty.toFixed(1)}" x2="${width - PAD_R}" y2="${ty.toFixed(1)}" stroke="${grid}" stroke-width="1" stroke-dasharray="${tick === min ? '' : '2 4'}"/>`,
      `<text x="${PAD_L - 8}" y="${(ty + 3.5).toFixed(1)}" text-anchor="end" fill="${muted}" font-size="11">${esc(format(tick))}</text>`,
    );
  }

  const spanSecsValue = isNum(windowSecs)
    ? windowSecs
    : sampleSecs && len > 1
      ? (len - 1) * sampleSecs
      : null;
  if (spanSecsValue != null) {
    for (const tick of timeAxisTicks(spanSecsValue)) {
      const tx = PAD_L + tick.fraction * plotW;
      parts.push(
        `<text x="${tx.toFixed(1)}" y="${height - 6}" text-anchor="${tick.anchor}" fill="${muted}" font-size="11">${esc(tick.label)}</text>`,
      );
    }
  } else {
    const tickIndexes = len === 1 ? [0] : [...new Set([0, Math.floor((len - 1) / 2), len - 1])];
    for (const i of tickIndexes) {
      const label = xLabels ? xLabels(i, len) : `#${i + 1}`;
      const anchor = i === 0 ? 'start' : i === len - 1 ? 'end' : 'middle';
      parts.push(
        `<text x="${x(i).toFixed(1)}" y="${height - 6}" text-anchor="${anchor}" fill="${muted}" font-size="11">${esc(label)}</text>`,
      );
    }
  }

  if (colorStops) {
    const gradient = (id, opacity) =>
      `<linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="0" y1="${PAD_T}" x2="0" y2="${PAD_T + plotH}">` +
      colorStops
        .map(
          (stop) =>
            `<stop offset="${(stop.offset * 100).toFixed(1)}%" stop-color="${stop.color}" stop-opacity="${opacity}"/>`,
        )
        .join('') +
      `</linearGradient>`;
    const defs = `<defs>${gradient(`stroke-${uid}`, 1)}${area ? gradient(`fill-${uid}`, 0.18) : ''}</defs>`;
    parts.push(defs);
  } else if (area) {
    parts.push(
      `<defs><linearGradient id="fill-${uid}" x1="0" y1="0" x2="0" y2="1">` +
        `<stop offset="0%" stop-color="${specs[0].color}" stop-opacity="0.30"/>` +
        `<stop offset="100%" stop-color="${specs[0].color}" stop-opacity="0.02"/>` +
        `</linearGradient></defs>`,
    );
  }

  const avgSize =
    isNum(averageWindow) && averageWindow > 1
      ? Math.floor(averageWindow)
      : averageWindowSize(len, windowSecs, sampleSecs);
  const averages = showAverage ? specs.map((s) => movingAverage(s.values, avgSize)) : null;
  const averageColor = pickAverageColor(
    [...specs.map((s) => s.color), ...(colorStops ? colorStops.map((stop) => stop.color) : [])],
    themeColor('--avg', '#facc15'),
    themeColor('--avg-alt', '#7dd3fc'),
  );

  specs.forEach((s, index) => {
    const offset = len - s.values.length;
    const { segments, solidPaths, bridgePaths } = chartCurves(s.values, offset, x, y);
    const paint = colorStops ? `url(#stroke-${uid})` : s.color;
    for (const line of bridgePaths) {
      parts.push(
        `<path class="gap-bridge" d="${line}" fill="none" stroke="${paint}" stroke-width="1.75" stroke-dasharray="4 5" stroke-linecap="round" opacity="0.6"/>`,
      );
    }
    segments.forEach((segment, segmentIndex) => {
      const line = solidPaths[segmentIndex];
      if (!line) return;
      if (area && index === 0 && segment.length > 1) {
        const first = segment[0];
        const last = segment[segment.length - 1];
        parts.push(
          `<path d="${line}L${last[0].toFixed(1)},${baseY.toFixed(1)}L${first[0].toFixed(1)},${baseY.toFixed(1)}Z" fill="url(#fill-${uid})"/>`,
        );
      }
      parts.push(
        `<path d="${line}" fill="none" stroke="${paint}" stroke-width="2.25" stroke-linejoin="round" stroke-linecap="round"${s.dashed ? ' stroke-dasharray="5 4"' : ''}/>`,
      );
      const [lx, ly] = segment[segment.length - 1];
      if (segment.length === 1) {
        parts.push(
          `<circle cx="${lx.toFixed(1)}" cy="${ly.toFixed(1)}" r="7" fill="${paint}" opacity="0.18"/>`,
        );
      }
      parts.push(
        `<circle cx="${lx.toFixed(1)}" cy="${ly.toFixed(1)}" r="${segment.length === 1 ? '4.2' : '3.2'}" fill="${paint}" stroke="${surface}" stroke-width="1.6"/>`,
      );
    });
    if (averages) {
      const finite = averages[index].filter(isNum).length;
      if (finite >= 2) {
        const line = connectedPath(averages[index], offset, x, y);
        parts.push(
          `<path class="avg-line" d="${line}" fill="none" stroke="${averageColor}" stroke-width="1.6" stroke-dasharray="6 4" stroke-linejoin="round" stroke-linecap="round" opacity="0.9"/>`,
        );
      }
    }
  });

  parts.push(
    `<line class="guide" x1="0" x2="0" y1="${PAD_T}" y2="${PAD_T + plotH}" stroke="${muted}" stroke-width="1" stroke-dasharray="3 3" visibility="hidden"/>`,
    `<g class="hover-dots"></g>`,
  );

  const summary = specs
    .map((s) => {
      const finite = s.values.filter(isNum);
      if (!finite.length) return `${s.name}: no samples`;
      const latest = format(finite[finite.length - 1]);
      const low = format(Math.min(...finite));
      const high = format(Math.max(...finite));
      return `${s.name}: latest ${latest}, min ${low}, max ${high}`;
    })
    .join('; ');

  el.innerHTML =
    `<svg viewBox="0 0 ${width} ${height}" role="img" tabindex="0" aria-label="${esc(summary || 'chart')}">${parts.join('')}</svg>` +
    '<div class="sr-only" aria-live="polite"></div>';

  const svg = el.querySelector('svg');
  const guide = svg.querySelector('.guide');
  const dots = svg.querySelector('.hover-dots');
  const live = el.querySelector('.sr-only');
  let activeIndex = prior ? Math.max(0, Math.min(len - 1, prior.index)) : len - 1;

  const remember = (mode, clientX = null, clientY = null) => {
    if (!chartId) return;
    activeChartTip = { chartId, owner, mode, index: activeIndex, clientX, clientY };
  };

  const axisLabel = (index) => {
    if (xLabels) return xLabels(index, len);
    if (spanSecsValue != null) {
      if (len <= 1 || index === len - 1) return 'now';
      return `${spanSecs(((len - 1 - index) / (len - 1)) * spanSecsValue)} ago`;
    }
    return `sample ${index + 1}`;
  };

  const hideTip = () => {
    guide.setAttribute('visibility', 'hidden');
    dots.innerHTML = '';
    hideTooltip(tip, owner);
  };

  const showAt = (index, clientX, clientY) => {
    const gx = x(index);
    guide.setAttribute('x1', gx);
    guide.setAttribute('x2', gx);
    guide.setAttribute('visibility', 'visible');
    const rows = [];
    const circles = [];
    const spoken = [];
    specs.forEach((s, specIndex) => {
      const offset = len - s.values.length;
      const v = s.values[index - offset];
      if (!isNum(v)) return;
      const dot = colorStops ? `url(#stroke-${uid})` : s.color;
      const swatch = colorStops ? colorAtValue(valueStops, v) || s.color : s.color;
      circles.push(
        `<circle cx="${gx.toFixed(1)}" cy="${y(v).toFixed(1)}" r="4" fill="${dot}" stroke="${surface}" stroke-width="2"/>`,
      );
      rows.push(
        `<div class="tip-row"><span class="swatch" style="background:${swatch}"></span><span class="tip-name">${esc(s.name)}</span><span class="tip-val">${esc(format(v))}</span></div>`,
      );
      spoken.push(`${s.name} ${format(v)}`);
      const avg = averages ? averages[specIndex][index - offset] : null;
      if (averages && isNum(avg)) {
        rows.push(
          `<div class="tip-row tip-row-avg"><span class="swatch" style="background:${averageColor}"></span><span class="tip-name">${esc(s.name)} avg</span><span class="tip-val">${esc(format(avg))}</span></div>`,
        );
      }
    });
    dots.innerHTML = circles.join('');
    const label = axisLabel(index);
    if (live) live.textContent = `${label}: ${spoken.join(', ')}`;
    if (!tip) return;
    if (!rows.length) {
      hideTooltip(tip, owner);
      return;
    }
    showTooltip(tip, `<div class="tip-head">${esc(label)}</div>${rows.join('')}`, clientX, clientY, owner);
  };

  const showFocused = () => {
    const rect = svg.getBoundingClientRect();
    const gx = x(activeIndex);
    showAt(
      activeIndex,
      rect.left + (gx / width) * rect.width,
      rect.top + (PAD_T / height) * rect.height + 24,
    );
  };

  svg.addEventListener('pointermove', (event) => {
    if (!svg.isConnected) return;
    const rect = svg.getBoundingClientRect();
    if (!rect.width) return;
    const sx = ((event.clientX - rect.left) / rect.width) * width;
    const ratio = len === 1 ? 0.5 : (sx - PAD_L) / plotW;
    activeIndex = Math.max(0, Math.min(len - 1, Math.round(ratio * (len - 1))));
    remember('pointer', event.clientX, event.clientY);
    showAt(activeIndex, event.clientX, event.clientY);
  });
  svg.addEventListener('pointerleave', () => {
    if (!svg.isConnected) return;
    hideTip();
    if (activeChartTip?.owner === owner && activeChartTip.mode === 'pointer') activeChartTip = null;
  });
  svg.addEventListener('focus', () => {
    if (!svg.isConnected) return;
    remember('focus');
    showFocused();
  });
  svg.addEventListener('blur', () => {
    if (!svg.isConnected) return;
    hideTip();
    if (activeChartTip?.owner === owner && activeChartTip.mode === 'focus') activeChartTip = null;
  });
  svg.addEventListener('keydown', (event) => {
    if (!svg.isConnected) return;
    let next = activeIndex;
    if (event.key === 'ArrowLeft') next = Math.max(0, activeIndex - 1);
    else if (event.key === 'ArrowRight') next = Math.min(len - 1, activeIndex + 1);
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = len - 1;
    else if (event.key === 'PageUp') next = Math.max(0, activeIndex - 10);
    else if (event.key === 'PageDown') next = Math.min(len - 1, activeIndex + 10);
    else return;
    event.preventDefault();
    activeIndex = next;
    remember('focus');
    showFocused();
  });

  if (prior) {
    if (prior.mode === 'pointer' && Number.isFinite(prior.clientX) && Number.isFinite(prior.clientY)) {
      const target = document.elementFromPoint(prior.clientX, prior.clientY);
      if (target && (target === svg || svg.contains(target))) {
        const rect = svg.getBoundingClientRect();
        if (rect.width) {
          const sx = ((prior.clientX - rect.left) / rect.width) * width;
          const ratio = len === 1 ? 0.5 : (sx - PAD_L) / plotW;
          activeIndex = Math.max(0, Math.min(len - 1, Math.round(ratio * (len - 1))));
          remember('pointer', prior.clientX, prior.clientY);
          showAt(activeIndex, prior.clientX, prior.clientY);
        }
      } else {
        if (activeChartTip === prior) activeChartTip = null;
        hideTooltip(tip, owner);
      }
    } else if (prior.mode === 'focus') {
      remember('focus');
      showFocused();
    }
  }
}

/**
 * Compact smooth area sparkline for vital tiles and inspector summaries.
 * opts: { values, color, height, format, area }
 */
export function renderSparkline(el, opts) {
  const { values = [], color = themeColor('--accent'), format = (v) => Number(v).toFixed(1), area = true } = opts;
  const height = opts.height || Math.max(1, Math.round(el.clientHeight || 40));
  const finite = values.map((v, i) => [i, v]).filter(([, v]) => isNum(v));
  if (!finite.length) {
    el.innerHTML = '<div class="spark-empty" aria-hidden="true"></div>';
    return;
  }
  const width = Math.max(72, Math.floor(el.clientWidth || 160));
  const pad = 5;
  let min = Math.min(...finite.map(([, v]) => v));
  let max = Math.max(...finite.map(([, v]) => v));
  if (min === max) {
    if (min === 0) max = 1;
    else {
      min -= Math.abs(min) * 0.1;
      max += Math.abs(max) * 0.1;
    }
  } else {
    const span = max - min;
    min -= span * 0.12;
    max += span * 0.12;
  }
  const x = (i) => pad + (values.length === 1 ? (width - pad * 2) / 2 : (i / (values.length - 1)) * (width - pad * 2));
  const y = (v) => pad + (1 - (v - min) / (max - min)) * (height - pad * 2);
  const uid = Math.random().toString(36).slice(2, 8);
  const { segments, solidPaths, bridgePaths } = chartCurves(values, 0, x, y);
  const parts = [];
  if (area) {
    parts.push(
      `<defs><linearGradient id="spark-${uid}" x1="0" y1="0" x2="0" y2="1">` +
        `<stop offset="0%" stop-color="${color}" stop-opacity="0.26"/>` +
        `<stop offset="100%" stop-color="${color}" stop-opacity="0"/>` +
        `</linearGradient></defs>`,
    );
  }
  for (const line of bridgePaths) {
    parts.push(
      `<path class="gap-bridge" d="${line}" fill="none" stroke="${color}" stroke-width="1.5" stroke-dasharray="3 4" stroke-linecap="round" opacity="0.55"/>`,
    );
  }
  segments.forEach((segment, segmentIndex) => {
    const line = solidPaths[segmentIndex];
    if (!line) return;
    if (area && segment.length > 1) {
      const first = segment[0];
      const last = segment[segment.length - 1];
      parts.push(
        `<path d="${line}L${last[0].toFixed(1)},${height.toFixed(1)}L${first[0].toFixed(1)},${height.toFixed(1)}Z" fill="url(#spark-${uid})"/>`,
      );
    }
    parts.push(`<path d="${line}" fill="none" stroke="${color}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>`);
    const [lx, ly] = segment[segment.length - 1];
    parts.push(
      `<circle cx="${lx.toFixed(1)}" cy="${ly.toFixed(1)}" r="${segment.length === 1 ? '3.4' : '2.8'}" fill="${color}"/>`,
    );
  });
  el.innerHTML = `<svg viewBox="0 0 ${width} ${height}" role="img" aria-label="sparkline, latest ${esc(format(finite[finite.length - 1][1]))}">${parts.join('')}</svg>`;
}

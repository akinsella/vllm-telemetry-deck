// Shared view primitives: snapshot helpers, cards, facts, ring gauges, vital tiles, latency
// spectra and small helpers exported for the view templates and the inspector drawer.

import { count, durationSecs, esc, isNum, num, pct, windowLabel } from './format.js';
import { icon } from './icons.js';

const REASONS = ['stop', 'length', 'abort', 'error', 'repetition'];
const REASON_TONE = { stop: 'ok', length: 'accent', abort: 'warn', error: 'err', repetition: 'spec' };

// ---------------------------------------------------------------- snapshot helpers

export function finishedTotal(s) {
  return Object.values(s.finished || {}).reduce((sum, value) => sum + (isNum(value) ? value : 0), 0);
}

export function prefixHitRate(s) {
  if (!isNum(s.prefix_queries_total) || !isNum(s.prefix_hits_total) || s.prefix_queries_total <= 0) return null;
  return Math.max(0, Math.min(1, s.prefix_hits_total / s.prefix_queries_total));
}

export function specAcceptance(s) {
  if (!isNum(s.spec_draft_tokens_total) || !isNum(s.spec_accepted_tokens_total) || s.spec_draft_tokens_total <= 0) return null;
  return Math.max(0, Math.min(1, s.spec_accepted_tokens_total / s.spec_draft_tokens_total));
}

// Accepted draft tokens per draft step. vLLM also reports bonus-token-inclusive
// acceptance length (1 + this value); labels must say the bonus token is excluded.
export function specMeanAccepted(s) {
  return isNum(s.spec_drafts_total) && isNum(s.spec_accepted_tokens_total) && s.spec_drafts_total > 0
    ? s.spec_accepted_tokens_total / s.spec_drafts_total
    : null;
}

export function specDraftLength(s) {
  return isNum(s.spec_drafts_total) && isNum(s.spec_draft_tokens_total) && s.spec_drafts_total > 0
    ? s.spec_draft_tokens_total / s.spec_drafts_total
    : null;
}

export function serverErrorRate(s) {
  const total = finishedTotal(s);
  const errors = isNum(s.finished?.error) ? s.finished.error : 0;
  return total > 0 ? errors / total : null;
}

export function cachePreFillShare(s) {
  if (!isNum(s.cached_prefill_tokens_total) || !isNum(s.prefill_tokens_total) || s.prefill_tokens_total <= 0) return null;
  return Math.max(0, Math.min(1, s.cached_prefill_tokens_total / s.prefill_tokens_total));
}

export function reasonTone(reason) {
  return Object.prototype.hasOwnProperty.call(REASON_TONE, reason) ? REASON_TONE[reason] : 'muted';
}

// Shared severity thresholds so tiles, rings, inspectors and the Signals feed agree.
export const SEVERITY = Object.freeze({
  kvHigh: 0.85,
  kvWarn: 0.7,
  concurrencyHigh: 0.9,
  concurrencyWarn: 0.7,
  prefixGood: 0.5,
  prefixWarn: 0.25,
  specGood: 0.5,
  specWarn: 0.25,
});

export function kvTone(value, healthy = 'ok') {
  if (!isNum(value)) return healthy;
  if (value >= SEVERITY.kvHigh) return 'err';
  if (value >= SEVERITY.kvWarn) return 'warn';
  return healthy;
}

export function concurrencyTone(ratio) {
  if (!isNum(ratio)) return 'decode';
  if (ratio >= SEVERITY.concurrencyHigh) return 'err';
  if (ratio >= SEVERITY.concurrencyWarn) return 'warn';
  return 'decode';
}

export function prefixTone(hit, fallback = 'muted') {
  if (!isNum(hit)) return fallback;
  if (hit >= SEVERITY.prefixGood) return 'ok';
  if (hit >= SEVERITY.prefixWarn) return 'warn';
  return 'err';
}

export function specTone(acceptance) {
  if (!isNum(acceptance)) return 'muted';
  if (acceptance >= SEVERITY.specGood) return 'ok';
  if (acceptance >= SEVERITY.specWarn) return 'warn';
  return 'err';
}

// Poll-health chart tone from the trailing poll-failure percentages (0..100 scale).
// Green when the recent points are all zero, amber as soon as any recent point shows errors,
// and red once their average reaches 10% (the same threshold as the Poll failures vital).
export const POLL_HEALTH_WINDOW = 5;
export const POLL_HEALTH_RED_PCT = 10;
export function pollHealthTone(values, windowSize = POLL_HEALTH_WINDOW) {
  const finite = (Array.isArray(values) ? values : []).filter(isNum);
  if (!finite.length) return 'muted';
  const size = Math.max(1, Math.floor(windowSize || 1));
  const recent = finite.slice(-size);
  const average = recent.reduce((sum, value) => sum + value, 0) / recent.length;
  if (average <= 0) return 'ok';
  if (average >= POLL_HEALTH_RED_PCT) return 'err';
  return 'warn';
}

export function orderedReasons(finished) {
  const extra = Object.keys(finished || {})
    .filter((k) => !REASONS.includes(k))
    .sort();
  return [...REASONS, ...extra].filter((k) => isNum(finished?.[k]) && finished[k] > 0);
}

export function hist(state, key) {
  const values = state.history?.[key];
  return Array.isArray(values) ? values : [];
}

export function lastFinite(values) {
  for (let i = values.length - 1; i >= 0; i -= 1) if (isNum(values[i])) return values[i];
  return null;
}

export function finiteCount(values) {
  let total = 0;
  for (const value of values || []) if (isNum(value)) total += 1;
  return total;
}

export function peakOf(values) {
  const finite = values.filter(isNum);
  return finite.length ? Math.max(...finite) : null;
}

export function latencySourceLabel(state, source) {
  if (source === 'cumulative') return 'cumulative';
  if (source === 'recent') return `last ${windowLabel(state?.recent?.window_ms ?? 60_000)}`;
  return 'last interval';
}

export function latencySourceName(state, source) {
  const label = latencySourceLabel(state, source);
  return label.charAt(0).toUpperCase() + label.slice(1);
}

export function pickPercentiles(state, key, source) {
  if (source === 'cumulative') return state.cumulative?.[key] || null;
  if (source === 'recent') return state.recent?.[key] || null;
  return state.interval?.[key] || null;
}

/**
 * Resolves a signal's percentiles for the selected source. Sources are never mixed: a quiet
 * interval stays empty on the interval source instead of swapping in cumulative lifetime values
 * (the rolling recent source smooths sparse traffic on its own).
 */
export function resolvePercentiles(state, key, source) {
  const normalized = source === 'cumulative' ? 'cumulative' : source === 'recent' ? 'recent' : 'interval';
  const p = pickPercentiles(state, key, normalized);
  return p ? { p, source: normalized } : null;
}

// ---------------------------------------------------------------- small components

export function pill(html, tone = 'muted') {
  return `<span class="pill tone-${tone}">${html}</span>`;
}

export function card({ kicker = '', title = '', sub = '', actions = '', body = '', cls = '' }) {
  const head =
    kicker || title || actions
      ? `<header class="card-head"><div class="card-heading">${kicker ? `<span class="kicker">${kicker}</span>` : ''}${title ? `<h2 class="card-title">${title}</h2>` : ''}${sub ? `<p class="card-sub">${sub}</p>` : ''}</div>${actions ? `<div class="card-actions">${actions}</div>` : ''}</header>`
      : '';
  return `<article class="card ${cls}">${head}<div class="card-body">${body}</div></article>`;
}

export function fact(label, valueHtml, subHtml = '', tone = '') {
  return `<div class="fact"><span class="fact-label">${esc(label)}</span><strong class="fact-value${tone ? ` c-${tone}` : ''}">${valueHtml}</strong>${subHtml ? `<span class="fact-sub">${subHtml}</span>` : ''}</div>`;
}

export function factGrid(items, cls = '') {
  return `<div class="fact-grid ${cls}">${items.map((item) => fact(item[0], item[1], item[2] || '', item[3] || '')).join('')}</div>`;
}

// Error note clamped to two lines; the full message is shown in a popover on hover or focus.
export function errorNote(text, { prefix = '', key = 'error' } = {}) {
  const full = `${prefix}${text}`;
  return (
    `<button type="button" class="error-note" data-note-key="${esc(key)}" data-note-tip="${esc(full)}" aria-label="${esc(full)}">` +
    icon('alert', 14) +
    `<span class="error-note-text">${esc(prefix)}${esc(text)}</span>` +
    `</button>`
  );
}

export function ringGauge({ pctValue, tone = 'accent', label, display, sub = '' }) {
  const value = isNum(pctValue) ? Math.max(0, Math.min(100, pctValue)) : 0;
  const r = 42;
  const c = 2 * Math.PI * r;
  const dash = (value / 100) * c;
  return (
    `<div class="ring">` +
    `<svg viewBox="0 0 110 110" role="img" aria-label="${esc(label)}: ${esc(display)}">` +
    `<circle class="ring-track" cx="55" cy="55" r="${r}"/>` +
    `<circle class="ring-value" cx="55" cy="55" r="${r}" style="stroke:var(--${tone})" stroke-dasharray="${dash.toFixed(1)} ${(c - dash).toFixed(1)}" transform="rotate(-90 55 55)"/>` +
    `</svg>` +
    `<div class="ring-mid"><b>${esc(display)}</b><span>${esc(label)}</span>${sub ? `<small>${esc(sub)}</small>` : ''}</div>` +
    `</div>`
  );
}

export function vital({ inspect = null, iconName, label, value, unit = '', detail = '', tone = 'accent', spark = null }) {
  const tag = inspect ? 'button' : 'div';
  const attrs = inspect
    ? `type="button" data-action="inspect" data-inspect="${inspect}" title="Open ${esc(label)} details" aria-label="${esc(label)}: ${esc(value)}. Open details"`
    : '';
  return (
    `<${tag} class="vital${inspect ? ' clickable' : ''}${spark ? ' has-spark' : ''}" ${attrs}>` +
    `<div class="vital-top"><span class="vital-ico tone-${tone}">${icon(iconName, 16)}</span><span class="vital-label">${esc(label)}</span>${inspect ? `<span class="vital-open">${icon('arrowUpRight', 14)}</span>` : ''}</div>` +
    `<div class="vital-value c-${tone}">${esc(value)}${unit ? `<span class="vital-unit">${esc(unit)}</span>` : ''}</div>` +
    `<div class="vital-detail">${esc(detail)}</div>` +
    (spark ? `<div class="spark" data-spark="${spark}"></div>` : '') +
    `</${tag}>`
  );
}

export function meter(percent, tone = 'accent') {
  const width = isNum(percent) ? Math.max(0, Math.min(100, percent)) : 0;
  return `<div class="meter"><span class="meter-fill" style="width:${width.toFixed(1)}%;background:var(--${tone})"></span></div>`;
}

// Round a spectrum's axis maximum up to a clean 1/2/2.5/5 multiple of four steps so the
// three axis labels (0, half, max) read as tidy durations.
function spectrumAxisCeiling(maxValue) {
  const raw = Math.max((isNum(maxValue) ? maxValue : 0) * 1.06, 1e-9);
  const quarter = raw / 4;
  const exp = Math.floor(Math.log10(quarter));
  const base = quarter / 10 ** exp;
  const mult = base <= 1 ? 1 : base <= 2 ? 2 : base <= 2.5 ? 2.5 : base <= 5 ? 5 : 10;
  const step = mult * 10 ** exp;
  return Math.ceil(raw / step) * step;
}

function spectrumAxis(maxValue) {
  if (!isNum(maxValue)) {
    return (
      `<div class="spectrum-axis is-empty" aria-hidden="true">` +
      `<span class="spectrum-axis-label start">0</span>` +
      `<span class="spectrum-axis-label mid">—</span>` +
      `<span class="spectrum-axis-label end">—</span>` +
      `</div>`
    );
  }
  const ceiling = spectrumAxisCeiling(maxValue);
  return (
    `<div class="spectrum-axis" aria-hidden="true">` +
    `<span class="spectrum-axis-label start">0</span>` +
    `<span class="spectrum-axis-label mid">${esc(durationSecs(ceiling / 2))}</span>` +
    `<span class="spectrum-axis-label end">${esc(durationSecs(ceiling))}</span>` +
    `</div>`
  );
}

export function spectrumRow({ label, p, tone = 'accent', share = null, shareField = false, caption = '', context = '' }) {
  const has = Boolean(p);
  const value = (v) => (isNum(v) ? durationSecs(v) : '—');
  const shareLabel = isNum(share)
    ? share > 1
      ? `${num(share, 2)}× E2E avg`
      : `share ${pct(share, 0)} of E2E`
    : shareField
      ? 'share — of E2E'
      : '';
  const shareText = shareLabel ? `${shareLabel} · ` : '';
  const samplesText = has ? count(p.samples) : '0';
  const captionText = `${shareText}${samplesText} samples${caption ? ` · ${esc(caption)}` : ''}`;
  const metaText = [shareLabel, `${samplesText} samples`, caption].filter(Boolean).join(' · ');
  const legend =
    `<div class="spectrum-legend"><span>p50 <b>${value(p?.p50)}</b></span><span>p95 <b>${value(p?.p95)}</b></span><span>p99 <b>${value(p?.p99)}</b></span><span>avg <b>${value(p?.avg)}</b></span></div>`;
  const head =
    `<div class="spectrum-head"><span class="spectrum-name"><i class="swatch" style="background:var(--${tone})"></i>${esc(label)}</span>` +
    `<span class="spectrum-caption">${captionText}</span></div>`;
  if (!has) {
    return (
      `<div class="spectrum-row is-empty">` +
      head +
      `<div class="spectrum-track spectrum-track-empty" role="img" aria-label="${esc(label)}: no samples"></div>` +
      spectrumAxis(null) +
      legend +
      `</div>`
    );
  }
  const maxValue = Math.max(p.p99 ?? 0, p.p95 ?? 0, p.p50 ?? 0, p.avg ?? 0, 0);
  const ceiling = spectrumAxisCeiling(maxValue);
  const at = (v) => (isNum(v) ? Math.max(0, Math.min(100, (v / ceiling) * 100)) : 0);
  const p50 = at(p.p50);
  const p95 = at(p.p95);
  const p99 = at(p.p99);
  const avg = at(p.avg);
  const tipAttrs =
    ` data-spectrum-label="${esc(label)}"` +
    (context ? ` data-spectrum-context="${esc(context)}"` : '') +
    ` data-spectrum-p50="${esc(value(p.p50))}"` +
    ` data-spectrum-p95="${esc(value(p.p95))}"` +
    ` data-spectrum-p99="${esc(value(p.p99))}"` +
    ` data-spectrum-avg="${esc(value(p.avg))}"` +
    ` data-spectrum-meta="${esc(metaText)}"` +
    ` data-spectrum-p50-pos="${p50.toFixed(1)}"` +
    ` data-spectrum-p95-pos="${p95.toFixed(1)}"` +
    ` data-spectrum-p99-pos="${p99.toFixed(1)}"` +
    ` data-spectrum-avg-pos="${avg.toFixed(1)}"`;
  return (
    `<div class="spectrum-row">` +
    head +
    `<div class="spectrum-track" role="img" tabindex="0" aria-label="${esc(label)} p50 ${value(p.p50)}, p95 ${value(p.p95)}, p99 ${value(p.p99)}, avg ${value(p.avg)}"${tipAttrs}>` +
    `<span class="spectrum-band" style="left:${p50.toFixed(1)}%;width:${Math.max(0, p99 - p50).toFixed(1)}%;background:linear-gradient(90deg, color-mix(in srgb, var(--${tone}) 24%, transparent), color-mix(in srgb, var(--${tone}) 64%, transparent))"></span>` +
    `<span class="spectrum-avg" style="left:${avg.toFixed(1)}%"></span>` +
    `<span class="spectrum-p95" style="left:${p95.toFixed(1)}%;background:var(--${tone})"></span>` +
    `</div>` +
    spectrumAxis(maxValue) +
    legend +
    `</div>`
  );
}

export function chartBox(id, cls = '') {
  return `<div class="chart ${cls}" data-chart="${id}"></div>`;
}

export function textButton(label, { tab = null, action = null, attrs = '' } = {}) {
  const target = tab ? `data-action="tab" data-tab="${tab}"` : `data-action="${action}"`;
  return `<button type="button" class="text-btn" ${target} ${attrs}>${esc(label)}${icon('arrowUpRight', 14)}</button>`;
}


export function positionsBody(s) {
  const rows = Object.entries(s.spec_accepted_per_pos || {})
    .map(([pos, accepted]) => ({ pos: Number(pos), accepted }))
    .filter((row) => Number.isFinite(row.pos))
    .sort((a, b) => a.pos - b.pos);
  if (!rows.length) {
    return (
      `<div class="ladder">` +
      `<div class="ladder-row is-empty" aria-label="No per-position acceptance recorded yet">` +
      `<span class="pos-pill is-empty">pos —</span>` +
      `<div class="ladder-meter">${meter(0, 'muted')}</div>` +
      `<span class="ladder-pct muted">—</span>` +
      `<span class="ladder-count muted">— / —</span>` +
      `</div>` +
      `</div>`
    );
  }
  const drafts = s.spec_drafts_total;
  return (
    `<div class="ladder">` +
    rows
      .map(({ pos, accepted }) => {
        const ratio = drafts > 0 ? Math.max(0, Math.min(1, accepted / drafts)) : 0;
        return (
          `<div class="ladder-row">` +
          `<span class="pos-pill">pos ${pos}</span>` +
          `<div class="ladder-meter">` +
          meter(ratio * 100, 'spec') +
          `</div>` +
          `<span class="ladder-pct c-spec">${pct(ratio, 1)}</span>` +
          `<span class="ladder-count muted">${count(accepted)} / ${count(drafts)}</span>` +
          `</div>`
        );
      })
      .join('') +
    `</div>`
  );
}

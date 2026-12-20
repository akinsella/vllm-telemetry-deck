// Drill-down inspector drawer: per-signal detail with latency spectra, facts and history charts.

import { count, esc, isNum, num, pct, rate, signed, windowLabel } from './format.js';
import { icon } from './icons.js';
import {
  cachePreFillShare,
  chartBox,
  concurrencyTone,
  fact,
  factGrid,
  finiteCount,
  hist,
  kvTone,
  latencySourceName,
  pickPercentiles,
  positionsBody,
  prefixHitRate,
  prefixTone,
  ringGauge,
  specAcceptance,
  specDraftLength,
  specMeanAccepted,
  spectrumRow,
} from './components.js';

// ---------------------------------------------------------------- Inspector

function inspectorMetricBody(state, { key, tone, chartId, title, kicker }) {
  const recent = pickPercentiles(state, key, 'recent');
  const interval = pickPercentiles(state, key, 'interval');
  const cumulative = pickPercentiles(state, key, 'cumulative');
  const rows = [
    [latencySourceName(state, 'recent'), recent],
    ['Last interval', interval],
    ['Cumulative', cumulative],
  ]
    .map(
      ([label, p]) =>
        `<div class="insp-sub"><span class="kicker">${esc(label)}</span>${spectrumRow({ label: title, p, tone, context: label })}</div>`,
    )
    .join('');
  return (
    `<p class="kicker">${esc(kicker)}</p>` +
    rows +
    (chartId ? `<div class="insp-chart">${chartBox(chartId, 'chart-mid')}</div>` : '')
  );
}

export function renderInspector(state, ui) {
  const kind = ui.inspector;
  const s = state?.snapshot;
  if (!kind || !s) return '';
  const close = `<button type="button" class="icon-btn" data-action="close-inspector" aria-label="Close details">${icon('x', 16)}</button>`;
  const header = (kicker, title) => `<header class="inspector-head"><div><span class="kicker">${esc(kicker)}</span><h2>${esc(title)}</h2></div>${close}</header>`;
  const interval = state.interval || {};
  let body = '';

  switch (kind) {
    case 'running': {
      const conc = isNum(s.max_concurrency) ? s.max_concurrency : null;
      const ratio = conc && conc > 0 ? s.running / conc : null;
      body =
        header('Signal detail', 'Running requests') +
        `<div class="insp-hero"><div class="metric-hero"><strong class="c-decode">${num(s.running, 0)}</strong><span>${conc ? `of ${num(conc, 0)} max concurrent` : 'requests in flight'}</span></div>` +
        ringGauge({ pctValue: ratio != null ? ratio * 100 : null, tone: concurrencyTone(ratio), label: 'Concurrency', display: ratio != null ? pct(ratio, 0) : 'n/a', sub: 'of capacity' }) +
        `</div>` +
        factGrid([
          ['Waiting', num(s.waiting, 0), 'queued behind running'],
          ['Capacity', isNum(s.max_concurrency) ? num(s.max_concurrency, 1) : 'n/a', isNum(s.max_concurrency) ? 'max concurrent' : 'not exported'],
          ['KV cache', isNum(s.kv_cache_usage) ? pct(s.kv_cache_usage, 1) : 'n/a', 'in use'],
        ], 'fact-grid-3') +
        `<div class="insp-chart">${chartBox('insp-running', 'chart-mid')}</div>` +
        `<p class="hint">History of running requests over ${windowLabel(state.history?.window_ms)} (${finiteCount(hist(state, 'running'))} samples).</p>`;
      break;
    }
    case 'waiting': {
      body =
        header('Signal detail', 'Queue depth') +
        `<div class="insp-hero"><div class="metric-hero"><strong class="${s.waiting > 0 ? 'c-warn' : 'c-ok'}">${num(s.waiting, 0)}</strong><span>waiting now</span></div></div>` +
        factGrid([
          ['Capacity waiters', isNum(s.waiting_capacity) ? num(s.waiting_capacity, 0) : 'n/a', isNum(s.waiting_capacity) ? 'blocked by KV capacity' : 'not exported by this server'],
          ['Deferred waiters', isNum(s.waiting_deferred) ? num(s.waiting_deferred, 0) : 'n/a', isNum(s.waiting_deferred) ? 'waiting on deferred work' : 'not exported by this server'],
          ['Preemptions', count(s.preemptions_total), `${signed(interval.preemptions)} last interval`],
          ['Admission rejects', isNum(s.admission_rejections_total) ? count(s.admission_rejections_total) : 'n/a', isNum(interval.admission_rejections) ? `${signed(interval.admission_rejections)} last interval` : 'not exported by this server'],
        ], 'fact-grid-2') +
        `<div class="insp-chart">${chartBox('insp-waiting', 'chart-mid')}</div>`;
      break;
    }
    case 'kv': {
      const kv = s.kv_cache_usage;
      body =
        header('Signal detail', 'KV cache usage') +
        `<div class="insp-hero"><div class="metric-hero"><strong class="c-${kvTone(kv, 'cache')}">${isNum(kv) ? pct(kv, 1) : 'n/a'}</strong><span>of cache capacity in use</span></div>` +
        ringGauge({ pctValue: isNum(kv) ? kv * 100 : null, tone: kvTone(kv, 'cache'), label: 'KV cache', display: isNum(kv) ? pct(kv, 1) : 'n/a' }) +
        `</div>` +
        factGrid([
          ['Cache tokens', isNum(s.kv_cache_tokens) ? count(s.kv_cache_tokens) : 'n/a', isNum(s.kv_cache_tokens) ? 'capacity in tokens' : 'not exported'],
          ['GPU blocks', isNum(s.num_gpu_blocks) ? num(s.num_gpu_blocks, 0) : 'n/a', isNum(s.block_size) ? `${num(s.block_size, 0)} tokens per block` : 'not exported'],
          ['Cache dtype', esc(s.cache_dtype ?? 'n/a'), 'from cache_config_info'],
          ['Engine state', s.engine_awake === true ? 'awake' : s.engine_awake === false ? 'sleeping' : 'n/a', 'sleep state'],
        ], 'fact-grid-2') +
        `<div class="insp-chart">${chartBox('insp-kv', 'chart-mid')}</div>`;
      break;
    }
    case 'prefix': {
      const hit = prefixHitRate(s);
      const cached = cachePreFillShare(s);
      body =
        header('Signal detail', 'Prefix cache reuse') +
        `<div class="insp-hero"><div class="metric-hero"><strong class="c-${prefixTone(hit)}">${isNum(hit) ? pct(hit, 1) : 'n/a'}</strong><span>session hit rate</span></div>` +
        ringGauge({ pctValue: isNum(hit) ? hit * 100 : null, tone: prefixTone(hit), label: 'Hit rate', display: isNum(hit) ? pct(hit, 1) : 'n/a' }) +
        `</div>` +
        factGrid([
          ['Cache hits', isNum(s.prefix_hits_total) ? count(s.prefix_hits_total) : 'n/a', isNum(s.prefix_hits_total) ? 'cumulative' : 'not exported by this server'],
          ['Cache queries', isNum(s.prefix_queries_total) ? count(s.prefix_queries_total) : 'n/a', isNum(s.prefix_queries_total) ? 'cumulative' : 'not exported by this server'],
          ['Last interval', isNum(interval.prefix_hit_rate) ? pct(interval.prefix_hit_rate, 1) : 'n/a', isNum(interval.prefix_hit_rate) ? 'interval hit rate' : 'not exported by this server'],
          ['Cached prefill', isNum(cached) ? pct(cached, 1) : 'n/a', isNum(s.cached_prefill_tokens_total) ? `${count(s.cached_prefill_tokens_total)} tokens` : 'not exported by this server'],
        ], 'fact-grid-2') +
        `<div class="insp-chart">${chartBox('insp-prefix', 'chart-mid')}</div>`;
      break;
    }
    case 'spec': {
      const acc = s.spec_drafts_total > 0 ? specAcceptance(s) : null;
      body =
        header('Signal detail', 'Speculative acceptance') +
        `<div class="insp-hero"><div class="metric-hero"><strong class="c-spec">${isNum(acc) ? pct(acc, 1) : 'n/a'}</strong><span>of draft tokens accepted</span></div>` +
        ringGauge({ pctValue: isNum(acc) ? acc * 100 : null, tone: 'spec', label: 'Acceptance', display: isNum(acc) ? pct(acc, 1) : 'n/a' }) +
        `</div>` +
        factGrid([
          ['Accepted draft / step', `${num(specMeanAccepted(s), 2)} / ${num(specDraftLength(s), 2)}`, 'accepted / proposed draft tokens (bonus token excluded)'],
          ['Draft steps', count(s.spec_drafts_total), 'cumulative'],
          ['Last interval', isNum(interval.spec_acceptance) ? pct(interval.spec_acceptance, 1) : 'n/a', isNum(interval.spec_mean_accepted) ? `${num(interval.spec_mean_accepted, 2)} accepted draft tokens / step (bonus excluded)` : 'no drafts in interval'],
        ], 'fact-grid-3') +
        `<div class="insp-chart">${chartBox('insp-spec', 'chart-mid')}</div>` +
        `<div class="insp-sub"><span class="kicker">By draft position</span>${positionsBody(s)}</div>`;
      break;
    }
    case 'ttft':
    case 'e2e':
    case 'inter_token': {
      const meta = {
        ttft: { title: 'Time to first token', kicker: 'Latency signal', tone: 'latency', chartId: 'insp-ttft' },
        e2e: { title: 'End-to-end latency', kicker: 'Latency signal', tone: 'decode', chartId: 'insp-e2e' },
        inter_token: { title: 'Inter-token gap', kicker: 'Latency signal', tone: 'cache', chartId: '' },
      }[kind];
      body = header(meta.kicker, meta.title) + inspectorMetricBody(state, { ...meta, key: kind });
      break;
    }
    default:
      return '';
  }
  return body;
}

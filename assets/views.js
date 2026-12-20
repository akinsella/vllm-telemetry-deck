// Web-native view templates: bento layouts, ring gauges, latency spectra and signal feed.
// Pure (state, ui) -> HTML string renderers; probes and the inspector live in their own modules.

import {
  hideTooltip,
  pruneDetachedChartTooltip,
  renderChart,
  renderSparkline,
  showTooltip,
  themeColor,
} from './charts.js';
import {
  age,
  bytes,
  count,
  cpuTime,
  durationMs,
  durationSecs,
  esc,
  isNum,
  num,
  pct,
  rate,
  signed,
  truncate,
  windowLabel,
} from './format.js';
import { icon } from './icons.js';
import {
  cachePreFillShare,
  card,
  chartBox,
  concurrencyTone,
  errorNote,
  fact,
  factGrid,
  finiteCount,
  finishedTotal,
  hist,
  kvTone,
  lastFinite,
  latencySourceLabel,
  latencySourceName,
  meter,
  orderedReasons,
  peakOf,
  pickPercentiles,
  pill,
  pollHealthTone,
  positionsBody,
  prefixHitRate,
  prefixTone,
  reasonTone,
  resolvePercentiles,
  ringGauge,
  serverErrorRate,
  specAcceptance,
  specDraftLength,
  specMeanAccepted,
  specTone,
  spectrumRow,
  textButton,
  vital,
} from './components.js';
import { mountNoteTips } from './notes.js';
import { renderProbes } from './probes.js';

export const VIEWS = [
  { id: 'overview', label: 'Overview', icon: 'activity', key: '1', title: 'Overview', sub: 'Live inference telemetry at a glance' },
  { id: 'latency', label: 'Latency', icon: 'clock', key: '2', title: 'Latency', sub: 'Tail behaviour across TTFT, end-to-end and engine phases' },
  { id: 'engine', label: 'Engine', icon: 'cpu', key: '3', title: 'Engine & cache', sub: 'Throughput, KV cache, prefix reuse and session totals' },
  { id: 'reliability', label: 'Reliability', icon: 'shield', key: '4', title: 'Reliability', sub: 'Finish reasons, queue pressure and poll health' },
  { id: 'speculation', label: 'Speculation', icon: 'zap', key: '5', title: 'Speculative decoding', sub: 'Acceptance, draft yield and per-position efficiency' },
  { id: 'probes', label: 'Live probes', icon: 'broadcast', key: '6', title: 'Live probes', sub: 'Active streaming checks against the inference API' },
];

const ALIASES = { dashboard: 'overview', throughput: 'engine', outcomes: 'reliability', spec: 'speculation', probe: 'probes' };
const PHASES = [
  { key: 'queue_time', label: 'Queue', tone: 'spec', share: true },
  { key: 'prefill_time', label: 'Prefill', tone: 'prefill', share: true },
  { key: 'decode_time', label: 'Decode', tone: 'decode', share: true },
  { key: 'inter_token', label: 'Inter-token gap', tone: 'cache', share: false },
];

// Optional metric families render as "n/a" (or "not exported") when a server omits them.
const optionalNum = (value, digits = 0) => (isNum(value) ? num(value, digits) : 'n/a');
const optionalCount = (value) => (isNum(value) ? count(value) : 'n/a');

function waitingReasonsText(s) {
  if (!isNum(s.waiting_capacity) && !isNum(s.waiting_deferred)) return 'waiting by reason not exported';
  return `${optionalNum(s.waiting_capacity)} capacity, ${optionalNum(s.waiting_deferred)} deferred`;
}

export function canonicalView(id) {
  if (VIEWS.some((v) => v.id === id)) return id;
  return ALIASES[id] || 'overview';
}

export function viewMeta(id) {
  return VIEWS.find((v) => v.id === id) || VIEWS[0];
}

// ---------------------------------------------------------------- signals

function buildInsights(state) {
  const s = state.snapshot;
  const out = [];
  const push = (tone, title, text) => out.push({ tone, title, text });

  if (!state.online) {
    push('err', 'Target unreachable', state.last_error ? truncate(state.last_error, 96) : 'The last poll failed; showing the last good snapshot.');
  } else if (state.health_ok === false) {
    push('err', 'Health check failing', '/health returned an unhealthy status while telemetry continued; engine workers may be down or restarting.');
  }
  const kv = s.kv_cache_usage;
  if (isNum(kv)) {
    const size = isNum(s.kv_cache_tokens) && isNum(s.num_gpu_blocks) ? `${count(s.kv_cache_tokens)} tokens · ${num(s.num_gpu_blocks, 0)} blocks` : 'capacity details not exported';
    const kvLevel = kvTone(kv);
    if (kvLevel === 'err') push('err', 'KV cache nearly full', `${pct(kv, 1)} in use (${size}) — expect preemption or admission backpressure soon.`);
    else if (kvLevel === 'warn') push('warn', 'KV cache elevated', `${pct(kv, 1)} in use (${size}); ${pct(1 - kv, 1)} headroom left.`);
    else push('ok', 'KV cache headroom', `${pct(kv, 1)} in use (${size}); ${pct(1 - kv, 1)} free.`);
  }
  if (s.waiting > 0) {
    push(s.waiting >= 5 ? 'warn' : 'info', 'Requests are queuing', `${num(s.waiting, 0)} waiting (${waitingReasonsText(s)}) · ${num(s.running, 0)} running.`);
  }
  if ((state.interval?.preemptions || 0) > 0) {
    push('warn', 'Preemptions in the last interval', `${num(state.interval.preemptions, 0)} preempted; ${count(s.preemptions_total)} since server start.`);
  }
  if ((state.interval?.admission_rejections || 0) > 0) {
    push('warn', 'Admission backpressure', `${num(state.interval.admission_rejections, 0)} rejected in the last interval by queue limits.`);
  }
  const errRate = serverErrorRate(s);
  if (isNum(errRate) && errRate > 0) {
    push(errRate >= 0.05 ? 'err' : 'warn', 'Completed requests are failing', `${pct(errRate, 2)} of finished requests ended with error.`);
  }
  const pollRate = state.rolling_error_rate;
  if (isNum(pollRate) && pollRate > 0) {
    push(pollRate >= 0.1 ? 'err' : 'warn', 'Intermittent poll failures', `${pct(pollRate, 1)} of polls failed in the last 60s (${state.failed_polls} total).`);
  }
  const hit = prefixHitRate(s);
  const cachedShare = cachePreFillShare(s);
  if (isNum(hit) && hit < 0.3) {
    const cachedText = isNum(cachedShare) ? `cached prefill is ${pct(cachedShare, 1)} of prefill work` : 'cached prefill tokens are not exported';
    push('warn', 'Low prefix cache reuse', `${pct(hit, 1)} of cache queries hit; ${cachedText}.`);
  }
  if (s.spec_drafts_total > 0) {
    const acc = specAcceptance(s);
    if (isNum(acc) && acc < 0.2) {
      push('warn', 'Speculative yield is low', `${pct(acc, 1)} of draft tokens accepted · ${num(specMeanAccepted(s), 2)} accepted of ${num(specDraftLength(s), 2)} proposed draft tokens per step (bonus token excluded).`);
    } else if (isNum(acc)) {
      push('ok', 'Speculative decoding active', `${pct(acc, 1)} acceptance · ${num(specMeanAccepted(s), 2)} accepted draft tokens per step (bonus token excluded).`);
    }
  } else {
    push('info', 'Speculative decoding idle', 'No draft steps recorded by this server.');
  }
  const probes = state.probes || [];
  if (!probes.length) {
    push('info', 'No live probe yet', 'Press p or open Live probes to measure TTFT and decode rate end to end.');
  } else {
    const last = probes[probes.length - 1];
    if (!last.ok) push('err', 'Last probe failed', last.error || 'stream ended without tokens');
    else push('ok', 'Last probe succeeded', `TTFT ${durationMs(last.ttft_ms)} · ${rate(last.tokens_per_sec)} tok/s · ${durationMs(last.total_ms)} total.`);
  }
  const order = { err: 0, warn: 1, ok: 2, info: 3 };
  out.sort((a, b) => order[a.tone] - order[b.tone]);
  return out.slice(0, 6);
}

// ---------------------------------------------------------------- Overview

function overviewView(state) {
  const s = state.snapshot;
  const interval = state.interval || {};
  const conc = isNum(s.max_concurrency) ? s.max_concurrency : null;
  const concRatio = conc && conc > 0 ? s.running / conc : null;
  const kv = s.kv_cache_usage;
  const hit = prefixHitRate(s);
  const acc = s.spec_drafts_total > 0 ? specAcceptance(s) : null;
  const prefillNow = isNum(interval.prefill_tps) ? interval.prefill_tps : lastFinite(hist(state, 'prefill_tps'));
  const decodeNow = isNum(interval.decode_tps) ? interval.decode_tps : lastFinite(hist(state, 'decode_tps'));

  const hero = card({
    cls: 'col-8 hero-card',
    kicker: 'Throughput stream',
    title:
      `<span class="hero-figure"><span class="c-prefill">${count(prefillNow)}</span><small>prefill tok/s</small></span>` +
      `<span class="hero-sep"></span>` +
      `<span class="hero-figure"><span class="c-decode">${count(decodeNow)}</span><small>decode tok/s</small></span>`,
    actions: `<span class="chart-key"><span><i class="swatch" style="background:var(--prefill)"></i>Prefill</span><span><i class="swatch" style="background:var(--decode)"></i>Decode</span></span>`,
    body:
      chartBox('ov-throughput', 'chart-hero') +
      `<div class="hero-foot"><span>window peak <b class="c-prefill">${count(peakOf(hist(state, 'prefill_tps')))}</b> prefill / <b class="c-decode">${count(peakOf(hist(state, 'decode_tps')))}</b> decode tok/s</span>` +
      `<span>${finiteCount(hist(state, 'prefill_tps'))} samples · ${windowLabel(state.history?.window_ms)} window</span></div>`,
  });

  const load = card({
    cls: 'col-4 load-card',
    kicker: 'Load',
    title: 'Resource pressure',
    body:
      `<div class="rings">` +
      ringGauge({
        pctValue: isNum(kv) ? kv * 100 : null,
        tone: kvTone(kv, 'cache'),
        label: 'KV cache',
        display: isNum(kv) ? pct(kv, 1) : 'n/a',
        sub: isNum(s.kv_cache_tokens) ? `${count(s.kv_cache_tokens)} tok` : 'tokens n/a',
      }) +
      ringGauge({
        pctValue: concRatio != null ? concRatio * 100 : null,
        tone: concurrencyTone(concRatio),
        label: 'Running',
        display: `${num(s.running, 0)}${conc ? ` / ${num(conc, 0)}` : ''}`,
        sub: conc ? 'of max' : 'max unknown',
      }) +
      `</div>` +
      `<div class="load-facts"><span>queue <b>${num(s.waiting, 0)}</b></span><span>deferred <b>${optionalNum(s.waiting_deferred)}</b></span><span>preemptions <b>${count(s.preemptions_total)}</b></span></div>`,
  });

  const vitals =
    `<section class="vitals" aria-label="Key signals">` +
    vital({
      inspect: 'running',
      iconName: 'activity',
      label: 'Running',
      value: num(s.running, 0),
      unit: conc ? `/ ${num(conc, 0)} concurrent` : 'requests',
      detail: concRatio != null ? `${pct(concRatio, 0)} of capacity in use` : 'capacity unknown',
      tone: 'decode',
      spark: 'running',
    }) +
    vital({
      inspect: 'waiting',
      iconName: 'layers',
      label: 'Waiting',
      value: num(s.waiting, 0),
      unit: 'queued',
      detail: `capacity waiters ${optionalNum(s.waiting_capacity)} · deferred ${optionalNum(s.waiting_deferred)}`,
      tone: s.waiting > 0 ? 'warn' : 'ok',
      spark: 'waiting',
    }) +
    vital({
      inspect: 'prefix',
      iconName: 'database',
      label: 'Prefix hit',
      value: isNum(hit) ? pct(hit, 1) : 'n/a',
      unit: isNum(hit) ? 'session' : 'not exported',
      detail: isNum(interval.prefix_hit_rate)
        ? `${pct(interval.prefix_hit_rate, 1)} last interval`
        : isNum(s.prefix_hits_total) && isNum(s.prefix_queries_total)
          ? `${count(s.prefix_hits_total)} / ${count(s.prefix_queries_total)} hits`
          : 'prefix cache counters not exported',
      tone: prefixTone(hit),
      spark: 'prefix',
    }) +
    vital({
      inspect: 'spec',
      iconName: 'zap',
      label: 'Spec accept',
      value: isNum(acc) ? pct(acc, 1) : 'n/a',
      unit: isNum(acc) ? 'of drafts' : 'idle',
      detail: isNum(acc)
        ? `${count(s.spec_drafts_total)} steps · ${num(specMeanAccepted(s), 2)} accepted draft tok/step (excl. bonus)`
        : 'no draft steps recorded',
      tone: 'spec',
      spark: 'spec',
    }) +
    `</section>`;

  const recentLabel = latencySourceLabel(state, 'recent');
  const spectrum = card({
    cls: 'col-7',
    kicker: 'Latency spectrum',
    title: 'Tail bands',
    sub: `${recentLabel} · band p50→p99 · tick p95 · dot avg`,
    actions: textButton('Open latency', { tab: 'latency' }),
    body:
      `<div class="spectrum-list">` +
      spectrumRow({ label: 'TTFT', p: pickPercentiles(state, 'ttft', 'recent'), tone: 'latency', context: recentLabel }) +
      spectrumRow({ label: 'End-to-end', p: pickPercentiles(state, 'e2e', 'recent'), tone: 'decode', context: recentLabel }) +
      spectrumRow({ label: 'Inter-token gap', p: pickPercentiles(state, 'inter_token', 'recent'), tone: 'cache', context: recentLabel }) +
      `</div>`,
  });

  const total = finishedTotal(s);
  const reasons = orderedReasons(s.finished);
  const stack =
    total > 0
      ? `<div class="stack" aria-label="Finish reason distribution">${reasons
          .map(
            (r) =>
              `<span class="stack-seg" style="width:${((s.finished[r] / total) * 100).toFixed(1)}%;background:var(--${reasonTone(r)})" title="${esc(r)}: ${count(s.finished[r])} (${pct(s.finished[r] / total, 1)})"></span>`,
          )
          .join('')}</div>`
      : '<div class="stack stack-empty" aria-label="No completed requests yet"></div>';
  const finishList = reasons.length
    ? `<ul class="finish-list">${reasons
        .map(
          (r) =>
            `<li><span class="finish-name"><i class="swatch" style="background:var(--${reasonTone(r)})"></i>${esc(r)}</span>` +
            `<span class="finish-count">${count(s.finished[r])}</span><span class="finish-share">${pct(s.finished[r] / total, 1)}</span>` +
            `<span class="finish-delta c-${interval.finished?.[r] ? reasonTone(r) : 'muted'}">${interval.finished?.[r] ? `+${count(interval.finished[r])}` : '—'}</span></li>`,
        )
        .join('')}</ul>`
    : `<ul class="finish-list"><li class="is-empty"><span class="finish-name muted">No completed requests recorded yet.</span><span class="finish-count muted">—</span><span class="finish-share muted">—</span><span class="finish-delta muted">—</span></li></ul>`;

  const outcomes = card({
    cls: 'col-5',
    kicker: 'Outcomes',
    title: `${count(total)} finished`,
    sub: `error rate ${pct(serverErrorRate(s), 2)} · deltas from the last interval`,
    actions: textButton('Open reliability', { tab: 'reliability' }),
    body: stack + finishList,
  });

  const insights = buildInsights(state);
  const toneCounts = { err: 0, warn: 0, ok: 0, info: 0 };
  for (const item of insights) toneCounts[item.tone] = (toneCounts[item.tone] || 0) + 1;
  const toneWords = { err: ['critical', 'critical'], warn: ['warning', 'warnings'], ok: ['ok', 'ok'], info: ['info', 'info'] };
  const toneAria = { err: 'Critical', warn: 'Warning', ok: 'OK', info: 'Info' };
  const signalsSummary = ['err', 'warn', 'ok', 'info']
    .filter((tone) => toneCounts[tone])
    .map((tone) => {
      const [one, many] = toneWords[tone];
      const cls = tone === 'info' ? 'muted' : tone;
      return `<span class="c-${cls}">${toneCounts[tone]} ${toneCounts[tone] === 1 ? one : many}</span>`;
    })
    .join('<span class="signals-sep"> · </span>');
  const signals =
    `<article class="card col-12 signals-card">` +
    `<header class="signals-head"><h2 class="signals-title">Signals</h2><span class="signals-meta">${signalsSummary}</span></header>` +
    `<div class="card-body">` +
    `<ul class="signal-table" aria-label="Derived telemetry signals">` +
    insights
      .map((item) => {
        const ico = item.tone === 'err' || item.tone === 'warn' ? 'alert' : item.tone === 'ok' ? 'check' : 'target';
        return (
          `<li class="signal-row tone-${item.tone}">` +
          `<span class="signal-ico" role="img" aria-label="${toneAria[item.tone] || 'Info'}">${icon(ico, 14)}</span>` +
          `<strong class="signal-name">${esc(item.title)}</strong>` +
          `<span class="signal-detail" title="${esc(item.text)}">${esc(item.text)}</span>` +
          `</li>`
        );
      })
      .join('') +
    `</ul>` +
    `</div>` +
    `</article>`;

  return `<div class="bento">${hero}${load}</div>${vitals}<div class="bento">${spectrum}${outcomes}${signals}</div>`;
}

// ---------------------------------------------------------------- Latency

function latencyCard(state, { name, kicker, key, tone, chartId, source }) {
  const resolved = resolvePercentiles(state, key, source);
  const p = resolved?.p || null;
  const sourceLabel = latencySourceLabel(state, source);
  const value = (v) => (isNum(v) ? durationSecs(v) : '—');
  const body =
    `<div class="metric-head"><div class="metric-hero"><strong>${value(p?.p95)}</strong><span>p95 · ${esc(sourceLabel)}</span></div>` +
    `<div class="metric-facts">${fact('p50', value(p?.p50))}${fact('p99', value(p?.p99))}${fact('avg', value(p?.avg))}${fact('samples', p ? count(p.samples) : '0')}</div></div>` +
    chartBox(chartId, 'chart-mid');
  return card({
    cls: 'col-6',
    kicker,
    title: name,
    actions: pill(isNum(p?.p95) ? `p95 ${durationSecs(p.p95)}` : 'no samples', isNum(p?.p95) ? tone : 'muted'),
    body,
  });
}

function latencyView(state, ui) {
  const source =
    ui.latencySource === 'cumulative' ? 'cumulative' : ui.latencySource === 'interval' ? 'interval' : 'recent';
  const keys = ['ttft', 'e2e', ...PHASES.map((p) => p.key)];
  const resolved = Object.fromEntries(keys.map((k) => [k, resolvePercentiles(state, k, source)]));
  const recentLabel = latencySourceLabel(state, 'recent');
  const sourceLabel = latencySourceLabel(state, source);
  const note =
    source === 'cumulative'
      ? 'Percentiles across every request since the server started.'
      : source === 'recent'
        ? `Percentiles from requests observed in the ${recentLabel} rolling window; quiet signals show no-value fields instead of lifetime values.`
        : 'Percentiles from requests that completed in the last scrape interval; quiet signals show no-value fields instead of lifetime values.';

  const toolbar =
    `<div class="toolbar">` +
    `<div class="segmented" role="group" aria-label="Percentile source">` +
    `<button type="button" class="seg-btn ${source === 'recent' ? 'active' : ''}" data-action="latency-source" data-source="recent">${esc(latencySourceName(state, 'recent'))}</button>` +
    `<button type="button" class="seg-btn ${source === 'interval' ? 'active' : ''}" data-action="latency-source" data-source="interval">Last interval</button>` +
    `<button type="button" class="seg-btn ${source === 'cumulative' ? 'active' : ''}" data-action="latency-source" data-source="cumulative">Cumulative</button>` +
    `</div>` +
    `<span class="toolbar-note">${esc(note)}</span>` +
    `</div>`;

  const ttft = latencyCard(state, { name: 'Time to first token', kicker: 'Responsiveness', key: 'ttft', tone: 'latency', chartId: 'lat-ttft', source });
  const e2eCard = latencyCard(state, { name: 'End-to-end latency', kicker: 'Request lifetime', key: 'e2e', tone: 'decode', chartId: 'lat-e2e', source });

  const e2eRes = resolved.e2e;
  const phaseRows = PHASES.map((phase) => {
    const res = resolved[phase.key];
    const p = res?.p || null;
    const sameSource = Boolean(res && e2eRes && res.source === e2eRes.source);
    const share =
      phase.share && p && sameSource && isNum(p.avg) && isNum(e2eRes.p?.avg) && e2eRes.p.avg > 0
        ? p.avg / e2eRes.p.avg
        : null;
    const caption = phase.share ? '' : 'spacing between tokens';
    return spectrumRow({ label: phase.label, p, tone: phase.tone, share, shareField: phase.share, caption, context: sourceLabel });
  }).join('');

  const phases = card({
    cls: 'col-12',
    kicker: 'Engine phases',
    title: 'Where request time goes',
    sub: 'band p50→p99 · tick p95 · dot avg · ratio compares phase avg to E2E avg',
    actions: pill(sourceLabel, source === 'interval' ? 'muted' : 'accent'),
    body: `<div class="spectrum-list">${phaseRows}</div>`,
  });

  return toolbar + `<div class="bento">${ttft}${e2eCard}${phases}</div>`;
}

// ---------------------------------------------------------------- Engine & cache

function engineView(state) {
  const s = state.snapshot;
  const interval = state.interval || {};
  const prefillNow = isNum(interval.prefill_tps) ? interval.prefill_tps : lastFinite(hist(state, 'prefill_tps'));
  const decodeNow = isNum(interval.decode_tps) ? interval.decode_tps : lastFinite(hist(state, 'decode_tps'));
  const hit = prefixHitRate(s);
  const cachedShare = cachePreFillShare(s);
  const kv = s.kv_cache_usage;

  const streamCard = (name, kicker, now, peak, tone, chartId) =>
    card({
      cls: 'col-4',
      kicker,
      title: name,
      actions: pill(`${count(now)} tok/s`, tone),
      body:
        `<div class="chart-meta"><span>window peak <b class="c-${tone}">${count(peak)}</b> tok/s</span><span>${finiteCount(hist(state, chartId === 'eng-prefill' ? 'prefill_tps' : 'decode_tps'))} samples · ${windowLabel(state.history?.window_ms)}</span></div>` +
        chartBox(chartId, 'chart-mid'),
    });

  const prefill = streamCard('Prefill stream', 'Prompt processing', prefillNow, peakOf(hist(state, 'prefill_tps')), 'prefill', 'eng-prefill');
  const decode = streamCard('Decode stream', 'Token generation', decodeNow, peakOf(hist(state, 'decode_tps')), 'decode', 'eng-decode');

  const prefixTrend = card({
    cls: 'col-4',
    kicker: 'Prefix cache',
    title: 'Reuse over time',
    sub: 'Per-interval hit rate; pill shows session rate',
    actions: pill(isNum(hit) ? `${pct(hit, 1)} session` : 'not exported', prefixTone(hit)),
    body: chartBox('eng-prefix', 'chart-mid'),
  });

  const cacheEff = card({
    cls: 'col-4',
    kicker: 'Efficiency',
    title: 'Cache reuse',
    body:
      `<div class="ring-row">` +
      ringGauge({ pctValue: isNum(hit) ? hit * 100 : null, tone: prefixTone(hit), label: 'Prefix hit', display: isNum(hit) ? pct(hit, 1) : 'n/a' }) +
      `<div class="ring-side">${fact('Cached prefill', isNum(cachedShare) ? pct(cachedShare, 1) : 'n/a', isNum(s.cached_prefill_tokens_total) ? `${count(s.cached_prefill_tokens_total)} of ${count(s.prefill_tokens_total)} tokens` : 'not exported by this server')}${fact('Hits / queries', isNum(s.prefix_hits_total) && isNum(s.prefix_queries_total) ? `${count(s.prefix_hits_total)} / ${count(s.prefix_queries_total)}` : 'n/a', isNum(interval.prefix_hit_rate) ? `${pct(interval.prefix_hit_rate, 1)} in the last interval` : isNum(s.prefix_hits_total) && isNum(s.prefix_queries_total) ? 'no queries in the last interval' : 'not exported by this server')}</div>` +
      `</div>`,
  });

  const kvStream = card({
    cls: 'col-4',
    kicker: 'KV cache',
    title: 'Occupancy stream',
    actions: pill(isNum(kv) ? `${pct(kv, 1)} in use` : 'usage not exported', kvTone(kv, 'ok')),
    body: chartBox('eng-kv', 'chart-mid'),
  });

  const queueStream = card({
    cls: 'col-4',
    kicker: 'Scheduler',
    title: 'Running vs waiting',
    actions: `<span class="chart-key"><span><i class="swatch" style="background:var(--decode)"></i>Running</span><span><i class="swatch" style="background:var(--warn)"></i>Waiting</span></span>`,
    body: chartBox('eng-queue', 'chart-mid'),
  });

  const capacityParts = [];
  if (isNum(s.kv_cache_tokens)) capacityParts.push(`${count(s.kv_cache_tokens)} tokens`);
  if (isNum(s.num_gpu_blocks)) capacityParts.push(`${num(s.num_gpu_blocks, 0)} blocks`);
  if (isNum(s.block_size)) capacityParts.push(`block ${num(s.block_size, 0)}`);
  if (s.cache_dtype) capacityParts.push(String(s.cache_dtype));

  const totals = card({
    cls: 'col-12',
    kicker: 'Session totals',
    title: 'Cumulative counters since server start',
    body: factGrid(
      [
        ['Prefill tokens', count(s.prefill_tokens_total), `${count(interval.prefill_tps)} tok/s now`, 'prefill'],
        ['Cached prefill', optionalCount(s.cached_prefill_tokens_total), isNum(cachedShare) ? `${pct(cachedShare, 1)} of prefill` : 'not exported by this server', 'cache'],
        ['Decode tokens', count(s.decode_tokens_total), `${count(interval.decode_tps)} tok/s now`, 'decode'],
        ['Cache queries', optionalCount(s.prefix_queries_total), isNum(s.prefix_hits_total) ? `${count(s.prefix_hits_total)} hits` : isNum(s.prefix_queries_total) ? 'hits not exported' : 'not exported by this server', ''],
        ['Preemptions', count(s.preemptions_total), `${signed(interval.preemptions)} last interval`, (interval.preemptions || 0) > 0 ? 'warn' : ''],
        ['Admission rejects', optionalCount(s.admission_rejections_total), isNum(interval.admission_rejections) ? `${signed(interval.admission_rejections)} last interval` : 'not exported by this server', (interval.admission_rejections || 0) > 0 ? 'err' : isNum(s.admission_rejections_total) ? '' : 'muted'],
        ['Max concurrency', isNum(s.max_concurrency) ? num(s.max_concurrency, 1) : 'n/a', isNum(s.max_concurrency) ? 'concurrent requests' : 'not exported', ''],
        ['KV cache capacity', capacityParts.length ? esc(capacityParts[0]) : 'n/a', capacityParts.length > 1 ? esc(capacityParts.slice(1).join(' · ')) : capacityParts.length === 1 ? '' : 'not exported', ''],
        ['Resident memory', isNum(s.rss_bytes) ? bytes(s.rss_bytes) : 'n/a', isNum(s.rss_bytes) ? 'process RSS' : 'not exported', ''],
        ['CPU time', isNum(s.cpu_seconds_total) ? cpuTime(s.cpu_seconds_total) : 'n/a', isNum(s.cpu_seconds_total) ? 'process CPU time' : 'not exported', ''],
      ],
      'fact-grid-5',
    ),
  });

  return `<div class="bento">${prefill}${decode}${cacheEff}${prefixTrend}${kvStream}${queueStream}${totals}</div>`;
}

// ---------------------------------------------------------------- Reliability

function reliabilityView(state) {
  const s = state.snapshot;
  const interval = state.interval || {};
  const total = finishedTotal(s);
  const reasons = orderedReasons(s.finished);
  const errorRate = serverErrorRate(s);
  const pollRate = state.rolling_error_rate;
  const rejectsByReason = Object.entries(s.admission_rejections || {}).sort((a, b) => b[1] - a[1]);

  const vitals =
    `<section class="vitals" aria-label="Reliability signals">` +
    vital({ iconName: 'alert', label: 'Server error rate', value: isNum(errorRate) ? pct(errorRate, 2) : 'n/a', unit: isNum(errorRate) ? 'of finished' : 'no requests', detail: isNum(errorRate) ? `${count(s.finished?.error || 0)} error of ${count(total)} finished` : 'no finished requests yet', tone: isNum(errorRate) ? (errorRate >= 0.05 ? 'err' : errorRate > 0 ? 'warn' : 'ok') : 'muted' }) +
    vital({ iconName: 'zap', label: 'Preemptions', value: count(s.preemptions_total), unit: 'total', detail: `${signed(interval.preemptions)} in the last interval`, tone: (interval.preemptions || 0) > 0 ? 'warn' : 'accent' }) +
    vital({ iconName: 'shield', label: 'Admission rejects', value: optionalCount(s.admission_rejections_total), unit: 'total', detail: isNum(interval.admission_rejections) ? `${signed(interval.admission_rejections)} in the last interval` : 'not exported by this server', tone: (interval.admission_rejections || 0) > 0 ? 'err' : isNum(s.admission_rejections_total) ? 'accent' : 'muted' }) +
    vital({ iconName: 'refresh', label: 'Poll failures', value: isNum(pollRate) ? pct(pollRate, 1) : 'n/a', unit: isNum(pollRate) ? 'rolling 60s' : 'no polls', detail: `${state.ok_polls} ok · ${state.failed_polls} failed`, tone: isNum(pollRate) ? (pollRate >= 0.1 ? 'err' : pollRate > 0 ? 'warn' : 'ok') : 'muted' }) +
    `</section>`;

  const stack =
    total > 0
      ? `<div class="stack" aria-label="Finish reason distribution">${reasons
          .map(
            (r) =>
              `<span class="stack-seg" style="width:${((s.finished[r] / total) * 100).toFixed(1)}%;background:var(--${reasonTone(r)})" title="${esc(r)}: ${count(s.finished[r])} (${pct(s.finished[r] / total, 1)})"></span>`,
          )
          .join('')}</div>`
      : '<div class="stack stack-empty"></div>';

  const finishRows = reasons.length
    ? `<ul class="finish-list">${reasons
        .map((r) => {
          const value = s.finished[r] || 0;
          const share = total > 0 ? value / total : 0;
          const delta = interval.finished?.[r] || 0;
          return (
            `<li class="finish-row"><div class="finish-line"><span class="finish-name"><i class="swatch" style="background:var(--${reasonTone(r)})"></i>${esc(r)}</span>` +
            `<span class="finish-count">${count(value)}</span><span class="finish-share">${pct(share, 1)}</span>` +
            `<span class="finish-delta c-${delta > 0 ? reasonTone(r) : 'muted'}">${delta > 0 ? `+${count(delta)}` : '—'}</span></div>` +
            meter(share * 100, reasonTone(r)) +
            `</li>`
          );
        })
        .join('')}</ul>`
    : `<ul class="finish-list"><li class="finish-row is-empty"><div class="finish-line"><span class="finish-name muted">No completed requests recorded yet.</span><span class="finish-count muted">—</span><span class="finish-share muted">—</span><span class="finish-delta muted">—</span></div>${meter(0, 'muted')}</li></ul>`;

  const finishes = card({
    cls: 'col-5',
    kicker: 'Request outcomes',
    title: `${count(total)} finished`,
    sub: 'share of completed requests · delta from the last interval',
    body: stack + finishRows,
  });

  const engine =
    s.engine_awake === true
      ? pill('awake', 'ok')
      : s.engine_awake === false
        ? pill('sleeping', 'warn')
        : pill('state unknown', 'muted');

  const rejectReasons = rejectsByReason.length
    ? `<div class="tag-list">${rejectsByReason.map(([reason, value]) => `<span class="tag">${esc(reason)} <b>${num(value, 0)}</b></span>`).join('')}</div>`
    : `<div class="tag-list"><span class="tag muted">${s.admission_rejections == null ? 'reason — · not exported by this server' : 'no rejection reasons recorded'}</span></div>`;
  const waitingExported = isNum(s.waiting_capacity) || isNum(s.waiting_deferred);
  const waitingByReason =
    meter(
      waitingExported && s.waiting > 0 && isNum(s.waiting_capacity) ? (s.waiting_capacity / s.waiting) * 100 : 0,
      waitingExported ? 'warn' : 'muted',
    ) +
    `<div class="queue-meter-legend"><span><i class="swatch" style="background:var(--warn)"></i>capacity ${optionalNum(s.waiting_capacity)}</span><span><i class="swatch" style="background:var(--muted)"></i>deferred ${optionalNum(s.waiting_deferred)}</span>${waitingExported ? '' : '<span class="muted">Waiting-by-reason not exported by this server</span>'}</div>`;

  const queue = card({
    cls: 'col-7 queue-card',
    kicker: 'Queue pressure',
    title: 'Backpressure at a glance',
    actions: engine,
    body:
      `<div class="queue-hero"><div class="queue-figure"><strong class="${s.waiting > 0 ? 'c-warn' : 'c-ok'}">${num(s.waiting, 0)}</strong><span>waiting now</span></div>` +
      `<div class="queue-meters">` +
      `<div class="queue-meter"><div class="queue-meter-head"><span>Waiting by reason</span><span class="muted">total ${num(s.waiting, 0)}</span></div>` +
      waitingByReason + `</div>` +
      `<div class="queue-meter"><div class="queue-meter-head"><span>Admission rejections</span><span class="${(interval.admission_rejections || 0) > 0 ? 'c-err' : 'muted'}">${isNum(interval.admission_rejections) ? `${signed(interval.admission_rejections)} last interval` : 'not exported'}</span></div>` +
      `<div class="queue-meter-legend"><span>total <b>${optionalCount(s.admission_rejections_total)}</b></span><span>preemptions <b>${count(s.preemptions_total)}</b> (${signed(interval.preemptions)} interval)</span></div></div>` +
      `</div></div>` +
      `<div class="reject-block"><span class="fact-label">Rejection reasons</span>${rejectReasons}</div>`,
  });

  const pollHealth = card({
    cls: 'col-12',
    kicker: 'Poll health',
    title: 'Is the dashboard keeping up?',
    sub: 'Rolling poll-failure % over the last 60 s · colour from trailing 5 points: 0% green → errors amber → ≥10% avg red',
    actions: state.online
      ? state.health_ok === false
        ? pill('unhealthy /health', 'err')
        : pill('connected', 'ok')
      : pill('unreachable', 'err'),
    body:
      `<div class="split">` +
      `<div class="split-chart">${chartBox('rel-poll-error', 'chart-mid')}</div>` +
      `<div class="split-side">${factGrid([
        ['Poll interval', `${state.cfg.refresh_ms} ms`, `${state.cfg.timeout_ms} ms timeout`],
        ['Rolling failures', pct(pollRate, 1), 'last 60 seconds'],
        ['Polls', `${state.ok_polls} ok`, `${state.failed_polls} failed`],
        ['Last fetch', isNum(state.last_fetch_ms) ? `${num(state.last_fetch_ms, 0)} ms` : '—', age(state.age_secs)],
      ])}${state.last_error ? errorNote(state.last_error, { key: 'poll-health' }) : ''}</div>` +
      `</div>`,
  });

  return vitals + `<div class="bento">${finishes}${queue}${pollHealth}</div>`;
}

// ---------------------------------------------------------------- Speculation


function speculationView(state) {
  const s = state.snapshot;
  const interval = state.interval || {};
  const active = s.spec_drafts_total > 0;
  const acc = active ? specAcceptance(s) : null;
  const mean = active ? specMeanAccepted(s) : null;
  const draftLen = active ? specDraftLength(s) : null;

  const notice = active
    ? ''
    : `<div class="notice"><span class="notice-ico">${icon('zap', 18)}</span><div><strong>Speculative decoding is idle</strong><p>This server has not reported any draft steps. Cards below will fill in as soon as drafts are recorded.</p></div></div>`;

  const acceptance = card({
    cls: 'col-4 spec-yield-card',
    kicker: 'Acceptance',
    title: 'Draft token yield',
    body:
      `<div class="ring-row">` +
      ringGauge({
        pctValue: isNum(acc) ? acc * 100 : null,
        tone: specTone(acc),
        label: 'Accepted',
        display: isNum(acc) ? pct(acc, 1) : 'n/a',
        sub: 'draft tokens',
      }) +
      `<div class="ring-side">${fact('Accepted tokens', isNum(acc) ? count(s.spec_accepted_tokens_total) : 'n/a', 'cumulative')}${fact('Proposed tokens', isNum(acc) ? count(s.spec_draft_tokens_total) : 'n/a', 'cumulative')}</div>` +
      `</div>`,
  });

  const perDraft = card({
    cls: 'col-4',
    kicker: 'Draft step',
    title: 'Accepted draft tokens per step',
    body:
      `<div class="metric-hero"><strong class="${active ? 'c-spec' : 'muted'}">${num(mean, 2)} / ${num(draftLen, 2)}</strong><span>accepted / proposed draft tokens per step (bonus token excluded)</span></div>` +
      `<div class="bar-pair">` +
      `<div><div class="bar-pair-head"><span>Accepted draft tokens / step (bonus excl.)</span><b>${num(mean, 2)}</b></div>${meter(active && isNum(mean) && isNum(draftLen) && draftLen > 0 ? (mean / draftLen) * 100 : 0, 'spec')}</div>` +
      `<div><div class="bar-pair-head"><span>Draft steps</span><b>${count(s.spec_drafts_total)}</b></div>${meter(active ? 100 : 0, 'spec')}</div>` +
      `</div>`,
  });

  const lastInterval = card({
    cls: 'col-4',
    kicker: 'Momentum',
    title: 'Last interval',
    body:
      `<div class="metric-hero"><strong class="${isNum(interval.spec_acceptance) ? 'c-spec' : 'muted'}">${pct(interval.spec_acceptance, 1)}</strong><span>interval acceptance rate</span></div>` +
      `<div class="bar-pair">` +
      `<div><div class="bar-pair-head"><span>Accepted draft tokens / step (bonus excl.)</span><b>${num(interval.spec_mean_accepted, 2)}</b></div>${meter(active && isNum(mean) && mean > 0 && isNum(interval.spec_mean_accepted) ? Math.min(100, (interval.spec_mean_accepted / mean) * 100) : 0, 'spec')}</div>` +
      `<div><div class="bar-pair-head"><span>Session acceptance</span><b>${pct(acc, 1)}</b></div>${meter(isNum(acc) ? acc * 100 : 0, 'spec')}</div>` +
      `</div>` +
      `<p class="hint">${isNum(interval.spec_acceptance) ? 'Drafts accepted in the last interval.' : 'No drafts in the last interval.'}</p>`,
  });

  const trend = card({
    cls: 'col-7',
    kicker: 'Acceptance trend',
    title: 'Yield over time',
    actions: pill(isNum(acc) ? `${pct(acc, 1)} session` : 'n/a', isNum(acc) ? 'spec' : 'muted'),
    body: chartBox('spec-trend', 'chart-mid'),
  });

  const byPosition = card({
    cls: 'col-5',
    kicker: 'Draft positions',
    title: 'Per-position acceptance',
    sub: 'accepted tokens at each draft position ÷ total draft steps',
    body: positionsBody(s),
  });

  return notice + `<div class="bento">${acceptance}${perDraft}${lastInterval}${trend}${byPosition}</div>`;
}


// ---------------------------------------------------------------- Empty and API-only

function waitingView(view, state) {
  const meta = viewMeta(view);
  const detail = state.last_error
    ? errorNote(state.last_error, { prefix: 'Last poll error: ', key: 'waiting' })
    : state.ever_ok
      ? '<p class="muted">The target answered, but no metrics snapshot has arrived yet.</p>'
      : `<p class="muted">Waiting for the first scrape of <span class="mono">${esc(state.cfg.url)}</span> (timeout ${state.cfg.timeout_ms} ms).</p>`;
  return (
    `<section class="state-card">` +
    `<div class="radar" aria-hidden="true"><span></span><span></span><span></span>${icon('activity', 22)}</div>` +
    `<h2>Listening for metrics</h2>` +
    `<p class="kicker">${esc(meta.label)}</p>` +
    detail +
    `<p class="hint">${esc(meta.title)} renders as soon as <code>/metrics</code> answers with a supported format. Pending scrapes: ${state.ok_polls} ok · ${state.failed_polls} failed.</p>` +
    `<div class="state-actions"><button type="button" class="btn primary" data-action="refresh">${icon('refresh', 14)}Refresh now</button><button type="button" class="btn" data-action="tab" data-tab="probes">${icon('broadcast', 14)}Open live probes</button></div>` +
    `</section>`
  );
}

function apiOnlyView(view, state) {
  const meta = viewMeta(view);
  const models = state.models || [];
  const facts = factGrid([
    ['Target server', `<span class="mono">${esc(state.cfg.url)}</span>`, 'reachable'],
    ['Version', esc(state.version ?? '—'), 'from /version'],
    ['Models', esc(models.length ? models.join(', ') : '—'), `${models.length} listed`],
    ['Probe model', esc(state.selected_model ?? '—'), 'from /v1/models'],
    ['Fingerprint', `<span class="mono">${esc(truncate(state.fingerprint ?? '—', 28))}</span>`, 'system_fingerprint'],
    ['Last success', age(state.age_secs), isNum(state.last_fetch_ms) ? `${num(state.last_fetch_ms, 0)} ms fetch` : 'fetch —'],
  ], 'fact-grid-3');
  return (
    `<section class="state-card api-only-card">` +
    `<div class="api-badge">${icon('broadcast', 22)}<span>API-only mode</span></div>` +
    `<h2>${esc(meta.title)} needs /metrics</h2>` +
    `<p class="state-card-lead muted">The target is online, but ${esc(state.metrics_note || 'no compatible metrics endpoint was found')}. Health, version, model discovery and the live probe still work.</p>` +
    (state.health_ok === false
      ? `<p class="error-note">${icon('alert', 14)}<span><code>/health</code> is reporting an unhealthy engine while the API still answers; probes may fail until workers recover.</span></p>`
      : '') +
    facts +
    `<div class="state-actions"><button type="button" class="btn primary" data-action="tab" data-tab="probes">${icon('broadcast', 14)}Open live probes</button><button type="button" class="btn" data-action="refresh">${icon('refresh', 14)}Refresh now</button></div>` +
    `</section>`
  );
}


// ---------------------------------------------------------------- entry points

export function renderView(view, state, ui) {
  if (view === 'probes') return renderProbes(state);
  if (state.api_only) return apiOnlyView(view, state);
  if (!state.snapshot) return waitingView(view, state);
  switch (view) {
    case 'latency':
      return latencyView(state, ui);
    case 'engine':
      return engineView(state);
    case 'reliability':
      return reliabilityView(state);
    case 'speculation':
      return speculationView(state);
    default:
      return overviewView(state);
  }
}

function spectrumTipHtml(track, near) {
  const data = track.dataset;
  const context = data.spectrumContext ? ` · ${data.spectrumContext}` : '';
  const row = (key, marker, name, value) =>
    `<div class="tip-row${near === key ? ' is-near' : ''}"><span class="tip-marker ${marker}"></span><span class="tip-name">${esc(name)}</span><span class="tip-val">${esc(value)}</span></div>`;
  const rows =
    row('band', 'is-band', 'band p50 → p99', `${data.spectrumP50 || '—'} → ${data.spectrumP99 || '—'}`) +
    row('p95', 'is-p95', 'p95 tick', data.spectrumP95 || '—') +
    row('avg', 'is-avg', 'avg dot', data.spectrumAvg || '—');
  const meta = data.spectrumMeta ? `<div class="tip-meta">${esc(data.spectrumMeta)}</div>` : '';
  return `<div class="tip-head">${esc(`${data.spectrumLabel || ''}${context}`)}</div>${rows}${meta}`;
}

const SPECTRUM_ROOT_IDS = new WeakMap();
const SPECTRUM_TRACK_CONTROLS = new WeakMap();
const SPECTRUM_CANDIDATES = [
  ['spectrumP50Pos', 'band'],
  ['spectrumP95Pos', 'p95'],
  ['spectrumP99Pos', 'band'],
  ['spectrumAvgPos', 'avg'],
];
let nextSpectrumRootId = 1;
let activeSpectrumTip = null;

function spectrumRootId(root) {
  let id = SPECTRUM_ROOT_IDS.get(root);
  if (!id) {
    id = nextSpectrumRootId;
    nextSpectrumRootId += 1;
    SPECTRUM_ROOT_IDS.set(root, id);
  }
  return id;
}

function spectrumTrackControl(track) {
  const existing = SPECTRUM_TRACK_CONTROLS.get(track);
  if (existing) return existing;
  const control = {
    track,
    binding: null,
    nearFor(clientX) {
      const rect = track.getBoundingClientRect();
      if (!rect.width) return null;
      const position = ((clientX - rect.left) / rect.width) * 100;
      let nearest = null;
      let best = Infinity;
      for (const [field, markerKey] of SPECTRUM_CANDIDATES) {
        const marker = Number(track.dataset[field]);
        if (!Number.isFinite(marker)) continue;
        const distance = Math.abs(position - marker);
        if (distance < best) {
          best = distance;
          nearest = markerKey;
        }
      }
      return nearest;
    },
    apply(clientX, clientY) {
      const near = control.nearFor(clientX);
      if (near) track.dataset.near = near;
      else delete track.dataset.near;
      showTooltip(
        document.getElementById('tip'),
        spectrumTipHtml(track, near),
        clientX,
        clientY,
        control.binding.owner,
      );
    },
    showAtPointer(clientX, clientY) {
      control.apply(clientX, clientY);
    },
    showAtCenter() {
      const rect = track.getBoundingClientRect();
      control.apply(rect.left + rect.width / 2, rect.top + rect.height / 2);
    },
    clear() {
      delete track.dataset.near;
      hideTooltip(document.getElementById('tip'), control.binding.owner);
    },
  };
  track.addEventListener('pointermove', (event) => {
    if (!track.isConnected || !control.binding) return;
    const { root, key, owner } = control.binding;
    activeSpectrumTip = {
      root,
      key,
      owner,
      mode: 'pointer',
      clientX: event.clientX,
      clientY: event.clientY,
    };
    control.showAtPointer(event.clientX, event.clientY);
  });
  track.addEventListener('pointerleave', () => {
    if (!track.isConnected || !control.binding) return;
    if (activeSpectrumTip?.owner !== control.binding.owner || activeSpectrumTip.mode !== 'pointer')
      return;
    activeSpectrumTip = null;
    control.clear();
  });
  track.addEventListener('focus', () => {
    if (!track.isConnected || !control.binding) return;
    const { root, key, owner } = control.binding;
    activeSpectrumTip = { root, key, owner, mode: 'focus' };
    control.showAtCenter();
  });
  track.addEventListener('blur', () => {
    if (!track.isConnected || !control.binding) return;
    if (activeSpectrumTip?.owner !== control.binding.owner || activeSpectrumTip.mode !== 'focus')
      return;
    activeSpectrumTip = null;
    control.clear();
  });
  SPECTRUM_TRACK_CONTROLS.set(track, control);
  return control;
}

function attachSpectrumTooltips(root) {
  const rootId = spectrumRootId(root);
  const controls = new Map();
  const seen = new Map();
  for (const track of root.querySelectorAll('.spectrum-track[data-spectrum-label]')) {
    const base = `${track.dataset.spectrumLabel || ''}\u0000${track.dataset.spectrumContext || ''}`;
    const occurrence = seen.get(base) || 0;
    seen.set(base, occurrence + 1);
    const key = `${base}\u0000${occurrence}`;
    const owner = `spectrum:${rootId}:${key}`;
    const control = spectrumTrackControl(track);
    control.binding = { root, key, owner };
    controls.set(key, control);
  }

  const tip = document.getElementById('tip');
  const prior = activeSpectrumTip;
  if (!prior || prior.root !== root) return;
  const control = controls.get(prior.key);
  if (!control) {
    hideTooltip(tip, prior.owner);
    activeSpectrumTip = null;
    return;
  }
  if (prior.mode === 'pointer' && Number.isFinite(prior.clientX) && Number.isFinite(prior.clientY)) {
    const target = document.elementFromPoint(prior.clientX, prior.clientY);
    if (target && control.track.contains(target)) {
      control.showAtPointer(prior.clientX, prior.clientY);
    } else {
      control.clear();
      activeSpectrumTip = null;
    }
  } else if (prior.mode === 'focus') {
    control.showAtCenter();
  }
}

export function mountCharts(root, state, ui) {
  const history = state.history || {};
  const sampleSecs = isNum(history.step_ms)
    ? history.step_ms / 1000
    : (state.cfg?.refresh_ms || 1000) / 1000;
  const windowSecsValue = isNum(history.window_ms) ? history.window_ms / 1000 : null;
  const shortDesktop = window.matchMedia('(min-width: 1081px) and (max-height: 840px)').matches;
  const veryShortDesktop = window.matchMedia('(min-width: 1081px) and (max-height: 790px)').matches;
  const pctAxis = (v) => `${v.toFixed(0)}%`;
  const msAxis = (v) => durationMs(v);
  const probes = state.probes || [];
  const probeChartHeight = (veryShortDesktop ? 124 : shortDesktop ? 134 : 140) - 26;
  const color = themeColor;
  const series = { prefill: hist(state, 'prefill_tps'), decode: hist(state, 'decode_tps') };
  const pollHistory = hist(state, 'poll_error');
  const pollTone = pollHealthTone(pollHistory);
  const configs = {
    'ov-throughput': {
      series: [
        { name: 'Prefill tok/s', values: series.prefill, color: color('--prefill') },
        { name: 'Decode tok/s', values: series.decode, color: color('--decode') },
      ],
      area: false,
      height: veryShortDesktop ? 88 : shortDesktop ? 98 : 132,
      empty: 'waiting for interval samples…',
    },
    'lat-ttft': {
      series: [{ name: 'TTFT p95', values: hist(state, 'ttft_p95_ms'), color: color('--latency') }],
      format: msAxis,
      area: true,
      empty: 'waiting for requests to complete…',
    },
    'lat-e2e': {
      series: [{ name: 'E2E p95', values: hist(state, 'e2e_p95_ms'), color: color('--decode') }],
      format: msAxis,
      area: true,
      empty: 'waiting for requests to complete…',
    },
    'eng-prefill': {
      series: [{ name: 'Prefill tok/s', values: series.prefill, color: color('--prefill') }],
      area: true,
    },
    'eng-decode': {
      series: [{ name: 'Decode tok/s', values: series.decode, color: color('--decode') }],
      area: true,
    },
    'eng-prefix': {
      series: [{ name: 'Prefix hit %', values: hist(state, 'prefix_hit'), color: color('--cache') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
    },
    'eng-kv': {
      series: [{ name: 'KV cache %', values: hist(state, 'kv_percent'), color: color('--cache') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
    },
    'eng-queue': {
      series: [
        { name: 'Running', values: hist(state, 'running'), color: color('--decode') },
        { name: 'Waiting', values: hist(state, 'waiting'), color: color('--warn') },
      ],
      format: (v) => count(v),
    },
    'rel-poll-error': {
      series: [{ name: 'Poll failure %', values: pollHistory, color: color(`--${pollTone}`) }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
      empty: 'no polls recorded yet',
    },
    'spec-trend': {
      series: [{ name: 'Acceptance %', values: hist(state, 'spec_accept'), color: color('--spec') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
      empty: 'waiting for draft samples…',
    },
    'probe-ttft': {
      series: [{ name: 'TTFT ms', values: probes.map((p) => (isNum(p.ttft_ms) ? p.ttft_ms : null)), color: color('--latency') }],
      format: msAxis,
      area: true,
      height: probeChartHeight,
      empty: 'run a probe to see its TTFT trend',
      xLabels: (i) => `#${i + 1}`,
    },
    'probe-tps': {
      series: [{ name: 'tok/s', values: probes.map((p) => (isNum(p.tokens_per_sec) ? p.tokens_per_sec : null)), color: color('--decode') }],
      area: true,
      height: probeChartHeight,
      empty: 'run a probe to see its decode-rate trend',
      xLabels: (i) => `#${i + 1}`,
    },
    'insp-running': {
      series: [{ name: 'Running', values: hist(state, 'running'), color: color('--decode') }],
      area: true,
      format: (v) => count(v),
      empty: 'no history yet',
    },
    'insp-waiting': {
      series: [{ name: 'Waiting', values: hist(state, 'waiting'), color: color('--warn') }],
      area: true,
      format: (v) => count(v),
      empty: 'no history yet',
    },
    'insp-kv': {
      series: [{ name: 'KV cache %', values: hist(state, 'kv_percent'), color: color('--cache') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
      empty: 'no history yet',
    },
    'insp-prefix': {
      series: [{ name: 'Prefix hit %', values: hist(state, 'prefix_hit'), color: color('--cache') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
      empty: 'no history yet',
    },
    'insp-spec': {
      series: [{ name: 'Acceptance %', values: hist(state, 'spec_accept'), color: color('--spec') }],
      format: pctAxis,
      yMin: 0,
      yMax: 100,
      area: true,
      empty: 'no history yet',
    },
    'insp-ttft': {
      series: [{ name: 'TTFT p95', values: hist(state, 'ttft_p95_ms'), color: color('--latency') }],
      format: msAxis,
      area: true,
      empty: 'waiting for requests to complete…',
    },
    'insp-e2e': {
      series: [{ name: 'E2E p95', values: hist(state, 'e2e_p95_ms'), color: color('--decode') }],
      format: msAxis,
      area: true,
      empty: 'waiting for requests to complete…',
    },
  };
  const sparkConfigs = {
    running: { values: hist(state, 'running'), color: color('--decode') },
    waiting: { values: hist(state, 'waiting'), color: color('--warn') },
    prefix: { values: hist(state, 'prefix_hit'), color: color('--cache') },
    spec: { values: hist(state, 'spec_accept'), color: color('--spec') },
    poll: { values: pollHistory, color: color(`--${pollTone}`) },
  };

  for (const el of root.querySelectorAll('[data-chart]')) {
    const cfg = configs[el.dataset.chart];
    if (cfg) {
      renderChart(el, {
        ...cfg,
        sampleSecs: cfg.xLabels ? null : sampleSecs,
        windowSecs: cfg.xLabels ? null : windowSecsValue,
        showAverage: Boolean(ui?.showAverage) && cfg.average !== false,
      });
    }
  }
  for (const el of root.querySelectorAll('[data-spark]')) {
    const cfg = sparkConfigs[el.dataset.spark];
    if (cfg) renderSparkline(el, cfg);
  }
  attachSpectrumTooltips(root);
  mountNoteTips(root);
  pruneDetachedChartTooltip();
}

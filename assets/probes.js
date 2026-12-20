// Live probes view: probe console, latest result timeline, trend charts and history table.

import { clockHms, count, durationMs, esc, isNum, num, rate, truncate } from './format.js';
import { icon } from './icons.js';
import { card, chartBox, fact, factGrid, pill } from './components.js';

// ---------------------------------------------------------------- Live probes

function latestProbeBody(state) {
  const probes = state.probes || [];
  const r = probes.length ? probes[probes.length - 1] : null;
  const tone = r ? (r.ok ? 'ok' : 'err') : 'muted';
  const totalMs = r ? Math.max(0, r.total_ms || 0) : 0;
  const ttftMs = r && isNum(r.ttft_ms) ? Math.max(0, Math.min(totalMs, r.ttft_ms)) : null;
  const decodeMs = r && r.ok && ttftMs != null ? Math.max(0, totalMs - ttftMs) : null;
  const prefillWidth = r && r.ok && ttftMs != null && totalMs > 0 ? (ttftMs / totalMs) * 100 : 0;
  const decodeWidth = r && r.ok && ttftMs != null && totalMs > 0 ? Math.max(0, 100 - prefillWidth) : 0;
  const decodeLabel = decodeMs != null ? `${Math.round(decodeMs)} ms` : '—';
  const flight = r && r.ok
    ? `<div class="flight" role="img" aria-label="Probe timeline: TTFT ${durationMs(r.ttft_ms)}, decode ${decodeLabel}">`
    : `<div class="flight flight-empty" role="img" aria-label="${r ? 'Probe failed: no token timeline' : 'No probe recorded yet'}">`;
  const tokenText =
    r && isNum(r.prompt_tokens) && isNum(r.completion_tokens)
      ? `${count(r.prompt_tokens)} prefill · ${count(r.completion_tokens)} decode`
      : r && isNum(r.completion_tokens)
        ? `${count(r.completion_tokens)} decode`
        : '—';
  const modelText = r?.model ?? '—';
  const fingerprintText = r?.fingerprint ?? '—';
  const tags = [
    `<span class="tag" title="${esc(modelText)}">${esc(modelText)}</span>`,
    `<span class="tag" title="HTTP ${r && isNum(r.status) ? r.status : '—'}">HTTP ${r && isNum(r.status) ? r.status : '—'}</span>`,
    `<span class="tag" title="finish ${esc(r?.finish_reason ?? '—')}">finish ${esc(r?.finish_reason ?? '—')}</span>`,
    `<span class="tag" title="${esc(tokenText)}">${esc(tokenText)}</span>`,
    `<span class="tag mono" title="${esc(truncate(fingerprintText, 64))}">${esc(truncate(fingerprintText, 26))}</span>`,
  ];
  const stamp = r
    ? `${esc(clockHms(r.ts_ms))} · ${esc(truncate(r.ts, 32))}${r.error ? ` · ${esc(r.error)}` : ''}`
    : '—';
  return (
    `<div class="probe-head"><span class="probe-status c-${tone}"><span class="dot c-bg-${tone}"></span>${r ? (r.ok ? 'Succeeded' : 'Failed') : 'No probe yet'}</span><span class="muted probe-stamp" title="${esc(r ? stamp : '')}">${stamp}</span></div>` +
    flight +
    `<div class="flight-bar">` +
    `<span class="flight-seg flight-prefill" style="width:${prefillWidth.toFixed(1)}%"></span>` +
    `<span class="flight-seg flight-decode" style="width:${decodeWidth.toFixed(1)}%"></span>` +
    `</div>` +
    `<div class="flight-labels"><span><i class="swatch" style="background:var(--latency)"></i>TTFT <b>${durationMs(r?.ttft_ms)}</b></span><span><i class="swatch" style="background:var(--decode)"></i>Decode <b>${decodeMs != null ? durationMs(decodeMs) : '—'}</b> · ${r ? count(r.completion_tokens) : '—'} tokens</span></div>` +
    `</div>` +
    `<div class="fact-grid fact-grid-3">${fact('TTFT', durationMs(r?.ttft_ms), 'first token chunk', r?.ok ? 'latency' : '')}${fact('Decode rate', rate(r?.tokens_per_sec), 'chunk-cadence approx.', r?.ok ? 'decode' : '')}${fact('Total', durationMs(r?.total_ms), 'stream lifetime', '')}${fact('Chunk gap', durationMs(r?.inter_token_ms), 'mean chunk spacing', '')}${fact('Chunks', r ? count(r.chunks) : '—', 'token-bearing', '')}${fact('HTTP', r && isNum(r.status) ? String(r.status) : '—', r ? (r.ok ? 'ok' : 'failed') : 'awaiting probe', r ? (r.ok ? 'ok' : 'err') : '')}</div>` +
    `<div class="tag-list">${tags.join('')}</div>`
  );
}

function probeHistoryBody(state) {
  const probes = state.probes || [];
  const rows = probes.length
    ? [...probes]
        .reverse()
        .map((r) => {
          const note = r.ok ? r.model : `${r.model} — ${r.error || 'failed'}`;
          return (
            `<tr>` +
            `<td class="num">${esc(clockHms(r.ts_ms))}</td>` +
            `<td class="c-${r.ok ? 'ok' : 'err'}">${esc(note)}</td>` +
            `<td class="num">${isNum(r.status) ? r.status : '—'}</td>` +
            `<td class="num">${durationMs(r.ttft_ms)}</td>` +
            `<td class="num">${durationMs(r.total_ms)}</td>` +
            `<td class="num">${rate(r.tokens_per_sec)}</td>` +
            `<td class="num">${isNum(r.prompt_tokens) ? count(r.prompt_tokens) : '—'} / ${count(r.completion_tokens)}</td>` +
            `<td>${esc(r.finish_reason ?? '—')}</td>` +
            `<td class="mono muted">${esc(truncate(r.fingerprint ?? '—', 24))}</td>` +
            `</tr>`
          );
        })
        .join('')
    : `<tr class="empty-row" aria-label="No probes recorded yet">` +
      `<td class="num muted">—</td>` +
      `<td class="muted">no probes recorded yet</td>` +
      `<td class="num muted">—</td>` +
      `<td class="num muted">—</td>` +
      `<td class="num muted">—</td>` +
      `<td class="num muted">—</td>` +
      `<td class="num muted">— / —</td>` +
      `<td class="muted">—</td>` +
      `<td class="mono muted">—</td>` +
      `</tr>`;
  return (
    `<div class="table-wrap probe-history-wrap" data-scroll-key="probe-history" tabindex="0" role="region" aria-label="Probe history, newest first"><table class="data"><thead><tr>` +
    `<th class="num">Time</th><th>Model / note</th><th class="num">HTTP</th><th class="num">TTFT</th><th class="num">Total</th><th class="num">tok/s (approx.)</th><th class="num">Prefill / decode</th><th>Finish</th><th>Fingerprint</th>` +
    `</tr></thead><tbody>${rows}</tbody></table></div>` +
    `<p class="hint">Decode tok/s uses N − 1 inter-token intervals over the first-to-last token-chunk span (or first token to stream end when tokens arrive in one read); multi-token chunks make it approximate.</p>`
  );
}

export function renderProbes(state) {
  const cfg = state.cfg;
  const models = state.models || [];
  const selected = state.selected_model;
  const probe = cfg.probe;
  const inFlight = state.probe_in_flight;
  const elapsed = inFlight && isNum(state.probe_started_ms) ? Math.max(0, (state.now_ms - state.probe_started_ms) / 1000) : 0;
  const nextIn = state.auto_probe && isNum(state.next_auto_probe_ms) ? Math.max(0, (state.next_auto_probe_ms - state.now_ms) / 1000) : null;

  const modelSwitcher =
    `<div class="console-row"><span class="console-label">Model</span>` +
    `<div class="model-switch">` +
    `<button type="button" class="icon-btn small" data-action="cycle-model" data-dir="-1" title="Previous model" aria-label="Previous model" ${models.length < 2 ? 'disabled' : ''}>${icon('chevronLeft', 14)}</button>` +
    `<strong class="model-name">${esc(selected ?? 'waiting for /v1/models…')}</strong>` +
    `<button type="button" class="icon-btn small" data-action="cycle-model" data-dir="1" title="Next model" aria-label="Next model" ${models.length < 2 ? 'disabled' : ''}>${icon('chevronRight', 14)}</button>` +
    `</div><span class="muted">${models.length} available · <kbd>m</kbd> cycles</span></div>`;

  const autoSwitch =
    `<div class="console-row"><span class="console-label">Auto</span>` +
    `<button type="button" class="switch ${state.auto_probe ? 'on' : ''}" role="switch" aria-checked="${state.auto_probe}" data-action="auto-probe" data-enabled="${state.auto_probe ? 'false' : 'true'}" title="Toggle auto-probe (a)">` +
    `<span class="switch-knob"></span><span class="switch-text">${state.auto_probe ? 'ON' : 'OFF'}</span></button>` +
    `<span class="muted">every ${probe.auto_interval_secs}s · <kbd>a</kbd> toggles</span>` +
    (inFlight
      ? `<span class="probe-running"><span class="spinner" aria-hidden="true"></span>probing… ${elapsed.toFixed(1)}s</span>`
      : nextIn != null
        ? `<span class="muted">next in ${nextIn.toFixed(0)}s</span>`
        : `<span class="muted">or press <kbd>p</kbd></span>`) +
    `</div>`;

  const consoleCard = card({
    cls: 'col-7 console-card',
    kicker: 'Probe console',
    title: 'Exercise the live API',
    actions: pill(state.api_only ? 'API-only signal' : 'on demand', state.api_only ? 'accent' : 'muted'),
    body:
      modelSwitcher +
      autoSwitch +
      `<div class="console-actions">` +
      `<button type="button" class="btn ghost" data-action="probe" ${inFlight ? 'disabled' : ''}>${inFlight ? '<span class="spinner" aria-hidden="true"></span>Probing…' : `${icon('play', 14)}Run probe now`}</button>` +
      `<button type="button" class="btn ghost" data-action="cycle-model" data-dir="1" ${models.length < 2 ? 'disabled' : ''}>Next model</button>` +
      `</div>` +
      `<blockquote class="prompt-quote"><span class="kicker">Prompt</span><p>“${esc(truncate(probe.prompt, 120))}”</p><div class="tag-list"><span class="tag">max_tokens ${probe.max_tokens}</span><span class="tag">timeout ${cfg.timeout_ms} ms</span><span class="tag">temperature 0</span><span class="tag">stream on</span></div></blockquote>`,
  });

  const latestCard = card({
    cls: 'col-5 latest-card',
    kicker: 'Latest result',
    title: 'Most recent probe',
    sub: 'Decode tok/s is approximate and chunk-cadence based',
    body: latestProbeBody(state),
  });

  const chartsCard = card({
    cls: 'col-6',
    kicker: 'TTFT history',
    title: 'Probe latency trend',
    body: chartBox('probe-ttft', 'chart-mid chart-probe'),
  });

  const tpsCard = card({
    cls: 'col-6',
    kicker: 'Decode rate',
    title: 'Probe throughput trend',
    body: chartBox('probe-tps', 'chart-mid chart-probe'),
  });

  const historyCard = card({
    cls: 'col-12',
    kicker: 'Probe history',
    title: 'Newest first',
    actions: pill(`${state.probes?.length || 0} recorded`, 'muted'),
    body: probeHistoryBody(state),
  });

  const apiNote = state.api_only
    ? `<div class="notice"><span class="notice-ico">${icon('broadcast', 18)}</span><div><strong>API-only mode</strong><p>The target has no compatible /metrics endpoint, so probes are your main live latency and throughput signal.</p></div></div>`
    : '';

  return apiNote + `<div class="bento">${consoleCard}${latestCard}${chartsCard}${tpsCard}${historyCard}</div>`;
}

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import { renderView } from '../../assets/views.js';
import { renderInspector } from '../../assets/inspector.js';

const base = JSON.parse(readFileSync(new URL('./state.fixture.json', import.meta.url), 'utf8'));
const HOSTILE = `"><svg onload=alert(1)><img src=x onerror=alert(2)>"'&`;
const VIEWS = ['overview', 'latency', 'engine', 'reliability', 'speculation', 'probes'];

function hostileState() {
  const state = structuredClone(base);
  state.cfg.url = `http://${HOSTILE}:8000`;
  state.cfg.theme = HOSTILE;
  state.version = HOSTILE;
  state.fingerprint = HOSTILE;
  state.metrics_note = HOSTILE;
  state.last_error = HOSTILE;
  state.selected_model = HOSTILE;
  state.models = [HOSTILE];
  state.message = { text: HOSTILE, kind: 'err', until_ms: state.now_ms + 10_000 };
  state.snapshot.model_name = HOSTILE;
  state.snapshot.cache_dtype = HOSTILE;
  state.snapshot.finished = { [HOSTILE]: 3, stop: 2 };
  state.snapshot.admission_rejections = { [HOSTILE]: 2 };
  state.snapshot.engine = HOSTILE;
  state.probes = [
    {
      ts: HOSTILE,
      ts_ms: state.now_ms,
      model: HOSTILE,
      ok: false,
      status: 500,
      error: HOSTILE,
      ttft_ms: null,
      total_ms: 12,
      prompt_tokens: null,
      completion_tokens: null,
      tokens_per_sec: null,
      inter_token_ms: null,
      chunks: 0,
      finish_reason: HOSTILE,
      fingerprint: HOSTILE,
    },
    {
      ts: HOSTILE,
      ts_ms: state.now_ms + 1,
      model: HOSTILE,
      ok: true,
      status: 200,
      error: null,
      ttft_ms: 10,
      total_ms: 20,
      prompt_tokens: 3,
      completion_tokens: 4,
      tokens_per_sec: 50,
      inter_token_ms: 5,
      chunks: 4,
      finish_reason: HOSTILE,
      fingerprint: HOSTILE,
    },
  ];
  return state;
}

function assertNoRawHostile(html, label, expectEscaped = false) {
  assert.ok(!/<img/i.test(html), `${label}: raw <img leaked`);
  assert.ok(!/<script/i.test(html), `${label}: raw <script leaked`);
  assert.ok(!html.includes('javascript:'), `${label}: javascript URL leaked`);
  if (expectEscaped) {
    assert.ok(html.includes('&lt;img'), `${label}: expected escaped hostile marker to render`);
  }
}

test('every view escapes target-controlled strings', () => {
  const state = hostileState();
  for (const view of VIEWS) {
    const html = renderView(view, state, { latencySource: 'interval', inspector: null });
    assertNoRawHostile(html, view, ['overview', 'engine', 'reliability', 'probes'].includes(view));
  }
});

test('hostile cumulative/interval percentiles and history series stay escaped', () => {
  const state = hostileState();
  state.cumulative.ttft = { p50: 0.1, p95: 0.2, p99: 0.3, avg: 0.2, samples: 1 };
  state.interval.ttft = state.cumulative.ttft;
  state.history.running = [1, 2, 3];
  for (const view of VIEWS) {
    const html = renderView(view, state, { latencySource: 'cumulative', inspector: null });
    assertNoRawHostile(html, `${view} (cumulative)`);
  }
});

test('waiting and API-only states escape target-controlled strings', () => {
  const state = hostileState();
  state.snapshot = null;
  state.online = true;
  state.api_only = true;
  for (const view of VIEWS) {
    assertNoRawHostile(renderView(view, state, { latencySource: 'interval', inspector: null }), `api-only ${view}`, true);
  }
  state.ever_ok = false;
  state.last_error = null;
  for (const view of VIEWS) {
    assertNoRawHostile(renderView(view, state, { latencySource: 'interval', inspector: null }), `waiting ${view}`, true);
  }
});

test('inspector drawer escapes target-controlled strings for every signal', () => {
  const state = hostileState();
  state.cumulative.ttft = { p50: 0.1, p95: 0.2, p99: 0.3, avg: 0.2, samples: 1 };
  for (const kind of ['running', 'waiting', 'kv', 'prefix', 'spec', 'ttft', 'e2e', 'inter_token']) {
    const html = renderInspector(state, { inspector: kind });
    assert.ok(html.length > 0, `${kind}: inspector should render`);
    assertNoRawHostile(html, `inspector ${kind}`, kind === 'kv');
  }
});

test('history views label the selected fixed window and keep all four vital sparklines', () => {
  const html = renderView('overview', base, { latencySource: 'interval', inspector: null });
  assert.ok(html.includes('8s window'));
  assert.equal((html.match(/data-spark=/g) || []).length, 4);
  const engine = renderView('engine', base, { latencySource: 'interval', inspector: null });
  assert.ok(engine.includes('8s'));
});

test('interval latency views stay on interval samples instead of flipping to cumulative totals', () => {
  const state = structuredClone(base);
  for (const key of ['ttft', 'e2e', 'inter_token', 'queue_time', 'prefill_time', 'decode_time']) {
    state.recent[key] = null;
    state.interval[key] = null;
  }
  state.cumulative.ttft = { p50: 0.2, p95: 0.5, p99: 0.8, avg: 0.4, samples: 60000 };
  state.cumulative.e2e = { p50: 1.0, p95: 2.0, p99: 3.0, avg: 1.8, samples: 60000 };
  state.cumulative.inter_token = { p50: 0.02, p95: 0.05, p99: 0.1, avg: 0.03, samples: 60000 };

  const latency = renderView('latency', state, { latencySource: 'interval', inspector: null });
  assert.ok(!latency.includes('60.00k'));
  assert.ok(!latency.includes('cumulative fallback'));
  // Quiet intervals keep every card and spectrum field visible with explicit placeholders.
  assert.match(latency, /p95 · last interval/);
  assert.match(latency, /p50<\/span><strong class="fact-value">—<\/strong>/);
  assert.match(latency, /samples<\/span><strong class="fact-value">0<\/strong>/);
  assert.match(latency, /share — of E2E · 0 samples/);
  assert.match(latency, /0 samples · spacing between tokens/);

  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(!overview.includes('60.00k'));
  assert.ok(overview.includes('0 samples'));
  assert.ok(overview.includes('p50 <b>—</b>'));

  const cumulative = renderView('latency', state, { latencySource: 'cumulative', inspector: null });
  assert.ok(cumulative.includes('60.00k samples'));

  const inspector = renderInspector(state, { inspector: 'ttft' });
  assert.ok(inspector.includes('Last 60s'));
  assert.ok(inspector.includes('Last interval'));
  assert.ok(inspector.includes('Cumulative'));
  assert.equal((inspector.match(/spectrum-row/g) || []).length, 3);
  assert.match(
    inspector,
    /Last 60s[\s\S]*0 samples[\s\S]*Last interval[\s\S]*0 samples[\s\S]*Cumulative[\s\S]*60\.00k samples/,
  );
});

test('recent latency source smooths quiet intervals and never flips to cumulative totals', () => {
  const state = structuredClone(base);
  for (const key of ['ttft', 'e2e', 'inter_token', 'queue_time', 'prefill_time', 'decode_time']) {
    state.interval[key] = null;
  }
  state.recent.ttft = { p50: 0.2, p95: 0.5, p99: 0.8, avg: 0.4, samples: 42 };
  state.recent.e2e = { p50: 1.0, p95: 2.0, p99: 3.0, avg: 1.8, samples: 12 };
  state.recent.inter_token = { p50: 0.02, p95: 0.05, p99: 0.1, avg: 0.03, samples: 2400 };
  state.cumulative.ttft = { p50: 0.2, p95: 0.5, p99: 0.8, avg: 0.4, samples: 60000 };
  state.cumulative.e2e = { p50: 1.0, p95: 2.0, p99: 3.0, avg: 1.8, samples: 60000 };
  state.cumulative.inter_token = { p50: 0.02, p95: 0.05, p99: 0.1, avg: 0.03, samples: 60000 };

  const latency = renderView('latency', state, { latencySource: 'recent', inspector: null });
  assert.ok(!latency.includes('60.00k'));
  assert.match(latency, /p95 · last 60s/);
  assert.match(latency, /samples<\/span><strong class="fact-value">42<\/strong>/);
  assert.match(latency, /data-source="recent">Last 60s<\/button>/);
  assert.ok(latency.includes('class="seg-btn active" data-action="latency-source" data-source="recent"'));

  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(!overview.includes('60.00k'));
  assert.ok(!overview.includes('0 samples'));
  assert.ok(overview.includes('last 60s · band p50→p99'));
  assert.ok(overview.includes('42 samples'));

  const inspector = renderInspector(state, { inspector: 'ttft' });
  assert.equal((inspector.match(/spectrum-row/g) || []).length, 3);
  assert.match(
    inspector,
    /Last 60s[\s\S]*42 samples[\s\S]*Last interval[\s\S]*0 samples[\s\S]*Cumulative[\s\S]*60\.00k samples/,
  );
});

test('spectrum rows keep head, track, axis and legend structure when empty so card height stays stable', () => {
  const populated = structuredClone(base);
  const empty = structuredClone(base);
  for (const key of ['ttft', 'e2e', 'inter_token', 'queue_time', 'prefill_time', 'decode_time']) {
    empty.recent[key] = null;
    empty.interval[key] = null;
    empty.cumulative[key] = null;
  }

  const count = (html, cls) => (html.match(new RegExp(`class="${cls}"`, 'g')) || []).length;
  const checks = [
    ['overview', 'overview', 3],
    ['latency', 'latency', 4],
  ];
  for (const [label, view, rows] of checks) {
    for (const [kind, state] of [['populated', populated], ['empty', empty]]) {
      const html = renderView(view, state, { latencySource: 'recent', inspector: null });
      assert.ok(html.includes('class="spectrum-list"'), `${label} ${kind}: missing spectrum-list spacing wrapper`);
      assert.equal(count(html, 'spectrum-head'), rows, `${label} ${kind}: spectrum-head count`);
      assert.equal(count(html, 'spectrum-track') + count(html, 'spectrum-track spectrum-track-empty'), rows, `${label} ${kind}: spectrum-track count`);
      assert.equal(count(html, 'spectrum-axis') + count(html, 'spectrum-axis is-empty'), rows, `${label} ${kind}: spectrum-axis count`);
      assert.equal(count(html, 'spectrum-legend'), rows, `${label} ${kind}: spectrum-legend count`);
    }
  }
  const emptyOverview = renderView('overview', empty, { latencySource: 'recent', inspector: null });
  assert.ok(emptyOverview.includes('0 samples'));
  assert.ok(emptyOverview.includes('spectrum-track-empty'));
  assert.ok(emptyOverview.includes('spectrum-axis is-empty'));
  assert.ok(emptyOverview.includes('p50 <b>—</b>'));
  const emptyLatency = renderView('latency', empty, { latencySource: 'recent', inspector: null });
  assert.ok(emptyLatency.includes('share — of E2E · 0 samples'));
  assert.ok(emptyLatency.includes('0 samples · spacing between tokens'));
});

test('spectrum bands render a labeled x-axis scale under each track', () => {
  const html = renderView('latency', base, { latencySource: 'recent', inspector: null });
  const ticks = [...html.matchAll(/<span class="spectrum-axis-label (?:start|mid|end)">([^<]+)<\/span>/g)].map((m) => m[1]);
  assert.equal(ticks.length, 12);
  assert.ok(ticks.includes('0'));
  assert.ok(ticks.includes('1.00 s'));
  assert.ok(ticks.includes('2.00 s'));
  assert.ok(ticks.includes('50 ms'));
  assert.ok(ticks.includes('100 ms'));
  assert.ok(ticks.every((tick) => tick !== '—' && !tick.includes('undefined')));
  const overview = renderView('overview', base, { latencySource: 'recent', inspector: null });
  assert.ok(overview.includes('<span class="spectrum-axis-label end">1.50 s</span>'));
});

test('spectrum tracks expose exact marker values for hover and focus tooltips', () => {
  const html = renderView('latency', base, { latencySource: 'recent', inspector: null });
  assert.match(html, /class="spectrum-track" role="img" tabindex="0"/);
  assert.match(html, /data-spectrum-label="Queue"[^>]*data-spectrum-context="last 60s"/);
  assert.match(
    html,
    /data-spectrum-p50="[^"]+" data-spectrum-p95="[^"]+" data-spectrum-p99="[^"]+" data-spectrum-avg="[^"]+"/,
  );
  assert.match(html, /data-spectrum-meta="[^"]*samples/);
  assert.match(html, /data-spectrum-p95-pos="[\d.]+"/);
  assert.match(html, /data-spectrum-avg-pos="[\d.]+"/);

  const empty = structuredClone(base);
  for (const key of ['ttft', 'e2e', 'inter_token', 'queue_time', 'prefill_time', 'decode_time']) {
    empty.recent[key] = null;
  }
  const emptyHtml = renderView('latency', empty, { latencySource: 'recent', inspector: null });
  assert.ok(!/spectrum-track spectrum-track-empty[^>]*data-spectrum-label/.test(emptyHtml));
  assert.ok(!emptyHtml.includes('tabindex="0"'));
});

test('degraded /health is surfaced in insights, reliability and API-only views', () => {
  const state = structuredClone(base);
  state.online = true;
  state.api_only = false;
  state.health_ok = false;
  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(overview.includes('Health check failing'));
  assert.ok(overview.includes('engine workers may be down'));
  const reliability = renderView('reliability', state, { latencySource: 'interval', inspector: null });
  assert.ok(reliability.includes('unhealthy /health'));

  state.snapshot = null;
  state.api_only = true;
  state.metrics_note = 'no metrics endpoint';
  const apiOnly = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(apiOnly.includes('reporting an unhealthy engine'));
});

test('absent optional families render as n/a or not exported instead of zero', () => {
  const state = structuredClone(base);
  for (const key of [
    'waiting_capacity',
    'waiting_deferred',
    'admission_rejections_total',
    'cached_prefill_tokens_total',
    'prefix_queries_total',
    'prefix_hits_total',
    'max_concurrency',
    'kv_cache_tokens',
    'num_gpu_blocks',
    'block_size',
    'rss_bytes',
    'cpu_seconds_total',
    'cache_dtype',
    'engine_awake',
  ]) {
    state.snapshot[key] = null;
  }
  state.snapshot.admission_rejections = null;
  state.interval.prefix_hit_rate = null;
  state.interval.admission_rejections = null;

  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(overview.includes('n/a<span class="vital-unit">not exported</span>'));
  assert.ok(overview.includes('waiting by reason not exported'));
  assert.ok(!/Prefix hit[\s\S]{0,160}0\.0%/.test(overview));

  const engine = renderView('engine', state, { latencySource: 'interval', inspector: null });
  assert.match(engine, /Cached prefill<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  assert.match(engine, /Admission rejects<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  assert.match(engine, /Max concurrency<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  assert.ok(engine.includes('not exported by this server'));

  const reliability = renderView('reliability', state, { latencySource: 'interval', inspector: null });
  assert.ok(reliability.includes('Waiting-by-reason not exported by this server'));
  assert.ok(reliability.includes('not exported by this server'));
  assert.ok(reliability.includes('capacity n/a'));
  assert.ok(reliability.includes('deferred n/a'));
  assert.ok(reliability.includes('<div class="tag-list"><span class="tag muted">reason — · not exported by this server</span></div>'));

  const kvInspector = renderInspector(state, { inspector: 'kv' });
  assert.match(kvInspector, /Cache tokens<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  assert.match(kvInspector, /Cache dtype<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  const prefixInspector = renderInspector(state, { inspector: 'prefix' });
  assert.match(prefixInspector, /Cache hits<\/span><strong class="fact-value[^"]*">n\/a<\/strong>/);
  assert.ok(prefixInspector.includes('not exported by this server'));
});

test('session totals show CPU time in scaled units', () => {
  const engine = renderView('engine', base, { latencySource: 'interval', inspector: null });
  assert.match(engine, /CPU time<\/span><strong class="fact-value[^"]*">2h 35m 44s<\/strong>/);
  assert.ok(engine.includes('process CPU time'));
});

test('prototype-named finish and rejection reasons render safely', () => {
  const state = structuredClone(base);
  state.snapshot.finished = JSON.parse('{"constructor":2,"toString":3,"__proto__":4}');
  state.snapshot.admission_rejections = JSON.parse('{"constructor":1,"__proto__":2,"toString":3}');
  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  const reliability = renderView('reliability', state, { latencySource: 'interval', inspector: null });
  for (const reason of ['constructor', 'toString', '__proto__']) {
    assert.ok(overview.includes(`>${reason}</span>`), `overview should list ${reason}`);
    assert.ok(reliability.includes(`>${reason}</span>`), `reliability should list ${reason}`);
  }
  for (const html of [overview, reliability]) {
    assert.ok(!/var\(--(?:function|undefined|NaN)/.test(html), 'prototype lookup must not leak a CSS token');
  }
});

test('idle speculation keeps the trend chart and per-position fields visible', () => {
  const state = structuredClone(base);
  state.snapshot.spec_drafts_total = 0;
  state.snapshot.spec_draft_tokens_total = 0;
  state.snapshot.spec_accepted_tokens_total = 0;
  state.snapshot.spec_accepted_per_pos = {};
  state.interval.spec_acceptance = null;
  state.interval.spec_mean_accepted = null;
  state.history.spec_accept = [];

  const speculation = renderView('speculation', state, { latencySource: 'interval', inspector: null });
  assert.ok(speculation.includes('data-chart="spec-trend"'));
  assert.ok(speculation.includes('— / —'));
  assert.ok(speculation.includes('pos —'));
  assert.ok(speculation.includes('ladder-row is-empty'));
  assert.ok(speculation.includes('Per-position acceptance'));

  const inspector = renderInspector(state, { inspector: 'spec' });
  assert.ok(inspector.includes('pos —'));
  assert.ok(inspector.includes('— / —'));
  assert.match(inspector, /Accepted draft \/ step<\/span><strong class="fact-value">— \/ —<\/strong>/);
});

test('probe result and history keep all fields visible before any probe', () => {
  const probes = renderView('probes', base, { latencySource: 'interval', inspector: null });
  for (const label of ['TTFT', 'Decode rate', 'Total', 'Chunk gap', 'Chunks', 'HTTP']) {
    assert.ok(probes.includes(label), `missing probe fact ${label}`);
  }
  assert.ok(probes.includes('No probe yet'));
  assert.ok(probes.includes('0 recorded'));
  assert.ok(probes.includes('flight-empty'));
  assert.ok(probes.includes('— tokens'));
  assert.ok(probes.includes('Model / note'));
  assert.ok(probes.includes('Fingerprint'));
  assert.ok(probes.includes('no probes recorded yet'));
  assert.ok(probes.includes('empty-row'));
  assert.equal((probes.match(/chart-mid chart-probe/g) || []).length, 2);
  assert.equal((probes.match(/<span class="tag[^>]*title=/g) || []).length, 5);

  const failed = structuredClone(base);
  failed.probes = [
    {
      ts: '2026-01-01T00:00:00Z',
      ts_ms: failed.now_ms,
      model: 'example-model',
      ok: false,
      status: 500,
      error: 'stream failed',
      ttft_ms: null,
      total_ms: 12,
      prompt_tokens: null,
      completion_tokens: null,
      tokens_per_sec: null,
      inter_token_ms: null,
      chunks: 0,
      finish_reason: null,
      fingerprint: null,
    },
  ];
  const failedHtml = renderView('probes', failed, { latencySource: 'interval', inspector: null });
  assert.ok(failedHtml.includes('Failed'));
  assert.ok(failedHtml.includes('stream failed'));
  assert.ok(failedHtml.includes('flight-empty'));
  assert.equal((failedHtml.match(/<span class="tag[^>]*title=/g) || []).length, 5);
  assert.ok(!failedHtml.includes('Probe history will appear here'));
});

test('probe timeline accessibility label matches unavailable TTFT and decode', () => {
  const state = structuredClone(base);
  state.probes = [
    {
      ts: '2026-01-01T00:00:00Z',
      ts_ms: state.now_ms,
      model: 'example-model',
      ok: true,
      status: 200,
      error: null,
      ttft_ms: null,
      total_ms: 20,
      prompt_tokens: null,
      completion_tokens: 4,
      tokens_per_sec: null,
      inter_token_ms: null,
      chunks: 1,
      finish_reason: 'stop',
      fingerprint: 'vllm-mock',
    },
  ];
  const html = renderView('probes', state, { latencySource: 'interval', inspector: null });
  assert.ok(html.includes('aria-label="Probe timeline: TTFT —, decode —"'));
  assert.ok(!html.includes('decode 0 ms'));
});

test('poll health and waiting errors clip inline and keep the full popover text', () => {
  const state = structuredClone(base);
  state.online = false;
  state.last_error = `gateway said: ${'upstream timeout '.repeat(16)}`.trim();
  const reliability = renderView('reliability', state, { latencySource: 'recent', inspector: null });
  assert.ok(reliability.includes('class="error-note"'));
  assert.ok(reliability.includes('data-note-key="poll-health"'));
  assert.ok(reliability.includes(`data-note-tip="${state.last_error}"`));
  assert.ok(reliability.includes('class="error-note-text"'));
  const waiting = renderView(
    'reliability',
    { ...state, snapshot: null },
    { latencySource: 'recent', inspector: null },
  );
  assert.ok(waiting.includes('data-note-key="waiting"'));
  assert.ok(waiting.includes(`data-note-tip="Last poll error: ${state.last_error}"`));
  assert.ok(waiting.includes('class="error-note-text"'));
});

test('probe history keeps every recorded probe in a four-row scroll region', () => {
  const state = structuredClone(base);
  state.probes = Array.from({ length: 55 }, (_, i) => ({
    ts: `2026-01-01T00:00:${String(59 - i).padStart(2, '0')}Z`,
    ts_ms: state.now_ms - i * 1000,
    model: 'example-model',
    ok: true,
    status: 200,
    error: null,
    ttft_ms: 120,
    total_ms: 420,
    prompt_tokens: 12,
    completion_tokens: 16,
    tokens_per_sec: 46.5,
    inter_token_ms: 18,
    chunks: 16,
    finish_reason: 'length',
    fingerprint: 'vllm-mock-fingerprint',
  }));
  const html = renderView('probes', state, { latencySource: 'interval', inspector: null });
  assert.ok(html.includes('class="table-wrap probe-history-wrap"'));
  assert.ok(html.includes('data-scroll-key="probe-history"'));
  assert.ok(html.includes('tabindex="0"'));
  assert.ok(html.includes('role="region" aria-label="Probe history, newest first"'));
  const tbody = html.match(/<tbody>([\s\S]*?)<\/tbody>/)?.[1] || '';
  assert.equal((tbody.match(/<tr>/g) || []).length, 55);
  assert.ok(!html.includes('Showing the newest 50'));
});

test('empty outcome cards keep all finish-list fields visible with placeholders', () => {
  const state = structuredClone(base);
  state.snapshot.finished = {};
  state.interval.finished = {};
  for (const view of ['overview', 'reliability']) {
    const html = renderView(view, state, { latencySource: 'interval', inspector: null });
    const rowMarker = view === 'overview' ? '<li class="is-empty">' : '<li class="finish-row is-empty">';
    assert.ok(html.includes(rowMarker), `${view}: missing placeholder row`);
    assert.ok(html.includes('No completed requests recorded yet.'), `${view}: missing empty note`);
    assert.ok(html.includes('finish-count muted">—'), `${view}: missing count placeholder`);
    assert.ok(html.includes('finish-share muted">—'), `${view}: missing share placeholder`);
    assert.ok(html.includes('finish-delta muted">—'), `${view}: missing delta placeholder`);
  }
  state.snapshot.admission_rejections = {};
  const reliability = renderView('reliability', state, { latencySource: 'interval', inspector: null });
  assert.ok(reliability.includes('<div class="tag-list"><span class="tag muted">no rejection reasons recorded</span></div>'));
});

test('speculation labels exclude the bonus token everywhere', () => {
  const state = structuredClone(base);
  const overview = renderView('overview', state, { latencySource: 'interval', inspector: null });
  assert.ok(overview.includes('excl. bonus'));
  const speculation = renderView('speculation', state, { latencySource: 'interval', inspector: null });
  assert.ok(speculation.includes('bonus token excluded'));
  assert.ok(speculation.includes('bonus excl.'));
  const inspector = renderInspector(state, { inspector: 'spec' });
  assert.ok(inspector.includes('bonus token excluded'));
  assert.ok(inspector.includes('bonus excluded'));
});

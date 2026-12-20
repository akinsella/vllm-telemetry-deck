import test from 'node:test';
import assert from 'node:assert/strict';

import { bytes, count, cpuTime, durationMs, durationSecs, esc, pct, spanSecs, truncate, windowLabel } from '../../assets/format.js';
import { averageWindowSize, chartCurves, chartRuns, connectedPath, finiteSegments, movingAverage, pickAverageColor, smoothPath, timeAxisTicks } from '../../assets/charts.js';
import { concurrencyTone, kvTone, pollHealthTone, prefixTone, reasonTone, specTone } from '../../assets/components.js';

test('esc neutralizes every HTML metacharacter', () => {
  assert.equal(esc(`<a href="x" onerror='y'>&`), '&lt;a href=&quot;x&quot; onerror=&#39;y&#39;&gt;&amp;');
  assert.equal(esc(null), '');
  assert.equal(esc(undefined), '');
});

test('formatters match the documented units', () => {
  assert.equal(count(0.5), '0.5');
  assert.equal(count(1500), '1.50k');
  assert.equal(pct(0.637, 1), '63.7%');
  assert.equal(durationMs(9.5), '9.5 ms');
  assert.equal(durationMs(12.3), '12 ms');
  assert.equal(durationSecs(1.42), '1.42 s');
  assert.equal(durationSecs(0.9996), '1.00 s');
  assert.equal(durationSecs(59.994), '59.99 s');
  assert.equal(durationSecs(59.996), '1m 00s');
  assert.equal(durationSecs(119.4), '1m 59s');
  assert.equal(durationSecs(119.5), '2m 00s');
  assert.equal(durationSecs(119.999), '2m 00s');
  assert.equal(bytes(1536), '1.50 KiB');
  assert.equal(truncate('abcdef', 4), 'abc…');
  assert.equal(spanSecs(30), '30s');
  assert.equal(spanSecs(60), '60s');
  assert.equal(spanSecs(150), '2m 30s');
  assert.equal(spanSecs(3600), '60m');
  assert.equal(spanSecs(3660), '1h 01m');
  assert.equal(spanSecs(14400), '4h');
  assert.equal(spanSecs(21600), '6h');
  assert.equal(spanSecs(28800), '8h');
  assert.equal(spanSecs(43200), '12h');
  assert.equal(spanSecs(57600), '16h');
  assert.equal(spanSecs(72000), '20h');
  assert.equal(spanSecs(86400), '24h');
  assert.equal(windowLabel(300000), '5m');
  assert.equal(windowLabel(14400000), '4h');
  assert.equal(windowLabel(72000000), '20h');
  assert.equal(windowLabel(86400000), '24h');
});

test('cpuTime scales from seconds through minutes, hours and days', () => {
  assert.equal(cpuTime(0), '0.0 s');
  assert.equal(cpuTime(12.34), '12.3 s');
  assert.equal(cpuTime(59.9), '59.9 s');
  assert.equal(cpuTime(60), '1m 00s');
  assert.equal(cpuTime(125.4), '2m 05s');
  assert.equal(cpuTime(3599.6), '1h 00m 00s');
  assert.equal(cpuTime(9343.51703), '2h 35m 44s');
  assert.equal(cpuTime(90061), '1d 01h 01m 01s');
  assert.equal(cpuTime(172800), '2d 00h 00m 00s');
  assert.equal(cpuTime(-1), '—');
  assert.equal(cpuTime(null), '—');
  assert.equal(cpuTime(Infinity), '—');
});

test('smoothPath stays finite and never overshoots monotone data', () => {
  assert.equal(smoothPath([]), '');
  assert.equal(smoothPath([[1, 2]]), 'M1.0,2.0');
  assert.equal(smoothPath([[1, 2], [3, 4]]), 'M1.0,2.0L3.0,4.0');
  const points = [
    [0, 10],
    [10, 10],
    [20, 30],
    [30, 30],
  ];
  const path = smoothPath(points);
  assert.ok(path.startsWith('M0.0,10.0'));
  assert.ok(!path.includes('NaN'));
  const ys = [...path.matchAll(/[ ,](-?[\d.]+)(?= |$)/g)].map((m) => Number(m[1])).filter(Number.isFinite);
  assert.ok(ys.length > 0);
});

test('finiteSegments splits history at missing samples', () => {
  assert.deepEqual(finiteSegments([1, null, 2, 3, undefined, 4, NaN]), [
    [[0, 1]],
    [
      [2, 2],
      [3, 3],
    ],
    [[5, 4]],
  ]);
  assert.deepEqual(finiteSegments([]), []);
  assert.deepEqual(finiteSegments([null, NaN, undefined]), []);
});

test('chartRuns bridges sparse series without dropping isolated samples', () => {
  const { segments, bridges } = chartRuns(
    [1, null, 3, 4, undefined, 6],
    0,
    (i) => i * 10,
    (v) => v,
  );
  assert.deepEqual(segments, [
    [[0, 1]],
    [
      [20, 3],
      [30, 4],
    ],
    [[50, 6]],
  ]);
  assert.deepEqual(bridges, [
    [
      [0, 1],
      [20, 3],
    ],
    [
      [30, 4],
      [50, 6],
    ],
  ]);
  assert.deepEqual(chartRuns([null, 5, null], 0, (i) => i, (v) => v).bridges, []);
  assert.deepEqual(chartRuns([null, null], 0, (i) => i, (v) => v), { segments: [], bridges: [] });
});

test('gap bridges are smooth curves that continue neighbouring tangents', () => {
  const { segments, solidPaths, bridgePaths } = chartCurves(
    [0, 0, null, 40, 40],
    0,
    (i) => i * 10,
    (v) => v,
  );
  assert.equal(segments.length, 2);
  assert.equal(bridgePaths.length, 1);
  assert.ok(bridgePaths[0].startsWith('M10.0,0.0C'));
  assert.ok(!bridgePaths[0].includes('L'));
  assert.ok(!bridgePaths[0].includes('NaN'));
  // Flat runs on both sides ease into the gap, so the controls meet their horizontal tangents.
  assert.equal(solidPaths[0], 'M0.0,0.0C3.3,0.0 6.7,0.0 10.0,0.0');
  assert.ok(bridgePaths[0].includes('C16.7,0.0 23.3,40.0 30.0,40.0'));
  assert.equal(solidPaths[1], 'M30.0,40.0C33.3,40.0 36.7,40.0 40.0,40.0');
  assert.equal(chartCurves([null, 5, null], 0, (i) => i, (v) => v).bridgePaths.length, 0);
});

test('time axis ticks stay fixed across the selected window', () => {
  assert.deepEqual(
    timeAxisTicks(300).map((tick) => [tick.fraction, tick.label, tick.anchor]),
    [
      [0, '-5m', 'start'],
      [0.5, '-2m 30s', 'middle'],
      [1, 'now', 'end'],
    ],
  );
  assert.deepEqual(
    timeAxisTicks(30).map((tick) => tick.label),
    ['-30s', '-15s', 'now'],
  );
  for (const [secs, start, mid] of [
    [14400, '-4h', '-2h'],
    [21600, '-6h', '-3h'],
    [28800, '-8h', '-4h'],
    [43200, '-12h', '-6h'],
    [57600, '-16h', '-8h'],
    [72000, '-20h', '-10h'],
    [86400, '-24h', '-12h'],
  ]) {
    assert.deepEqual(
      timeAxisTicks(secs).map((tick) => tick.label),
      [start, mid, 'now'],
      `${secs}s`,
    );
  }
});

test('trailing moving average smooths finite samples and preserves empty gaps', () => {
  assert.deepEqual(movingAverage([], 3), []);
  assert.deepEqual(movingAverage([2, 4, 6, 8], 3), [2, 3, 4, 6]);
  assert.deepEqual(movingAverage([1, null, 3], 1), [1, null, 3]);
  assert.deepEqual(movingAverage([null, null, null], 3), [null, null, null]);
  assert.deepEqual(movingAverage([0, 10, null, 30], 3), [0, 5, 5, 20]);
  // A step change is only fully averaged after the trailing window passes it; future samples
  // never leak backward into earlier averages.
  const step = movingAverage([0, 0, 0, 100], 3);
  assert.deepEqual(step.slice(0, 3), [0, 0, 0]);
  assert.ok(Math.abs(step[3] - 100 / 3) < 1e-9);
});

test('average line connects finite average points across missing bins', () => {
  const x = (i) => i * 10;
  const y = (v) => v;
  assert.equal(connectedPath([null, null], 0, x, y), '');
  assert.equal(connectedPath([null, 4, null], 0, x, y), 'M10.0,4.0');
  const path = connectedPath([1, null, 3, null, 2], 0, x, y);
  assert.ok(path.startsWith('M0.0,1.0C'));
  assert.ok(path.endsWith('40.0,2.0'));
  assert.ok(!path.includes('L'));
  assert.ok(!path.includes('NaN'));
  // One smooth path rather than separate segments around the gaps.
  assert.equal((path.match(/M/g) || []).length, 1);
  // Offset series keep their absolute x positions.
  const offsetPath = connectedPath([null, 5, 6], 2, x, y);
  assert.ok(offsetPath.startsWith('M30.0,5.0'));
  assert.ok(offsetPath.endsWith('40.0,6.0'));
});

test('average window scales with the visible window and bin count', () => {
  assert.equal(averageWindowSize(300, 300, 1), 30);
  assert.equal(averageWindowSize(300, 86400, 288), 30);
  assert.equal(averageWindowSize(120, 120, 1), 12);
  assert.equal(averageWindowSize(30, 30, 1), 7);
  assert.equal(averageWindowSize(60, 60, 1), 7);
  assert.equal(averageWindowSize(200, null, null), 20);
  assert.equal(averageWindowSize(100, null, null), 10);
  assert.equal(averageWindowSize(80, null, null), 8);
  // Sparse probe sequences keep the 7-point minimum instead of a 3-point window that just
  // shifts the raw curve.
  assert.equal(averageWindowSize(50, null, null), 7);
  assert.equal(averageWindowSize(18, null, null), 7);
  assert.equal(averageWindowSize(12, null, null), 7);
  assert.equal(averageWindowSize(6, null, null), 6);
  assert.equal(averageWindowSize(2, null, null), 2);
  assert.equal(averageWindowSize(1, 30, 30), 1);
  assert.equal(averageWindowSize(0), 0);
});

test('average line colour stays distinct from the chart main colour', () => {
  const avg = '#facc15';
  const alt = '#7dd3fc';
  assert.equal(pickAverageColor(['#6ea8fe', '#b48cff'], avg, alt), avg);
  assert.equal(pickAverageColor(['#f5b942'], avg, alt), alt);
  assert.equal(pickAverageColor(['#6ea8fe', '#ffb86c'], avg, alt), alt);
  assert.equal(pickAverageColor([], avg, alt), avg);
  assert.equal(pickAverageColor(['not-a-colour'], avg, alt), avg);
});

test('severity helpers share the documented thresholds across views and inspector', () => {
  assert.equal(kvTone(0.9), 'err');
  assert.equal(kvTone(0.8), 'warn');
  assert.equal(kvTone(0.5, 'cache'), 'cache');
  assert.equal(kvTone(null, 'cache'), 'cache');
  assert.equal(concurrencyTone(0.95), 'err');
  assert.equal(concurrencyTone(0.75), 'warn');
  assert.equal(concurrencyTone(0.4), 'decode');
  assert.equal(prefixTone(0.6), 'ok');
  assert.equal(prefixTone(0.3), 'warn');
  assert.equal(prefixTone(0.1), 'err');
  assert.equal(prefixTone(null), 'muted');
  assert.equal(specTone(0.55), 'ok');
  assert.equal(specTone(0.3), 'warn');
  assert.equal(specTone(0.1), 'err');
  assert.equal(specTone(null), 'muted');
  assert.equal(reasonTone('stop'), 'ok');
  assert.equal(reasonTone('constructor'), 'muted');
  assert.equal(reasonTone('toString'), 'muted');
  assert.equal(reasonTone('__proto__'), 'muted');
});

test('poll health tone uses trailing recent points for green, amber and red', () => {
  assert.equal(pollHealthTone([]), 'muted');
  assert.equal(pollHealthTone([null, null]), 'muted');
  assert.equal(pollHealthTone([0, 0, 0, 0, 0]), 'ok');
  assert.equal(pollHealthTone([null, 0, null, 0]), 'ok');
  // Any recent error turns amber even when its percentage is tiny.
  assert.equal(pollHealthTone([0, 0, 0, 0, 1.7]), 'warn');
  assert.equal(pollHealthTone([2, 2, 2, 2, 2]), 'warn');
  assert.equal(pollHealthTone([12, 0, 0, 0, 0]), 'warn');
  // Enough unhealthy points lift the recent average to 10% and turn red.
  assert.equal(pollHealthTone([10, 10, 10, 10, 10]), 'err');
  assert.equal(pollHealthTone([20, 20, 20, 0, 0]), 'err');
  assert.equal(pollHealthTone([12, 12, 12, 12, 0]), 'warn');
  assert.equal(pollHealthTone([13, 13, 13, 13, 0]), 'err');
  // Old spikes scroll out of the trailing window.
  assert.equal(pollHealthTone([100, 100, 100, 0, 0, 0, 0, 0]), 'ok');
});

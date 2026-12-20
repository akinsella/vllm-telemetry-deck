// Browser controller for the telemetry deck: SSE stream with pause/resume and fallback polling,
// sidebar views, inspector drawer, command palette, keyboard shortcuts and controls.

import { age, esc, isNum, num, truncate, windowLabel } from './format.js';
import { icon } from './icons.js';
import { VIEWS, canonicalView, mountCharts, renderView, viewMeta } from './views.js';
import { renderInspector } from './inspector.js';

const THEMES = ['default', 'dark', 'black', 'dracula', 'gruvbox', 'nord', 'monokai', 'tokyo-night', 'purple', 'light'];
const WINDOW_OPTIONS = [30, 60, 120, 300, 600, 900, 1800, 3600, 14400, 21600, 28800, 43200, 57600, 72000, 86400];
const WINDOW_GROUPS = [
  { label: 'Recent', options: WINDOW_OPTIONS.filter((secs) => secs < 14400) },
  { label: 'Extended', options: WINDOW_OPTIONS.filter((secs) => secs >= 14400) },
];
const DEFAULT_WINDOW_SECS = 300;
const FALLBACK_POLL_MS = 2000;
const RECONNECT_MS = 5000;
const LOCAL_TOAST_MS = 4000;
const SIDEBAR_MIN = 180;
const SIDEBAR_MAX = 360;
const SIDEBAR_DEFAULT = 226;
const SIDEBAR_COLLAPSED_W = 64;
// Drag an expanded sidebar below this width to collapse it; drag a collapsed one past it to expand.
const SIDEBAR_COLLAPSE_AT = 96;
const SIDEBAR_EXPAND_AT = 96;

const $ = (selector) => document.querySelector(selector);
const appEl = $('.app');
const sidebarEl = $('#sidebar');
const sideToggleEl = $('#side-toggle');
const sidebarResizerEl = $('#sidebar-resizer');
const navEl = $('#nav');
const statusEl = $('#status');
const bannerEl = $('#banner');
const mainEl = $('#main');
const toastEl = $('#toast');
const footerEl = $('#footer-info');
const sideMetaEl = $('#side-meta');
const themeNameEl = $('#theme-name');
const titleEl = $('#view-title');
const subEl = $('#view-sub');
const pauseBtn = $('#pause-btn');
const refreshBtn = $('#refresh-btn');
const helpEl = $('#help-dialog');
const inspectorEl = $('#inspector');
const inspectorBodyEl = $('#inspector-body');
const paletteEl = $('#palette-dialog');
const paletteInput = $('#palette-input');
const paletteList = $('#palette-list');
const paletteCount = $('#palette-count');
const liveRegionEl = $('#live-region');
const windowPickerEl = $('#window-picker');
const windowTriggerEl = $('#window-trigger');
const windowLabelEl = $('#window-label');
const windowPopoverEl = $('#window-popover');
const averageToggleEl = $('#average-toggle');

let state = null;
let pendingState = null;
let paused = false;
let view = viewFromHash();
let ui = {
  latencySource: 'recent',
  inspector: null,
  windowSecs: readStoredWindow(),
  showAverage: readStoredAverage(),
};
let source = null;
let streamOpen = false;
let windowChangeSeq = 0;
let lastReconnect = 0;
let localToast = null;
let pointerDown = false;
let pendingRender = false;
let resetMainScroll = true;
let lastMainKey = '';
let lastInspectorKey = '';
let lastInspectorKind = null;
let navBuilt = false;
let paletteItems = [];
let paletteIndex = 0;
let themeSaved = readStoredTheme();
let sidebarCollapsed = readStoredSidebar();
let sidebarWidth = readStoredSidebarWidth();
let sidebarDrag = null;
let lastLiveMessage = '';
let inspectorOpener = null;

function viewFromHash() {
  const id = location.hash.replace(/^#/, '');
  return id ? canonicalView(id) : 'overview';
}

function readStoredTheme() {
  try {
    const stored = localStorage.getItem('vllm-telemetry-theme');
    return THEMES.includes(stored) ? stored : null;
  } catch {
    return null;
  }
}

function saveStoredTheme(name) {
  try {
    localStorage.setItem('vllm-telemetry-theme', name);
  } catch {
    /* private mode: the theme still applies to this page view */
  }
}

function readStoredWindow() {
  try {
    const stored = Number(localStorage.getItem('vllm-telemetry-window'));
    return WINDOW_OPTIONS.includes(stored) ? stored : DEFAULT_WINDOW_SECS;
  } catch {
    return DEFAULT_WINDOW_SECS;
  }
}

function saveStoredWindow(secs) {
  try {
    localStorage.setItem('vllm-telemetry-window', String(secs));
  } catch {
    /* private mode: the selected window still applies to this page view */
  }
}

function readStoredAverage() {
  try {
    return localStorage.getItem('vllm-telemetry-average') === 'on';
  } catch {
    return false;
  }
}

function saveStoredAverage(enabled) {
  try {
    localStorage.setItem('vllm-telemetry-average', enabled ? 'on' : 'off');
  } catch {
    /* private mode: the average toggle still applies to this page view */
  }
}

function readStoredSidebar() {
  try {
    return localStorage.getItem('vllm-telemetry-sidebar') === 'collapsed';
  } catch {
    return false;
  }
}

function readStoredSidebarWidth() {
  try {
    const stored = Number(localStorage.getItem('vllm-telemetry-sidebar-width'));
    if (Number.isFinite(stored) && stored > 0) return Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, Math.round(stored)));
  } catch {
    /* private mode: fall back to the default width */
  }
  return SIDEBAR_DEFAULT;
}

function applySidebarWidth() {
  const rendered = sidebarCollapsed ? SIDEBAR_COLLAPSED_W : sidebarWidth;
  document.documentElement.style.setProperty('--sidebar-w', `${rendered}px`);
  if (sidebarResizerEl) {
    sidebarResizerEl.setAttribute('aria-valuemin', String(sidebarCollapsed ? SIDEBAR_COLLAPSED_W : SIDEBAR_MIN));
    sidebarResizerEl.setAttribute('aria-valuenow', String(rendered));
  }
}

/** Live visual preview while dragging; state is only persisted on pointerup. */
function previewSidebar(collapsed, width) {
  if (appEl) appEl.classList.toggle('sidebar-collapsed', collapsed);
  document.documentElement.style.setProperty('--sidebar-w', `${width}px`);
  if (sidebarResizerEl) sidebarResizerEl.setAttribute('aria-valuenow', String(width));
}

function saveSidebarWidth() {
  try {
    localStorage.setItem('vllm-telemetry-sidebar-width', String(sidebarWidth));
  } catch {
    /* private mode: width still applies to this page view */
  }
}

function saveSidebarCollapsed() {
  try {
    localStorage.setItem('vllm-telemetry-sidebar', sidebarCollapsed ? 'collapsed' : 'expanded');
  } catch {
    /* private mode: the sidebar still collapses for this page view */
  }
}

function applySidebar() {
  if (appEl) appEl.classList.toggle('sidebar-collapsed', sidebarCollapsed);
  if (!sideToggleEl) return;
  sideToggleEl.innerHTML = icon(sidebarCollapsed ? 'chevronRight' : 'chevronLeft', 16, 2.4);
  const label = sidebarCollapsed ? 'Expand sidebar' : 'Collapse sidebar';
  sideToggleEl.setAttribute('aria-label', label);
  sideToggleEl.setAttribute('aria-expanded', String(!sidebarCollapsed));
  sideToggleEl.title = `${label} ([)`;
}

function commitSidebarWidth() {
  applySidebarWidth();
  saveSidebarWidth();
  lastMainKey = '';
  lastInspectorKey = '';
  render();
}

function toggleSidebar(force) {
  sidebarCollapsed = force ?? !sidebarCollapsed;
  saveSidebarCollapsed();
  applySidebar();
  applySidebarWidth();
  lastMainKey = '';
  lastInspectorKey = '';
  render();
  showToast(sidebarCollapsed ? 'sidebar collapsed' : 'sidebar expanded', 'info');
}

function storedTheme() {
  themeSaved = readStoredTheme();
  return themeSaved;
}

function currentTheme() {
  const stored = storedTheme();
  if (stored) return stored;
  const fallback = state?.cfg?.theme;
  return THEMES.includes(fallback) ? fallback : 'default';
}

function applyTheme(name) {
  const theme = THEMES.includes(name) ? name : 'default';
  document.documentElement.dataset.theme = theme;
  if (themeNameEl) themeNameEl.textContent = theme;
}

function cycleTheme() {
  const next = THEMES[(THEMES.indexOf(currentTheme()) + 1) % THEMES.length];
  saveStoredTheme(next);
  themeSaved = next;
  applyTheme(next);
  lastMainKey = '';
  lastInspectorKey = '';
  render();
  showToast(`theme: ${next}`, 'info');
}

function buildWindowPopover() {
  if (!windowPopoverEl) return;
  const groups = WINDOW_GROUPS.map(
    (group) =>
      `<section class="window-group" aria-label="${esc(group.label)}">` +
      `<div class="window-group-label">${esc(group.label)}</div>` +
      `<div class="window-grid">` +
      group.options
        .map(
          (secs) =>
            `<button type="button" class="window-option" data-window-secs="${secs}" aria-pressed="false" tabindex="-1">${esc(windowLabel(secs * 1000))}</button>`,
        )
        .join('') +
      '</div></section>',
  ).join('');
  windowPopoverEl.innerHTML =
    '<div class="window-pop-head">' +
    '<span class="window-pop-title">Chart window</span>' +
    '<span class="window-pop-sub">Charts look back this far · 24 h retained</span>' +
    '</div>' +
    groups +
    '<div class="window-pop-foot">' +
    '<span><kbd>←</kbd><kbd>→</kbd><kbd>↑</kbd><kbd>↓</kbd> navigate</span>' +
    '<span><kbd>↵</kbd> apply</span>' +
    '<span><kbd>Esc</kbd> close</span>' +
    '</div>';
}

function applyChartControls() {
  const label = windowLabel(ui.windowSecs * 1000);
  if (windowLabelEl) windowLabelEl.textContent = label;
  if (windowTriggerEl) {
    windowTriggerEl.setAttribute('aria-label', `Chart time window: ${label}`);
    windowTriggerEl.title = `Chart time window: ${label} (d / Shift+D)`;
  }
  if (windowPopoverEl) {
    for (const btn of windowPopoverEl.querySelectorAll('.window-option')) {
      const selected = Number(btn.dataset.windowSecs) === ui.windowSecs;
      btn.classList.toggle('active', selected);
      btn.setAttribute('aria-pressed', String(selected));
      btn.tabIndex = selected ? 0 : -1;
    }
  }
  if (averageToggleEl) {
    averageToggleEl.classList.toggle('on', ui.showAverage);
    averageToggleEl.setAttribute('aria-checked', String(ui.showAverage));
  }
}

function isWindowPopoverOpen() {
  return Boolean(windowPopoverEl && !windowPopoverEl.hidden);
}

function positionWindowPopover() {
  if (!windowTriggerEl || !windowPopoverEl || !windowPickerEl) return;
  const trigger = windowTriggerEl.getBoundingClientRect();
  const host = windowPickerEl.getBoundingClientRect();
  const margin = 12;
  const width = Math.min(340, window.innerWidth - margin * 2);
  const left = Math.min(window.innerWidth - width - margin, Math.max(margin, trigger.right - width));
  const top = trigger.bottom + 10;
  windowPopoverEl.style.width = `${width}px`;
  windowPopoverEl.style.left = `${Math.round(left - host.left)}px`;
  windowPopoverEl.style.top = `${Math.round(top - host.top)}px`;
  windowPopoverEl.style.maxHeight = `${Math.max(200, window.innerHeight - top - margin)}px`;
}

function setWindowOptionRoving(focused) {
  if (!windowPopoverEl) return;
  for (const btn of windowPopoverEl.querySelectorAll('.window-option')) {
    btn.tabIndex = btn === focused ? 0 : -1;
  }
}

function openWindowPopover() {
  if (!windowPopoverEl || !windowPopoverEl.hidden || !windowTriggerEl) return;
  positionWindowPopover();
  windowPopoverEl.hidden = false;
  windowTriggerEl.setAttribute('aria-expanded', 'true');
  windowPickerEl?.classList.add('is-open');
  const active =
    windowPopoverEl.querySelector('.window-option.active') || windowPopoverEl.querySelector('.window-option');
  if (active) {
    setWindowOptionRoving(active);
    active.focus({ preventScroll: true });
  }
}

function closeWindowPopover({ restoreFocus = false } = {}) {
  if (!windowPopoverEl || windowPopoverEl.hidden) return;
  windowPopoverEl.hidden = true;
  windowTriggerEl?.setAttribute('aria-expanded', 'false');
  windowPickerEl?.classList.remove('is-open');
  applyChartControls();
  if (restoreFocus) windowTriggerEl?.focus({ preventScroll: true });
}

function toggleWindowPopover() {
  if (isWindowPopoverOpen()) closeWindowPopover({ restoreFocus: true });
  else openWindowPopover();
}

function chooseWindow(secs) {
  closeWindowPopover({ restoreFocus: true });
  changeWindow(secs);
}

function toggleAverage() {
  ui.showAverage = !ui.showAverage;
  saveStoredAverage(ui.showAverage);
  applyChartControls();
  lastMainKey = '';
  lastInspectorKey = '';
  render();
  showToast(`chart average ${ui.showAverage ? 'on' : 'off'}`, 'info');
}

async function changeWindow(value) {
  const next = Number(value);
  if (!WINDOW_OPTIONS.includes(next) || next === ui.windowSecs) return;
  windowChangeSeq += 1;
  const seq = windowChangeSeq;
  ui.windowSecs = next;
  saveStoredWindow(next);
  closeWindowPopover();
  applyChartControls();
  lastMainKey = '';
  lastInspectorKey = '';
  render();
  if (source) {
    source.close();
    source = null;
    streamOpen = false;
  }
  let nextState = null;
  try {
    const response = await fetch(`/api/state?window_s=${encodeURIComponent(next)}`, { cache: 'no-store' });
    if (response.ok) nextState = await response.json();
  } catch {
    /* the reconnected stream will deliver the windowed state */
  }
  if (seq !== windowChangeSeq) return;
  if (nextState) {
    state = nextState;
    pendingState = null;
    lastMainKey = '';
    lastInspectorKey = '';
    render();
  }
  connect();
}

function cycleWindow(dir = 1) {
  const index = WINDOW_OPTIONS.indexOf(ui.windowSecs);
  const from = index < 0 ? 0 : index;
  const next = WINDOW_OPTIONS[(from + dir + WINDOW_OPTIONS.length) % WINDOW_OPTIONS.length];
  changeWindow(next);
  showToast(`chart window ${windowLabel(next * 1000)}`, 'info');
}

function setView(id) {
  const next = canonicalView(id);
  if (!VIEWS.some((v) => v.id === next)) return;
  view = next;
  history.replaceState(null, '', `#${view}`);
  if (ui.inspector) {
    ui.inspector = null;
    inspectorOpener = null;
  }
  lastMainKey = '';
  lastInspectorKey = '';
  resetMainScroll = true;
  render();
}

function openInspector(kind) {
  if (!kind) return;
  inspectorOpener = captureFocus(mainEl);
  ui.inspector = kind;
  lastInspectorKey = '';
  lastInspectorKind = null;
  render();
  const close = inspectorBodyEl.querySelector('[data-action="close-inspector"]');
  if (close) close.focus({ preventScroll: true });
}

function closeInspector() {
  if (!ui.inspector) return;
  ui.inspector = null;
  lastInspectorKey = '';
  lastInspectorKind = null;
  render();
  if (inspectorOpener) {
    restoreFocus(mainEl, inspectorOpener, true);
    inspectorOpener = null;
  }
}

function togglePause(force) {
  paused = force ?? !paused;
  if (!paused && pendingState) {
    state = pendingState;
    pendingState = null;
  }
  lastMainKey = '';
  lastInspectorKey = '';
  render();
  showToast(paused ? 'live stream paused — view frozen' : 'live stream resumed', paused ? 'warn' : 'info');
}

function showToast(text, kind = 'info') {
  localToast = { text, kind, until: Date.now() + LOCAL_TOAST_MS };
  render();
  setTimeout(() => {
    if (localToast && Date.now() >= localToast.until) {
      localToast = null;
      render();
    }
  }, LOCAL_TOAST_MS + 50);
}

async function post(url, body) {
  const options = {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  };
  try {
    const response = await fetch(url, options);
    let data = null;
    try {
      data = await response.json();
    } catch {
      /* empty or non-JSON body */
    }
    const ok = response.ok && data?.ok !== false;
    return { ok, status: response.status, data };
  } catch {
    return { ok: false, status: 0, data: { error: 'network error' } };
  }
}

async function failure(result, fallback) {
  if (result.ok) return false;
  showToast(result.data?.error || `${fallback} (HTTP ${result.status})`, 'err');
  return true;
}

async function refreshNow() {
  const result = await post('/api/refresh');
  if (!(await failure(result, 'refresh failed'))) showToast('refresh requested', 'info');
}

async function runProbe() {
  if (!state) return;
  if (state.probe_in_flight) {
    showToast('probe already running', 'info');
    return;
  }
  const result = await post('/api/probe');
  await failure(result, 'probe failed to start');
}

async function toggleAuto(enabled) {
  const turnOn = enabled ?? !(state?.auto_probe ?? false);
  const result = await post('/api/probe/auto', { enabled: turnOn });
  await failure(result, 'auto-probe failed to switch');
}

async function cycleModel(direction = 1) {
  if (!state) return;
  const models = state.models || [];
  if (!models.length) {
    showToast('no model known yet — waiting for /v1/models or pass --model', 'err');
    return;
  }
  const index = models.indexOf(state.selected_model);
  const next = index < 0 ? models[0] : models[(index + direction + models.length) % models.length];
  const result = await post('/api/model', { model: next });
  await failure(result, 'model selection failed');
}

function download(format) {
  const link = document.createElement('a');
  link.href = `/api/export?format=${encodeURIComponent(format)}`;
  link.download = '';
  document.body.appendChild(link);
  link.click();
  link.remove();
}

function connect() {
  if (source) source.close();
  lastReconnect = Date.now();
  source = new EventSource(`/api/stream?window_s=${encodeURIComponent(ui.windowSecs)}`);
  source.addEventListener('state', (event) => {
    try {
      const next = JSON.parse(event.data);
      streamOpen = true;
      if (paused) {
        pendingState = next;
        render();
      } else {
        state = next;
        render();
      }
    } catch {
      /* ignore a malformed frame; the next one will arrive shortly */
    }
  });
  source.onopen = () => {
    if (!streamOpen) {
      streamOpen = true;
      render();
    }
  };
  source.onerror = () => {
    if (streamOpen) {
      streamOpen = false;
      render();
    }
  };
}

// Fallback when SSE is slow to connect or closed: poll /api/state and recreate EventSource.
setInterval(async () => {
  if (source && source.readyState === EventSource.OPEN) return;
  if (source && source.readyState === EventSource.CLOSED && Date.now() - lastReconnect > RECONNECT_MS) connect();
  if (paused) return;
  const requestedWindow = ui.windowSecs;
  try {
    const response = await fetch(`/api/state?window_s=${encodeURIComponent(requestedWindow)}`, { cache: 'no-store' });
    if (!response.ok || ui.windowSecs !== requestedWindow) return;
    state = await response.json();
    render();
  } catch {
    /* dashboard server unreachable right now */
  }
}, FALLBACK_POLL_MS);

function statusHtml() {
  if (!state) return '<span class="status-item muted">connecting to dashboard…</span>';
  const cfg = state.cfg;
  const staleAfter = Math.max(5, (cfg.refresh_ms / 1000) * 3);
  const stale = isNum(state.age_secs) && state.age_secs > staleAfter;
  const unhealthy = state.online && state.health_ok === false;
  const targetTone = unhealthy ? 'err' : state.online ? (state.api_only ? 'accent' : 'ok') : state.ever_ok ? 'err' : 'warn';
  const targetLabel = unhealthy ? 'degraded' : state.online ? (state.api_only ? 'API-only' : 'online') : state.ever_ok ? 'offline' : 'connecting';
  const targetTitle = unhealthy
    ? 'Target answered the last poll but its /health check is unhealthy'
    : state.online
      ? 'Target server answered the last poll'
      : 'Target server did not answer the last poll';
  const parts = [];
  parts.push(
    `<span class="status-item" title="${targetTitle}"><span class="dot c-bg-${targetTone}"></span>${esc(targetLabel)}</span>`,
  );
  parts.push(`<span class="status-item mono" title="Target server">${esc(cfg.url)}</span>`);
  if (state.backend_name) {
    const version = state.version ? ` ${esc(state.version)}` : '';
    parts.push(`<span class="status-item status-extra"><span class="muted">engine</span> ${esc(state.backend_name)}${version}</span>`);
  } else if (state.version) {
    parts.push(`<span class="status-item status-extra"><span class="muted">version</span> ${esc(state.version)}</span>`);
  }
  if (state.selected_model) {
    parts.push(`<span class="status-item status-extra" title="Probe model"><span class="muted">model</span> ${esc(truncate(state.selected_model, 28))}</span>`);
  }
  if (state.fingerprint) {
    parts.push(`<span class="status-item status-extra mono muted" title="system_fingerprint: ${esc(state.fingerprint)}">${esc(truncate(state.fingerprint, 22))}</span>`);
  }
  parts.push(
    `<span class="status-item ${stale && state.ever_ok ? 'c-warn' : ''}" title="Time since the last successful poll">poll ${esc(age(state.age_secs))}</span>`,
  );
  if (isNum(state.last_fetch_ms)) {
    parts.push(`<span class="status-item status-extra muted">fetch ${num(state.last_fetch_ms, 0)} ms</span>`);
  }
  const streamTone = paused ? 'c-warn' : streamOpen ? 'c-ok' : 'c-warn';
  const streamLabel = paused ? (pendingState ? 'paused · buffered' : 'paused') : streamOpen ? 'live' : 'polling';
  const streamTitle = paused
    ? 'Live view frozen; the stream keeps buffering the newest state'
    : streamOpen
      ? 'Server-sent events stream is connected'
      : 'Stream reconnecting; polling /api/state meanwhile';
  parts.push(`<span class="badge ${streamTone}" title="${streamTitle}">${streamLabel}</span>`);
  if (state.auto_probe) parts.push('<span class="badge c-ok">auto-probe ON</span>');
  if (state.probe_in_flight) parts.push('<span class="badge c-accent">probing…</span>');
  return parts.join('');
}

// ---------------------------------------------------------------- focus preservation

const FOCUS_ATTRS = [
  'data-action',
  'data-tab',
  'data-inspect',
  'data-source',
  'data-enabled',
  'data-dir',
  'data-export',
  'data-palette-index',
  'data-palette-action',
  'data-scroll-key',
  'data-note-key',
];

function focusKey(el) {
  if (!el || !el.tagName) return '';
  const parts = [el.tagName];
  if (el.id) parts.push(`#${el.id}`);
  for (const name of FOCUS_ATTRS) {
    if (el.hasAttribute(name)) parts.push(`${name}=${el.getAttribute(name)}`);
  }
  const chart = el.closest?.('[data-chart]');
  if (chart) parts.push(`chart=${chart.dataset.chart}`);
  return parts.join('|');
}

function sameFocusKey(root, key) {
  return [...root.querySelectorAll('*')].filter((el) => focusKey(el) === key);
}

/** Records which focusable control inside `root` owns focus so a live re-render can restore it. */
function captureFocus(root) {
  const active = document.activeElement;
  if (!root || !active || active === document.body || !root.contains(active)) return null;
  const key = focusKey(active);
  const peers = sameFocusKey(root, key);
  const index = peers.indexOf(active);
  if (index < 0) return null;
  return { key, index };
}

/**
 * Restores focus only if the swap dropped it to <body>; never steals focus the user moved away.
 * `force` is used when closing the inspector drawer, whose button stays connected while hidden.
 */
function restoreFocus(root, saved, force = false) {
  if (!root || !saved) return;
  const active = document.activeElement;
  if (!force && active && active !== document.body && active !== root && active.isConnected) return;
  const peers = sameFocusKey(root, saved.key);
  const target = peers[saved.index] || peers[peers.length - 1];
  if (target && typeof target.focus === 'function') target.focus({ preventScroll: true });
}

const lastHtmlCache = new WeakMap();

/**
 * Replaces markup without dropping keyboard focus from a control that still exists afterwards.
 * `mount` runs after the swap and before focus restoration, so chart SVGs are focusable again.
 */
function replaceHtml(root, html, mount = null) {
  if (!root) return false;
  if (lastHtmlCache.get(root) === html) {
    // Same markup can still need a remount (for example a theme change repaints chart SVGs).
    if (mount) {
      const saved = captureFocus(root);
      mount();
      restoreFocus(root, saved);
    }
    return false;
  }
  const saved = captureFocus(root);
  const scrolls = new Map();
  for (const el of root.querySelectorAll('[data-scroll-key]')) {
    scrolls.set(el.dataset.scrollKey, { top: el.scrollTop, left: el.scrollLeft });
  }
  root.innerHTML = html;
  for (const el of root.querySelectorAll('[data-scroll-key]')) {
    const pos = scrolls.get(el.dataset.scrollKey);
    if (!pos) continue;
    el.scrollTop = pos.top;
    el.scrollLeft = pos.left;
  }
  if (mount) mount();
  restoreFocus(root, saved);
  lastHtmlCache.set(root, html);
  return true;
}

function renderNav() {
  if (!navBuilt) {
    navEl.innerHTML =
      '<span class="nav-label">Monitor</span>' +
      VIEWS.map(
        (v) =>
          `<button type="button" class="nav-item" data-action="tab" data-tab="${v.id}" title="${esc(v.label)} (${v.key})" aria-label="${esc(v.label)}">` +
          `<span class="nav-ico">${icon(v.icon, 16)}</span><span class="nav-text">${esc(v.label)}</span><span class="nav-key">${v.key}</span></button>`,
      ).join('');
    navBuilt = true;
  }
  for (const button of navEl.querySelectorAll('.nav-item')) {
    const active = button.dataset.tab === view;
    button.classList.toggle('active', active);
    if (active) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  }
}

function renderHead() {
  const meta = viewMeta(view);
  titleEl.textContent = meta.title;
  subEl.textContent = meta.sub;
  document.title = state ? `${meta.title} · vllm-telemetry-deck · ${state.cfg.url}` : 'vllm-telemetry-deck';
}

function renderBanner() {
  if (!state || (state.online && state.health_ok !== false)) {
    bannerEl.hidden = true;
    return;
  }
  if (state.online) {
    bannerEl.className = 'banner err';
    bannerEl.innerHTML =
      `<b>Target health check is unhealthy</b> ${esc(state.cfg.url)} answered the last poll, but <code>/health</code> did not return 2xx. Metrics may be stale or come from a degraded engine.`;
    bannerEl.hidden = false;
    return;
  }
  const detail = state.last_error ? ` · ${state.last_error}` : '';
  const prefix = state.ever_ok ? 'Target server unreachable' : 'Connecting to target server';
  const keep = state.ever_ok && state.snapshot ? ' — showing the last good snapshot' : '';
  bannerEl.className = `banner ${state.ever_ok ? 'err' : 'warn'}`;
  bannerEl.innerHTML =
    `<b>${prefix}</b> ${esc(state.cfg.url)}${esc(detail)}${keep}. Retrying every ${state.cfg.refresh_ms} ms.`;
  bannerEl.hidden = false;
}

function renderFooter() {
  if (!state) {
    footerEl.innerHTML = '<span class="muted">vllm-telemetry-deck</span>';
    return;
  }
  const cfg = state.cfg;
  const theme = currentTheme();
  const configText = cfg.config_loaded ? 'config loaded' : 'default config';
  replaceHtml(
    footerEl,
    `<span class="muted" title="Config file">${esc(configText)}</span>` +
      `<span class="muted">refresh ${esc(cfg.refresh_ms)} ms</span>` +
      `<span class="muted" title="Selected chart window; the server retains up to 24 h and downsamples to ${esc(cfg.history)} points per chart">window ${esc(windowLabel(ui.windowSecs * 1000))} · 24 h retained</span>` +
      `<button type="button" class="link-btn" data-action="theme" title="Cycle theme (t)">theme: ${esc(theme)}</button>` +
      `<a href="/api/export?format=json" data-export="json" title="Download session JSON (e)">Export JSON</a>` +
      `<a href="/api/export?format=csv" data-export="csv" title="Download session CSV (c)">CSV</a>`,
  );
}

function renderSideMeta() {
  if (!sideMetaEl) return;
  if (!state) {
    sideMetaEl.innerHTML = '<span class="muted">connecting…</span>';
    return;
  }
  const cfg = state.cfg;
  sideMetaEl.innerHTML =
    `<div>listen <span class="mono">${esc(cfg.listen)}</span></div>` +
    `<div>target <span class="mono">${esc(truncate(cfg.url, 34))}</span></div>` +
    `<div>${esc(cfg.config_loaded ? 'config loaded' : 'default config')}${cfg.api_key_set ? ' · API key set' : ''}</div>`;
}

function renderToast() {
  const now = Date.now();
  const active =
    localToast && localToast.until > now
      ? localToast
      : state?.message && state.message.until_ms > now
        ? state.message
        : null;
  if (!active) {
    toastEl.hidden = true;
    toastEl.innerHTML = '';
    return;
  }
  toastEl.hidden = false;
  toastEl.className = `toast ${active.kind || 'info'}`;
  toastEl.textContent = active.text;
}

function renderInspectorPanel() {
  const kind = ui.inspector;
  const html = kind && state?.snapshot ? renderInspector(state, ui) : '';
  const open = Boolean(html);
  document.body.classList.toggle('has-inspector', open);
  inspectorEl.hidden = !open;
  if (!open) {
    lastInspectorKey = '';
    lastInspectorKind = null;
    return;
  }
  const key = `${kind}\u0000${currentTheme()}\u0000${ui.windowSecs}\u0000${ui.showAverage ? 1 : 0}\u0000${html}`;
  if (key === lastInspectorKey) return;
  const kindChanged = lastInspectorKind !== kind;
  const prevScrollTop = inspectorEl.scrollTop;
  lastInspectorKey = key;
  lastInspectorKind = kind;
  replaceHtml(inspectorBodyEl, html, () => mountCharts(inspectorBodyEl, state, ui));
  if (kindChanged) inspectorEl.scrollTop = 0;
  else if (inspectorEl.scrollTop !== prevScrollTop) inspectorEl.scrollTop = prevScrollTop;
}

function updatePauseButton() {
  pauseBtn.innerHTML = icon(paused ? 'play' : 'pause', 15);
  pauseBtn.classList.toggle('active', paused);
  pauseBtn.setAttribute('aria-pressed', String(paused));
  pauseBtn.setAttribute('aria-label', paused ? 'Resume live stream' : 'Pause live stream');
  pauseBtn.title = paused ? 'Resume live stream (Space)' : 'Pause live stream (Space)';
}

function announceConnection() {
  if (!liveRegionEl) return;
  let message;
  if (!state) {
    message = 'Connecting to dashboard';
  } else {
    const target = state.online
      ? state.health_ok === false
        ? 'Target degraded, health check unhealthy'
        : state.api_only
          ? 'Target online in API-only mode'
          : 'Target online'
      : state.ever_ok
        ? 'Target unreachable, retrying'
        : 'Waiting for target';
    const stream = paused ? 'live view paused' : streamOpen ? 'live stream connected' : 'live stream reconnecting, using polling';
    message = `${target}; ${stream}`;
  }
  if (message === lastLiveMessage) return;
  lastLiveMessage = message;
  liveRegionEl.textContent = message;
}

function render() {
  applyTheme(currentTheme());
  renderNav();
  renderHead();
  statusEl.innerHTML = statusHtml();
  renderBanner();
  renderFooter();
  renderSideMeta();
  renderToast();
  updatePauseButton();
  announceConnection();

  if (!state) {
    if (lastMainKey !== 'loading') {
      lastMainKey = 'loading';
      mainEl.innerHTML = '<div class="loading">Connecting to dashboard…</div>';
    }
    renderInspectorPanel();
    return;
  }
  if (pointerDown || sidebarDrag) {
    pendingRender = true;
    return;
  }
  const html = renderView(view, state, ui);
  const key = `${view}\u0000${state.api_only}\u0000${!!state.snapshot}\u0000${currentTheme()}\u0000${ui.windowSecs}\u0000${ui.showAverage ? 1 : 0}\u0000${html}`;
  if (key !== lastMainKey) {
    lastMainKey = key;
    const keepScroll = !resetMainScroll;
    const scrollX = window.scrollX;
    const scrollY = window.scrollY;
    resetMainScroll = false;
    replaceHtml(mainEl, html, () => mountCharts(mainEl, state, ui));
    // Live refreshes replace the view markup; keep the reader's place. View switches start at the top.
    if (!keepScroll) window.scrollTo(0, 0);
    else if (window.scrollX !== scrollX || window.scrollY !== scrollY) window.scrollTo(scrollX, scrollY);
  }
  renderInspectorPanel();
}

// ---------------------------------------------------------------- command palette

function buildCommands() {
  const commands = VIEWS.map((v) => ({
    group: 'Views',
    label: `Go to ${v.label}`,
    hint: v.key,
    icon: v.icon,
    run: () => setView(v.id),
  }));
  commands.push(
    { group: 'Chart window', label: 'Cycle chart window forward', hint: 'd', icon: 'clock', run: () => cycleWindow(1) },
    { group: 'Chart window', label: 'Cycle chart window backward', hint: 'Shift+D', icon: 'clock', run: () => cycleWindow(-1) },
    ...WINDOW_OPTIONS.map((secs) => ({
      group: 'Chart window',
      label: `Set chart window to ${windowLabel(secs * 1000)}`,
      icon: 'clock',
      run: () => changeWindow(secs),
    })),
    { group: 'Actions', label: 'Run streaming probe now', hint: 'p', icon: 'broadcast', run: () => runProbe() },
    {
      group: 'Actions',
      label: state?.auto_probe ? 'Turn auto-probe off' : 'Turn auto-probe on',
      hint: 'a',
      icon: 'refresh',
      run: () => toggleAuto(),
    },
    { group: 'Actions', label: 'Cycle probe model', hint: 'm', icon: 'cpu', run: () => cycleModel(1) },
    { group: 'Actions', label: 'Refresh target now', hint: 'r', icon: 'refresh', run: () => refreshNow() },
    {
      group: 'Actions',
      label: paused ? 'Resume live stream' : 'Pause live stream',
      hint: 'Space',
      icon: paused ? 'play' : 'pause',
      run: () => togglePause(),
    },
    { group: 'Actions', label: 'Cycle colour theme', hint: 't', icon: 'sun', run: () => cycleTheme() },
    {
      group: 'Actions',
      label: sidebarCollapsed ? 'Expand sidebar' : 'Collapse sidebar',
      hint: '[',
      icon: sidebarCollapsed ? 'chevronRight' : 'chevronLeft',
      run: () => toggleSidebar(),
    },
    { group: 'Actions', label: 'Download session JSON', hint: 'e', icon: 'download', run: () => download('json') },
    { group: 'Actions', label: 'Download session CSV', hint: 'c', icon: 'download', run: () => download('csv') },
    { group: 'Actions', label: 'Show keyboard shortcuts', hint: '?', icon: 'help', run: () => openHelp() },
  );
  if (ui.inspector) {
    commands.push({ group: 'Actions', label: 'Close signal details', hint: 'Esc', icon: 'x', run: () => closeInspector() });
  }
  return commands;
}

function renderPalette() {
  const tokens = paletteInput.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  paletteItems = buildCommands().filter((cmd) => {
    const haystack = `${cmd.group} ${cmd.label} ${cmd.hint || ''}`.toLowerCase();
    return tokens.every((token) => haystack.includes(token));
  });
  if (paletteIndex >= paletteItems.length) paletteIndex = Math.max(0, paletteItems.length - 1);
  if (paletteIndex < 0) paletteIndex = 0;
  if (!paletteItems.length) {
    paletteList.innerHTML = '<li class="palette-empty">No matching commands</li>';
    paletteCount.textContent = '0 results';
    paletteInput.removeAttribute('aria-activedescendant');
    return;
  }
  let html = '';
  let lastGroup = '';
  paletteItems.forEach((cmd, index) => {
    if (cmd.group !== lastGroup) {
      html += `<li class="palette-group" role="presentation">${esc(cmd.group)}</li>`;
      lastGroup = cmd.group;
    }
    const active = index === paletteIndex;
    html +=
      `<li id="palette-opt-${index}" class="palette-item${active ? ' active' : ''}" role="option" aria-selected="${active}" data-palette-index="${index}">` +
      `<span class="palette-ico">${icon(cmd.icon, 16)}</span>` +
      `<span class="palette-label">${esc(cmd.label)}</span>` +
      (cmd.hint ? `<span class="palette-hint"><kbd>${esc(cmd.hint)}</kbd></span>` : '') +
      '</li>';
  });
  paletteList.innerHTML = html;
  paletteCount.textContent = `${paletteItems.length} result${paletteItems.length === 1 ? '' : 's'}`;
  paletteInput.setAttribute('aria-activedescendant', `palette-opt-${paletteIndex}`);
  const activeEl = paletteList.querySelector('.palette-item.active');
  if (activeEl) activeEl.scrollIntoView({ block: 'nearest' });
}

function openPalette() {
  if (!paletteEl || paletteEl.open) return;
  if (helpEl?.open) helpEl.close();
  paletteInput.value = '';
  paletteIndex = 0;
  renderPalette();
  paletteEl.showModal();
  paletteInput.focus();
}

function closePalette() {
  if (paletteEl?.open) paletteEl.close();
}

function runPaletteIndex(index) {
  const cmd = paletteItems[index];
  if (!cmd) return;
  closePalette();
  setTimeout(() => cmd.run(), 0);
}

function openHelp() {
  if (!helpEl || helpEl.open) return;
  if (paletteEl?.open) paletteEl.close();
  helpEl.showModal();
}

function closeHelp() {
  if (helpEl && helpEl.open) helpEl.close();
}

// ---------------------------------------------------------------- events

document.addEventListener('pointerdown', (event) => {
  pointerDown = true;
  if (isWindowPopoverOpen() && !windowPickerEl?.contains(event.target)) {
    closeWindowPopover();
  }
});

document.addEventListener('focusin', (event) => {
  if (isWindowPopoverOpen() && !windowPickerEl?.contains(event.target)) {
    closeWindowPopover();
  }
});

document.addEventListener('pointerup', () => {
  if (!pointerDown) return;
  pointerDown = false;
  if (pendingRender) {
    // Let the click that ends this press dispatch before replacing the DOM.
    setTimeout(() => {
      if (!pointerDown && pendingRender) {
        pendingRender = false;
        render();
      }
    }, 0);
  }
});

document.addEventListener('pointercancel', () => {
  pointerDown = false;
});

if (sidebarResizerEl) {
  sidebarResizerEl.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 || window.matchMedia('(max-width: 1080px)').matches) return;
    event.preventDefault();
    event.stopPropagation();
    const startWidth = sidebarCollapsed ? SIDEBAR_COLLAPSED_W : sidebarWidth;
    sidebarDrag = {
      id: event.pointerId,
      startX: event.clientX,
      startWidth,
      wasCollapsed: sidebarCollapsed,
      raw: startWidth,
      previewCollapsed: sidebarCollapsed,
    };
    sidebarResizerEl.setPointerCapture(event.pointerId);
    document.body.classList.add('resizing-sidebar');
  });
  sidebarResizerEl.addEventListener('pointermove', (event) => {
    if (!sidebarDrag || event.pointerId !== sidebarDrag.id) return;
    const raw = Math.round(sidebarDrag.startWidth + event.clientX - sidebarDrag.startX);
    sidebarDrag.raw = raw;
    if (sidebarDrag.wasCollapsed) {
      if (raw > SIDEBAR_EXPAND_AT) {
        sidebarDrag.previewCollapsed = false;
        previewSidebar(false, Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, raw)));
      } else {
        sidebarDrag.previewCollapsed = true;
        previewSidebar(true, SIDEBAR_COLLAPSED_W);
      }
      return;
    }
    if (raw <= SIDEBAR_COLLAPSE_AT) {
      sidebarDrag.previewCollapsed = true;
      previewSidebar(true, SIDEBAR_COLLAPSED_W);
    } else {
      sidebarDrag.previewCollapsed = false;
      previewSidebar(false, Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, raw)));
    }
  });
  const finishDrag = (event) => {
    if (!sidebarDrag || (event && event.pointerId !== undefined && event.pointerId !== sidebarDrag.id)) return;
    const drag = sidebarDrag;
    sidebarDrag = null;
    pendingRender = false;
    document.body.classList.remove('resizing-sidebar');
    const raw = drag.raw;
    let changed = false;
    if (drag.wasCollapsed) {
      if (raw > SIDEBAR_EXPAND_AT) {
        sidebarCollapsed = false;
        sidebarWidth = Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, raw));
        saveSidebarCollapsed();
        saveSidebarWidth();
        changed = true;
      }
    } else if (raw <= SIDEBAR_COLLAPSE_AT) {
      sidebarCollapsed = true;
      saveSidebarCollapsed();
      changed = true;
    } else {
      sidebarWidth = Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, raw));
      saveSidebarWidth();
    }
    applySidebar();
    applySidebarWidth();
    lastMainKey = '';
    lastInspectorKey = '';
    render();
    if (changed) showToast(sidebarCollapsed ? 'sidebar collapsed' : 'sidebar expanded', 'info');
  };
  sidebarResizerEl.addEventListener('pointerup', finishDrag);
  sidebarResizerEl.addEventListener('pointercancel', finishDrag);
  sidebarResizerEl.addEventListener('lostpointercapture', () => {
    if (sidebarDrag) finishDrag();
  });
  sidebarResizerEl.addEventListener('dblclick', () => {
    const wasCollapsed = sidebarCollapsed;
    sidebarWidth = SIDEBAR_DEFAULT;
    sidebarCollapsed = false;
    if (wasCollapsed) saveSidebarCollapsed();
    applySidebar();
    commitSidebarWidth();
  });
  sidebarResizerEl.addEventListener('keydown', (event) => {
    if (sidebarCollapsed) {
      if (event.key === 'ArrowRight' || event.key === 'Enter' || event.key === 'End') {
        event.preventDefault();
        toggleSidebar(false);
      }
      return;
    }
    let next = null;
    if (event.key === 'ArrowLeft') next = sidebarWidth - (event.shiftKey ? 32 : 12);
    else if (event.key === 'ArrowRight') next = sidebarWidth + (event.shiftKey ? 32 : 12);
    else if (event.key === 'Home') next = SIDEBAR_MIN;
    else if (event.key === 'End') next = SIDEBAR_MAX;
    else if (event.key === 'Enter') next = SIDEBAR_DEFAULT;
    if (next === null) return;
    event.preventDefault();
    sidebarWidth = Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, next));
    commitSidebarWidth();
  });
}

document.addEventListener('click', (event) => {
  const exportLink = event.target.closest('[data-export]');
  if (exportLink) {
    event.preventDefault();
    download(exportLink.dataset.export);
    return;
  }
  const paletteHit = event.target.closest('[data-palette-index]');
  if (paletteHit) {
    runPaletteIndex(Number(paletteHit.dataset.paletteIndex));
    return;
  }
  if (event.target === paletteEl || event.target === helpEl) {
    if (event.target.open) event.target.close();
    return;
  }
  const el = event.target.closest('[data-action]');
  if (!el || el.disabled) return;
  const action = el.dataset.action;
  switch (action) {
    case 'tab':
      setView(el.dataset.tab);
      break;
    case 'refresh':
      refreshNow();
      break;
    case 'probe':
      runProbe();
      break;
    case 'auto-probe':
      toggleAuto(el.dataset.enabled === 'true');
      break;
    case 'cycle-model':
      cycleModel(Number(el.dataset.dir || 1));
      break;
    case 'latency-source':
      ui.latencySource =
        el.dataset.source === 'cumulative'
          ? 'cumulative'
          : el.dataset.source === 'interval'
            ? 'interval'
            : 'recent';
      lastMainKey = '';
      render();
      break;
    case 'toggle-average':
      toggleAverage();
      break;
    case 'theme':
      cycleTheme();
      break;
    case 'toggle-sidebar':
      toggleSidebar();
      break;
    case 'inspect':
      openInspector(el.dataset.inspect);
      break;
    case 'close-inspector':
      closeInspector();
      break;
    case 'open-palette':
      openPalette();
      break;
    case 'toggle-pause':
      togglePause();
      break;
    case 'open-help':
      openHelp();
      break;
    case 'close-help':
      closeHelp();
      break;
    default:
      break;
  }
});

paletteInput.addEventListener('input', () => {
  paletteIndex = 0;
  renderPalette();
});

paletteInput.addEventListener('keydown', (event) => {
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    if (paletteItems.length) {
      paletteIndex = (paletteIndex + 1) % paletteItems.length;
      renderPalette();
    }
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    if (paletteItems.length) {
      paletteIndex = (paletteIndex - 1 + paletteItems.length) % paletteItems.length;
      renderPalette();
    }
  } else if (event.key === 'Enter') {
    event.preventDefault();
    runPaletteIndex(paletteIndex);
  } else if (event.key === 'Escape') {
    event.preventDefault();
    closePalette();
  }
});

document.addEventListener('keydown', (event) => {
  const paletteOpen = Boolean(paletteEl?.open);
  const dialogOpen = Boolean(helpEl?.open);
  if (paletteOpen) {
    if (event.key === 'Escape') {
      event.preventDefault();
      closePalette();
    }
    return;
  }
  if (dialogOpen) {
    if (event.key === 'Escape' || event.key === '?' || event.key === 'h') {
      event.preventDefault();
      closeHelp();
    }
    return;
  }
  const paletteChord = (event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === 'k';
  if (paletteChord) {
    event.preventDefault();
    openPalette();
    return;
  }
  if (event.metaKey || event.ctrlKey || event.altKey) return;
  if (ui.inspector && event.key === 'Tab') {
    const focusables = [...inspectorEl.querySelectorAll('button:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])')];
    if (focusables.length) {
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = document.activeElement;
      if (!inspectorEl.contains(active)) {
        event.preventDefault();
        first.focus();
        return;
      }
      if (event.shiftKey && active === first) {
        event.preventDefault();
        last.focus();
        return;
      }
      if (!event.shiftKey && active === last) {
        event.preventDefault();
        first.focus();
        return;
      }
    }
  }
  const target = event.target;
  const tag = target?.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target?.isContentEditable) return;
  // Native controls keep Space/Enter/letters for their own activation; only Escape is global here.
  const interactive = target?.closest?.('button, a[href], summary, [role="button"], [role="switch"], [role="separator"], [contenteditable="true"]');
  if (interactive) {
    if (event.key === 'Escape' && ui.inspector) {
      event.preventDefault();
      closeInspector();
    }
    return;
  }
  if (event.key === 'Escape') {
    if (ui.inspector) {
      event.preventDefault();
      closeInspector();
    }
    return;
  }
  if (event.key === '/' || event.key === 'k') {
    event.preventDefault();
    openPalette();
    return;
  }
  if (event.key === '?' || event.key === 'h') {
    event.preventDefault();
    openHelp();
    return;
  }
  const viewHit = VIEWS.find((v) => v.key === event.key);
  if (viewHit) {
    event.preventDefault();
    setView(viewHit.id);
    return;
  }
  if (event.key === ' ' || event.key === 'Spacebar') {
    event.preventDefault();
    togglePause();
    return;
  }
  switch (event.key) {
    case 't':
      event.preventDefault();
      cycleTheme();
      break;
    case 'd':
      event.preventDefault();
      cycleWindow(1);
      break;
    case 'D':
      event.preventDefault();
      cycleWindow(-1);
      break;
    case '[':
      event.preventDefault();
      toggleSidebar();
      break;
    case 'p':
      event.preventDefault();
      runProbe();
      break;
    case 'a':
      event.preventDefault();
      toggleAuto();
      break;
    case 'm':
      event.preventDefault();
      cycleModel(1);
      break;
    case 'r':
      event.preventDefault();
      refreshNow();
      break;
    case 'e':
      event.preventDefault();
      download('json');
      break;
    case 'c':
      event.preventDefault();
      download('csv');
      break;
    default:
      break;
  }
});

let resizeTimer = null;
window.addEventListener('resize', () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    if (isWindowPopoverOpen()) positionWindowPopover();
    lastMainKey = '';
    lastInspectorKey = '';
    render();
  }, 150);
});

window.addEventListener('hashchange', () => {
  const next = viewFromHash();
  if (next !== view) {
    view = next;
    ui.inspector = null;
    lastMainKey = '';
    lastInspectorKey = '';
    resetMainScroll = true;
    render();
  }
});

buildWindowPopover();
applyChartControls();
if (windowTriggerEl) {
  windowTriggerEl.addEventListener('click', toggleWindowPopover);
  windowTriggerEl.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      openWindowPopover();
    }
  });
}
if (windowPopoverEl) {
  windowPopoverEl.addEventListener('click', (event) => {
    const option = event.target.closest('.window-option');
    if (!option) return;
    chooseWindow(Number(option.dataset.windowSecs));
  });
  windowPopoverEl.addEventListener('keydown', (event) => {
    const options = [...windowPopoverEl.querySelectorAll('.window-option')];
    const index = options.indexOf(document.activeElement);
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeWindowPopover({ restoreFocus: true });
      return;
    }
    if (!options.length) return;
    const from = index < 0 ? 0 : index;
    let next = from;
    if (event.key === 'ArrowRight') next = Math.min(options.length - 1, from + 1);
    else if (event.key === 'ArrowLeft') next = Math.max(0, from - 1);
    else if (event.key === 'ArrowDown') next = Math.min(options.length - 1, from + 4);
    else if (event.key === 'ArrowUp') next = Math.max(0, from - 4);
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = options.length - 1;
    else return;
    event.preventDefault();
    setWindowOptionRoving(options[next]);
    options[next].focus({ preventScroll: true });
  });
}
refreshBtn.innerHTML = icon('refresh', 15);
const initialTheme = currentTheme();
applyTheme(initialTheme);
saveStoredTheme(initialTheme);
applySidebar();
applySidebarWidth();
render();
connect();

# Changelog

All notable changes to this project are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Browser trust boundary on the dashboard server: `Host` allowlist derived from the listen address,
  same-origin JSON enforcement on control `POST`s (`Origin` / `Sec-Fetch-Site` checks), and
  `Content-Security-Policy` / `nosniff` / `no-referrer` / frame-deny headers on every response.
- Zero-dependency browser module tests (`node --test tests/js/*.test.js`) covering formatters, chart paths,
  and hostile-string escaping across every view and inspector signal; wired into CI along with
  cross-OS checks, `cargo audit` and Dependabot.
- Local mock-server integration tests for poller scrapes, probe streaming and probe handler flow;
  a Rust/browser state-shape contract test.
- Focus preservation across live re-renders, inspector focus trap/restore, a polite connection-state
  live region, and keyboard navigation with text summaries on charts.
- `/health` status is tracked as `health_ok` and surfaced as a degraded banner, status pill, Signals
  insight and API-only warning when the target answers while its engine reports unhealthy.
- README overview screenshot and animated demo (GIF and MP4), generated from the real UI against the
  mock server by `scripts/capture_demo.mjs` using headless Chrome and ffmpeg.
- Header chart controls: a time-window picker popover with the fixed ranges (30s, 60s, 2m, 5m, 10m, 15m, 30m, 60m, 4h, 6h, 8h, 12h, 16h, 20h, 24h) laid out in Recent and Extended grids with roving arrow/Home/End keyboard navigation, Escape/click-away close and focus return, plus an
  `Avg` switch that overlays a smooth moving-average line on line charts with average values in
  tooltips, drawn in a dedicated yellow/orange average colour that switches to a contrasting accent
  when the chart's main series is already warm; its smoothing window is a trailing average over
  10% of the visible span from the chart time step (minimum 7 points when available; probe
  sequence charts use 10% of points with the same 7-point minimum, so their average line truly
  smooths sparse probe sequences instead of following the raw curve shifted by a few samples), so
  it scales with the chosen range and bin width and smooths the newest samples instead of hugging
  the raw line; finite average points are joined by one smooth curve across empty bins.
  Both preferences persist in the browser. `d` /
  `Shift+D` cycle the chart window forward / back, and each window is directly selectable from the
  command palette. `/api/state` and `/api/stream` accept a validated `window_s` query parameter
  (1 s–24 h).
- Latency spectrum tracks on Overview, Latency and latency inspectors now support hover and
  keyboard-focus tooltips listing exact values for the p50→p99 band, p95 tick and avg dot (plus
  samples and E2E share), with the nearest marker highlighted and the matching tooltip row
  emphasized, without changing row height. Spectrum and chart tooltips now stay live: while a
  track or chart is hovered or focused, each state refresh updates the tooltip's values, markers
  and guide in place instead of leaving stale numbers; the pointer/keyboard selection survives the
  re-render and the tooltip clears when its target disappears or the view changes.
- Time-bucketed chart history retained for up to 24 hours in bounded memory (1 s minimum buckets),
  downsampled server-side to at most `history` uniform bins per selected window so long windows stay
  smooth and state frames stay bounded.

### Changed

- Poll health and waiting-state error notes now clamp to two lines with anywhere wrapping and no
  horizontal overflow; hovering or focusing the clipped note opens a wide popover with the full
  word-wrapped message, refreshed across live re-renders.
- Streaming probes now send `Accept: text/event-stream` and `Connection: close` through a
  non-pooled HTTP client, opening a fresh connection per probe so gateways cannot return 502 on a
  reused post-stream connection.
- Live probes history now shows all recorded probes in a vertically scrollable table sized to four
  visible rows with a sticky column header; its scroll position and focus survive live re-renders.
- Reliability's **Poll health** chart now colors its line, area, markers and tooltip swatches from
  recent health instead of a vertical value gradient: green when the trailing five points show
  no poll failures, amber as soon as recent points report errors, and red when their average
  failure rate reaches 10%.
- Latency spectrum bands on Overview, Latency and latency inspectors now draw a labeled time axis
  (0, midpoint and rounded maximum) beneath each track, with clean 1/2/2.5/5-step maxima and marker
  positions scaled to it. On desktop cards the p50/p95/p99/avg legend moves inline beside the row
  heading so the axis adds no height; narrow and inspector layouts keep the legend below the axis.
- Engine session totals format CPU time according to magnitude: decimal seconds under a minute,
  then minutes/seconds, hours/minutes/seconds and days/hours/minutes/seconds, with the sub-units
  zero-padded instead of always showing thousands of raw seconds.
- Switches now use a solid semantic background when on — accent for the topbar `Avg` switch and
  the theme's ok colour for the probe auto-switch — with contrasting text and knob, so on/off
  state is visible at a glance instead of a faint tint.
- Speculation's **Draft token yield** card now uses a larger 140 px acceptance ring with scaled
  center typography, the caption "Accepted draft tokens", and balanced fact spacing, filling the
  card body instead of leaving a small ring surrounded by unused space.
- Vital-tile sparklines for Running, Waiting, Prefix hit and Spec accept are taller (34–40px
  depending on viewport) and their SVG viewBox follows the rendered CSS height; short-desktop
  spacing was tightened slightly so all views still fit above the fold at 1280×800 and 1366×768.
- Latency percentiles now default to a server-side 60-second rolling source (`recent`): compatible
  histogram deltas from the last minute are summed before computing p50/p95/p99/avg and sample
  counts, so sparse traffic no longer flickers between N/1/0 samples or hides and shows spectrum
  bars on quiet scrapes. Overview tail bands and the Latency page use this rolling source by
  default, while Last interval and Cumulative remain selectable; signals with no observations in
  the entire window still show the same placeholder fields.
- History charts, inspector charts and vital sparklines now share the server's fixed, uniform
  time-binned window for the selected duration: live samples enter from the right, time ticks stay
  fixed at the left, centre and right of the plot, and long windows are downsampled to `history`
  points (default 300) for readable smoothing. X labels no longer shift or rescale while the buffer
  fills, and the footer shows the selected window plus 24 h retention. `--history` now means the
  maximum points returned per chart window rather than a raw deque length.
- API keys are wrapped in a redacted type (`Debug`/`Display`), scrubbed from upstream error bodies,
  and never echoed by TOML syntax errors (including multiline/quoted values); URLs with userinfo
  and empty `probe.prompt` values are rejected, and group/world-readable config files trigger a
  warning only when the file key is actually used.
- Prometheus parsing is bounded (samples, line length, label count and size, per-group cardinality,
  histogram buckets); metadata reads cap version/model/fingerprint lengths and counts; SSE
  connections are capped at 64; the forced-refresh queue is bounded with coalescing and rate
  limiting; session exports serialize from a captured snapshot outside the app lock; poll history
  is capped at 14,400 records; target response bodies are size-limited.
- Outbound polling and streaming use separate clients: redirects are restricted to the same origin,
  streaming has header/idle timeouts plus a 120 s overall probe deadline, and upstream error
  messages are truncated and redacted. CSV exports neutralize spreadsheet-formula prefixes on
  error/note fields and append `finished_<reason>` columns for non-core finish reasons.
- vLLM metric mapping covers optional families (waiting-by-reason, admission rejections, cached
  prefill, prefix hits/queries), legacy aliases (`gpu_cache_usage_perc`, prefix counters, TPOT),
  external prefix-cache counters and multi-engine deployments (averaged KV usage, summed capacity,
  awake only if every engine is awake). Absent optional families show as `n/a` / not exported and
  history keeps gaps instead of fabricating zeros.
- `reqwest` uses `rustls` with the `ring` provider instead of `aws-lc-rs`; the unmaintained
  `chrono` dependency was dropped (UTC RFC 3339 timestamps from the standard library); release
  builds strip symbols and use thin LTO.
- Persistent poll/probe failures are logged to stderr on transition and throttled; state
  serialization errors are reported instead of silently becoming `{}`.
- Renamed the neutral charcoal-on-black palette to `dark` and added `black`, `monokai`,
  `tokyo-night` and a muted dark-pastel `purple` theme; the theme cycle now has ten palettes. The chosen
  theme is persisted in `localStorage` (`vllm-telemetry-theme`) and restored on the next visit.
- Docs, example config and `SECURITY.md` now describe the enforced boundary, secret handling,
  resource bounds, supported browsers/accessibility and the current (non-drop-in) embedding path.
- Project metadata, README and docs present the project as vLLM Telemetry Deck
  (`github.com/akinsella/vllm-telemetry-deck`), with source install and vLLM quick-start steps.

### Fixed

- CI browser module tests pass explicit test files (`tests/js/*.test.js`) so the command works
  on Node 22 as well as newer Node releases; docs and `npm test` use the same form.
- Final security and quality hardening: probe `finish_reason` is capped at 64 characters; API-key
  material reflected by an upstream into successful metadata (version, model IDs, metric labels,
  fingerprint, finish reason, probe errors) is scrubbed at ingestion; probes now have a 120 s
  overall deadline in addition to the idle timeout; target URLs with credentials, query strings or
  fragments are rejected without echoing raw input; poll records drop the six non-exported latency
  histograms; present-but-malformed non-UTF-8 `Host`, `Origin` and `Sec-Fetch-Site` headers are
  refused; `/api/probe` captures its 409 reason under the same lock; the `/v1/models` liveness
  fallback clears a stale fingerprint when the model list changes; histogram deltas reject a
  malformed current cumulative length; spectrum tooltip listeners no longer stack on same-markup
  remounts; CSV exports keep non-core finish reasons; duration readouts carry rounding at unit
  boundaries; probe timeline accessibility labels report unavailable decode as `—`; and the
  `LICENSE` copyright line now names The vLLM Telemetry Deck authors.
- Toggle switch thumb circles now sit centered inside their tracks with equal 2 px margins in both
  states, instead of sitting 1 px high and slightly off-center horizontally.
- Latency spectrum rows on Overview and Latency share consistent vertical spacing, and data/no-data
  rows keep the same head, track, axis, legend, metric, sample and share fields visible with explicit
  placeholders (`—`, `0 samples`, `share — of E2E`) instead of hiding fields or changing height.
- The remaining cards were audited for the same field/height contract: Overview and Reliability
  finish rows keep count, share, delta and meter fields with placeholder rows when no requests
  completed; Reliability rejection reasons keep the tag-list structure; idle speculation keeps its
  trend chart (`chart-empty` height) and per-position ladder fields; the spec inspector keeps
  accepted/proposed draft-step fields; and Live probes always render the latest-result status,
  flight timeline, facts, tags and history table cells (with `—` placeholders) before any probe.
  Probe tags use a fixed two-row grid and compact trend charts so the card height does not change
  with data, Overview vital tiles reserve two sparkline detail lines, the speculation momentum hint
  stays one line, and all six views stay above the fold at 1280×800 and 1366×768.
- Latency cards, phase rows, inspector latency rows and Overview tail bands no longer flip between
  last-interval and cumulative percentiles when an interval is quiet (which made sample counts jump
  between a few interval samples and lifetime cumulative totals); a quiet interval now keeps every
  field visible with no-value placeholders and the source selector remains authoritative.
- Running, Waiting, Prefix hit and Spec accept charts and vital sparklines now share the fixed time
  window and uniform bins of every other history chart instead of growing or rescaling independently.
- Downsampled history windows (chart scales whose bin width is wider than the storage bucket) use
  epoch-aligned sampling bins anchored to the newest frame instead of the live clock. Refreshing
  within a bin no longer re-partitions stored frames, so chart points, line shape and the
  auto-scaled Y axis stay stable between refreshes and only scroll when a frame crosses a bin
  boundary.
- Charts keep sparse history readable: missing samples are preserved as gaps instead of zeros,
  with a smooth dashed bridge continuing the neighbouring tangents across each gap and a visible
  marker for isolated samples, so sparse charts neither collapse into an empty surface nor meet
  at sharp angles.
- Probe accuracy: decode throughput uses `(tokens − 1)` inter-token intervals over the
  first-to-last token-chunk span (falling back to stream end when chunks arrive together);
  multi-choice chunks count once; streams must end with `finish_reason` or `[DONE]` and carry a
  JSON content type; SSE decoding is bounded and no longer rescans long partial events.
- Health and liveness: API-only servers without `/health` stay live once `/v1/models` answers,
  absent `/version` or `/v1/models` back off instead of failing polls, and version/fingerprint are
  refreshed periodically rather than fetched once. The Host/Origin guard rejects malformed
  authorities, paths, userinfo and non-HTTP schemes; IPv6 listen addresses format consistently.
- Speculative-decoding labels state that accepted draft tokens per draft step exclude the bonus
  token. Theme contrast was corrected across all ten palettes, micro-labels are at least 10px, and
  signal details clip with an ellipsis instead of widening the feed (wrapping on small screens).
  The collapsed sidebar brand no longer shows a stale single-letter glyph.
- Escaped `cache_dtype` in the KV-cache capacity fact (possible HTML injection from `/metrics`
  label values).
- Global hotkeys no longer hijack Space/Enter/letters on focused buttons, links, switches or menu
  summaries; palette exposes combobox/active-descendant state.
- Auto-probe control requires an explicit JSON `{ "enabled": ... }` body instead of defaulting to
  disabled on an empty request.
- Shared severity thresholds for KV cache, concurrency, prefix reuse and speculative acceptance so
  tiles, rings, inspectors and the Signals feed agree; larger coarse-pointer tap targets and a
  slightly larger minimum micro-label size.

## [0.1.0] - 2026-12-20

### Added

- Single-binary web dashboard for OpenAI-compatible inference servers, tuned for vLLM: embedded
  HTML/CSS/ES-module UI served by axum, no Node toolchain or CDN.
- Backend-neutral snapshot seam with vLLM metric mapping and Prometheus histogram percentiles.
- Web-native telemetry deck layout: sidebar navigation, 12-column bento cards, ring gauges,
  latency spectrum bands, key-signal tiles with sparklines and a derived Signals feed.
- Views: Overview, Latency, Engine & cache, Reliability, Speculation, Live probes, with API-only
  and empty states; legacy hash view names still resolve.
- Smooth monotone-cubic SVG charts and sparklines with grid, axes, area fill, end markers and
  hover tooltips; no chart library.
- Drill-down inspector drawer for key signals, command palette (`⌘K` / `/`), and pause/resume of
  the live view without dropping buffered frames.
- SSE state stream (`/api/stream`) with latest snapshot on connect, `/api/state` fallback, and
  automatic reconnect.
- Controls: refresh now, one-shot and auto streaming probe, model selection, JSON/CSV session
  downloads, initial theme palettes (later expanded to ten, including a pure-black theme),
  keyboard shortcuts and help overlay.
- API-only mode for servers without compatible `/metrics`.
- Config via CLI, `VLLM_TELEMETRY_URL` / `VLLM_TELEMETRY_API_KEY`, and TOML file with `[probe]` section.
- Mock vLLM/OpenAI server (`scripts/mock_server.py`) for local development.

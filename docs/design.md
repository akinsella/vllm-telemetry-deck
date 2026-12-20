# Design

`vllm-telemetry-deck` (vLLM Telemetry Deck) is one Rust binary that monitors a vLLM or other
OpenAI-compatible inference server and serves a browser dashboard. It combines a measurement core
(snapshot seam, interval math, probing, exports) with an embedded HTTP/SSE server and a plain
HTML/CSS/ES-module client.

## Goals and non-goals

Goals:

- Lightweight: one binary, one process, no Node toolchain, no build step for assets, no CDN.
- Honest numbers: every displayed value comes from one scrape or one measured probe; interval
  rates never mix cumulative counters with per-interval deltas.
- Safe defaults: binds `127.0.0.1`, keeps the API key server-side, makes streaming probes opt-in
  (apart from one one-token fingerprint request once a model is known), and rejects cross-site
  control requests.
- Backend-neutral snapshot seam: the UI only knows the neutral `Snapshot` and `IntervalStats`,
  never vLLM metric names.

Non-goals:

- Multi-target monitoring (one dashboard watches one server; run several if needed).
- Users, sessions or login. Put it behind an authenticating reverse proxy if it must be exposed.
- Historical storage on disk. The server retains up to 24 hours of time-bucketed chart history
  in bounded memory and exports download to the browser; nothing is written to disk.

## Module map

```text
src/
  main.rs        CLI -> config -> api/app -> monitor loop -> axum server
  config.rs      CLI/env/TOML precedence and validation (the only place env is read)
  api.rs         reqwest client for one target: GET text, POST JSON, POST stream, body caps
  poller.rs      timed scrape of /metrics, /health, /version, /v1/models + fingerprint fetch
  probe.rs       SSE decoder, streaming probe measurement, one-token fingerprint request
  prometheus.rs  Prometheus text exposition parser
  metrics/       backend-neutral Snapshot + histogram math + vllm mapper
  stats.rs       delta(previous, current, dt) -> IntervalStats; 24 h time-bucketed History
  app.rs         App state machine: scrapes, probes, auto-probe, messages, records
  view.rs        serializable StateView (what the browser sees) and cumulative percentiles
  export.rs      JSON session export and flat CSV time series (serialized from a captured copy)
  stream.rs      SSE state stream and chart-window query parsing/reserialization
  web.rs         router, request guard, security headers, embedded assets, REST handlers
  format.rs      time formatting helpers
  theme.rs       accepted theme names (palettes live in assets/app.css)
assets/
  index.html     app shell: sidebar, topbar, inspector drawer, palette and help dialogs
  app.css        ten palettes as custom properties, deck layout and component styles
  app.js         SSE client with pause/resume, fallback poll, views, inspector, palette,
                 keyboard shortcuts, focus/scroll preservation, live-region announcements
  views.js       VIEWS metadata, Overview/Latency/Engine/Reliability/Speculation templates,
                 API-only/empty states, chart configuration and resize mounts
  components.js  shared view primitives: cards, facts, ring gauges, vital tiles, latency
                 spectra, snapshot helpers and per-position bars
  notes.js       clipped error-note hover/focus popovers using the shared floating tooltip
  probes.js      live probe console, latest-result flight timeline and history table
  inspector.js   drill-down inspector drawer for each key signal
  charts.js      smooth monotone-cubic inline SVG line/area charts and sparklines
  icons.js       small inline stroke icon set (no icon font or external assets)
  format.js      number, duration, CPU-time, percentage and byte formatting
tests/js/        zero-dependency `node --test` browser-module tests and state fixture
scripts/         stdlib-only mock server and README media capture
```

`.rs` files stay under 600 lines outside their test modules. Browser modules are grouped by
responsibility rather than mechanically split by line count: `app.js` is the single controller,
`views.js` owns the view templates, and `app.css` owns all deck styling. They stay whole because
splitting shared mutable controller state or cascade order would add indirection without a seam;
revisit that if a module starts carrying a second independent concern (for example a separate
settings screen or a second charting engine).

## The snapshot seam

`metrics::parse(text)` inspects a `/metrics` body and returns `(Backend, Snapshot)`:

- `prometheus.rs` parses sample lines into `{name, labels, value}`.
- `metrics/vllm.rs` maps `vllm:*` families into `Snapshot` and returns `None` if the core families
  are absent.
- `Snapshot` is backend-neutral: gauges (running, waiting, KV usage, cache capacity, engine
  sleep state), monotonic counters (tokens, prefill/decode, prefix cache, finish reasons,
  preemptions, rejections, speculative decoding), and cumulative histograms (TTFT, E2E,
  inter-token, queue/prefill/decode time).

To add a backend, add `src/metrics/<name>.rs` returning a `Snapshot`, register its prefix in
`metrics::parse`, and add a fixture test under `tests/fixtures/`. Nothing in `stats.rs`, `view.rs`,
`web.rs` or `assets/` needs to change. An in-process source can also feed snapshots directly
through the seam described under [Embedding into another service](#embedding-into-another-service).

Histogram math follows Prometheus `histogram_quantile`: linear interpolation within a bucket, and
the overflow (`+Inf`) bucket falls back to its lower bound. Interval percentiles come from the
difference of two cumulative bucket vectors; a changed bucket layout or a counter that went
backwards (server restart) yields an empty interval instead of negative numbers. `RecentLatency`
retains those raw per-bucket deltas for the last 60 seconds and adds compatible deltas together
before computing percentiles, so a quiet scrape neither erases recent observations nor mixes in
lifetime cumulative counts; deltas with a changed bucket layout reset the rolling buffer.

## State and views

`App::apply_scrape` updates `App` from each `ScrapePayload`:

1. On error: mark offline, keep the last snapshot for display, bump failed polls, feed the rolling
   failure rate, record the poll and a polling-error history frame (other series stay gaps).
2. On success: compute `IntervalStats` and raw latency deltas with
   `stats::delta_with_latency` when a previous snapshot exists, feed compatible latency deltas to
   `RecentLatency`, record one `HistorySample` (gauges and interval rates; missing values stay
   gaps), update models/version/fingerprint, record the poll.

`view::state_view_window` (and `state_json_window`) serializes a `StateView` for the browser at a
selected chart window; `state_view`/`state_json` use the default 300 s window. It holds:

- connection and server metadata (`online`, `ever_ok`, `api_only`, `health_ok`, backend, version,
  fingerprint, models, selected model, last fetch/ok/error, age);
- the latest `Snapshot` and `IntervalStats`;
- `cumulative` percentiles computed from the snapshots' histograms (the raw histograms are not
  sent), and `recent` percentiles (`window_ms` plus the six latency phases) computed from the last
  60 seconds of compatible histogram deltas (no observations in that window → `null`);
- `history`: `window_ms`, `step_ms` and ten uniformly sized arrays for prefill/decode tok/s,
  prefix hit %, TTFT/E2E p95 ms, spec accept %, poll failure %, running, waiting and KV %.
  `History` stores timestamped frames in buckets of at least 1 s for up to 24 hours (bounded at
  86,400 frames), merging scrapes inside a bucket. `window(now, secs)` picks a bin width that is a
  multiple of the storage bucket so no series exceeds `cfg.history` points (default 300); bins are
  anchored to epoch multiples of that step and to the newest frame, so refreshes within a bin never
  re-partition history (stable chart values and auto-scale); it averages values inside each bin and
  leaves fully missing bins as `null`. Every series, chart and vital
  sparkline therefore shares the same fixed time domain;
- probes, probe flags, auto-probe schedule, config summary (with `api_key_set` boolean only, no
  config file path) and the transient toast message.

A snapshot carries the last known values even while offline; the browser shows an offline banner
and keeps rendering that snapshot. In API-only mode (`api_only: true`) `snapshot` is `null` and
the views explain what is missing instead of showing zeros.

The API key is not part of any view. `CfgView` only exposes `api_key_set`. If state serialization
fails, `state_json` returns an error and the caller logs it (or returns HTTP 500 on `/api/state`)
instead of silently publishing `{}`.

## Polling and probing

`poller::run` owns one loop and a shared `Api` handle, which holds one `reqwest` client for
scrapes/metadata and a separate streaming client for probes:

- each cycle scrapes `/metrics` and `/health`; `/version` (refreshed every 5 min) and `/v1/models`
  (every 30 s) are fetched when due, with a 60 s retry backoff when absent or unparseable. A
  reconnect, unhealthy-to-healthy transition or version/model change invalidates cached metadata
  and re-learns the fingerprint, including a changed model list seen through the liveness fallback;
- the target counts as alive if `/health` succeeded, `/metrics` produced a snapshot **or**
  `/v1/models` parsed. If `/v1/models` is not due yet it is still probed as a liveness fallback;
- metadata strings, version, model IDs, probe fields and target-controlled metric labels are
  scrubbed of the configured API key at ingestion so a misbehaving upstream echoing the bearer
  token cannot surface it in state or exports;
- `/health` that answers 2xx sets `health_ok: true`, 404/405 leaves it unknown (`null`), and another
  failure sets `health_ok: false` without dropping a healthy metrics snapshot — the UI shows the
  target as degraded rather than offline;
- metrics that do not parse are not an error: the scrape succeeds with `metrics_note` set, which
  is how API-only mode is detected;
- `system_fingerprint` is learned with one `max_tokens: 1` completion when a model is known, with
  a 60 s retry backoff on failure and a 10 min refresh while healthy;
- a `PollCommand::RefreshNow` interrupts the wait, so `POST /api/refresh` scrapes immediately; the
  command channel is bounded (the HTTP handler returns 429 when full) and forced refreshes start at
  least 100 ms apart;
- the wait is `refresh_ms` minus the scrape duration, floored at 50 ms;
- persistent poll failures are logged to stderr on transition and at most once per minute while
  the same failure continues; recovery logs once;
- metadata is capped: at most 64 models of 128 characters, a 64-character version, fingerprint
  and finish reason.

`probe::run` sends one streaming `POST /v1/chat/completions` (temperature 0, `stream: true`,
`stream_options.include_usage: true`, `Accept: text/event-stream`, `Connection: close`). The
streaming client sets `pool_max_idle_per_host(0)`, so every probe uses a fresh TCP/TLS connection
instead of reusing a connection that just carried an SSE stream; some gateways answer 502 on the
second request over such a connection. A probe has a 120 s hard deadline covering connect, headers
and the stream, plus the per-chunk idle timeout, so a target trickling bytes cannot hold the probe
slot forever. It decodes SSE incrementally, ignoring role-only chunks and `[DONE]`, and measures:

- `ttft_ms`: send to first token-bearing chunk;
- `tokens_per_sec`: approximate chunk-cadence decode rate, computed as
  `(completion tokens - 1) / decode window` because `N` tokens span `N - 1` inter-token intervals.
  Completion tokens come from stream usage, else the token-bearing chunk count. The decode window
  prefers the first-to-last-token span and falls back to first-token-to-stream-end when tokens
  arrived in one buffered read; multi-token chunks make the estimate approximate;
- `inter_token_ms`: mean spacing between token-bearing chunks (first-to-last span over `chunks - 1`);
- `finish_reason` and `system_fingerprint` (both capped at 64 characters), status and error.
  Target-controlled probe strings are scrubbed of the configured API key before returning.

Auto-probe is scheduled inside `App` (`maybe_auto_probe`): it only runs while online, never stacks
a second probe, and reschedules from the completion time. The monitor loop evaluates it on a
250 ms tick and spawns the request so polling is never blocked by a probe. Probe failures are
logged on transition/change and throttled per repeated message. The monitor loop's own state
publishing logs serialization errors rather than dropping them silently.

Resource bounds: target text/JSON bodies are capped (16 MiB text, 8 MiB JSON), upstream error
bodies are read up to 4 KiB and then collapsed to a single 160-character snippet, probe streams
stop at 8 MiB and 120 s and require a JSON/SSE content type when one is sent, Prometheus parsing
caps samples, line length, labels and per-group cardinality, histogram buckets are deduplicated
and capped at 2048, chart history retains at most 24 hours (≤86,400 one-second buckets) and
downsamples each response to at most `cfg.history` points, poll history retains at most 14,400
records (four hours at the 1 s default) and drops the six latency histograms that serialization
skips so records only hold exported snapshot fields, SSE connections are capped at 64, and session
exports copy the bounded records under the lock and serialize after releasing it.

## HTTP server, trust boundary and SSE

`web.rs` builds an axum router from a `WebState` shared with the monitor loop:

```text
WebState { app: Arc<Mutex<App>>, state_tx: watch::Sender<Arc<String>>,
           poll_tx, event_tx, api }
```

- The monitor loop applies events and control changes to `App`, serializes the default-window
  `StateView` to JSON and calls `watch::Sender::send_replace`.
- `GET /api/stream[?window_s=SECS]` (`stream.rs`) subscribes to the watch channel: it sends the
  current value immediately, then one `event: state` frame per published JSON string, with a 15 s
  keep-alive comment. Default-window subscribers share the published frames; other windows are
  reserialized from `App` on each update. A slow client only ever sees the latest value because the
  channel coalesces updates; reconnecting clients get the latest state first. At most 64 concurrent
  streams are accepted (503 beyond the cap), and each connection holds a guard that releases its
  slot on drop.
- An idle heartbeat republishes at most once per second; events publish immediately.
- `GET /api/state[?window_s=SECS]` serves the same JSON for the fallback poller and window changes.
  `window_s` is validated to 1–86400 seconds (default 300; the UI offers 30 s–24 h) and invalid
  values return JSON 400 without serializing state.
- `POST /api/probe` calls `App::begin_probe` under the lock, captures its failure reason before
  releasing the lock, spawns `probe::run`, and returns 409 with that reason when no probe can
  start. The result comes back through the monitor loop as `AppEvent::ProbeDone`.
- `POST /api/probe/auto` (required JSON body `{"enabled": bool}`) and `POST /api/model` mutate
  `App` under the lock and publish.
- `GET /api/export` captures `ExportData` under the lock, then serializes and returns the bytes as
  an attachment.

The router derives a `RequestGuard` from the configured listen host before serving:

- loopback binds (`127.0.0.1`, `::1`, `localhost`) allow only loopback `Host` names, blocking DNS
  rebinding;
- a specific non-loopback bind allows that name plus loopback names;
- a wildcard bind (`0.0.0.0`, `::`, `*`) allows any non-empty `Host`;
- missing, foreign or malformed non-UTF-8 `Host` is rejected with 403.

Every mutating method (`POST`, `PUT`, `PATCH`, `DELETE`) additionally requires
`Content-Type: application/json` (415 otherwise), rejects cross-site or malformed non-UTF-8
`Sec-Fetch-Site` values (other than `same-origin`/`none`), and rejects a non-matching, `null` or
malformed non-UTF-8 `Origin` (403). Rejections happen before handlers or JSON extractors run. The guard is not authentication: it stops
browser-driven cross-site requests, while wider binds still rely on a trusted network or an
authenticating proxy.

An outer middleware adds baseline headers to every response, including errors, 404s, guard
rejections and extractor failures: `Content-Security-Policy` (self-only scripts and connections,
self + `data:` images, inline styles allowed for chart geometry, no framing or objects),
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, and
`Cache-Control: no-store` unless the handler already set a policy. Embedded assets set
`Cache-Control: no-cache`; SSE and API responses use `no-store`.

Handlers never hold the app lock across an `await`.

## Secrets and outbound client

`Config::api_key` is an `ApiKey` newtype whose `Debug` and `Display` render `***`. The only read
is `expose()`, used to set the `Authorization: Bearer` header on requests to the configured target.
Upstream error bodies are redacted for the configured key before becoming snippets, and successful
target-controlled metadata (version, models, metric labels, fingerprint, finish reason, probe
content-type errors) is redacted at ingestion before entering state. TOML parse errors mask source
lines and never echo quoted values, including multiline `api_key` strings; URLs with embedded
credentials, a query string or a fragment are rejected at startup without echoing the raw input;
config-file permission warnings fire on Unix only when a file key is actually used and is
group/world-readable. Outbound clients follow redirects only when they stay on the exact same
scheme, host and port and refuse cross-origin redirects (covered by local-redirect tests).
Streaming uses a separate client with connect/header timeouts, a per-chunk idle timeout and a
120 s overall probe deadline. `reqwest` is compiled with `rustls` + `ring` (no `aws-lc-sys`/cmake
dependency) with default features trimmed.

## Embedded front end

There is deliberately no framework, no bundler and no npm lockfile; `package.json` only sets
`"type": "module"` and a test script for Node's built-in test runner, with no dependencies. `web.rs`
includes the assets with `include_str!` and serves them as `text/html`, `text/css` and
`text/javascript`. The browser loads dependency-free ES modules from one entry point: `app.js`
(controller) imports `format.js`, `icons.js`, `views.js`, `inspector.js`; `views.js` imports
`components.js`, `notes.js`, `probes.js`, `charts.js` and `format.js`; `notes.js` attaches the
clipped error-note popovers using `charts.js`'s shared `showTooltip`/`hideTooltip`; `components.js`
holds the shared primitives; `charts.js` is imported by `views.js` and used by `mountCharts` for
charts in both the main view and the inspector.

The interface is a web-native telemetry deck:

- `index.html` owns the persistent shell: sidebar navigation, page heading/topbar, status strip,
  main content, inspector drawer and backdrop, footer, toast, help dialog and command palette.
- `app.js` opens the `EventSource`, parses each state frame and renders. Pausing freezes `state`
  and stores the newest frame in `pendingState`; resuming applies it immediately, so the view
  never queues stale frames. If SSE is not open it polls `/api/state` every 2 s (unless paused)
  and recreates the stream after a 5 s backoff. It keeps the canonical view in the URL hash
  (legacy view names resolve through `canonicalView`), guards against DOM replacement mid-press,
  and handles all keyboard shortcuts, the inspector drawer (focus moves to its close button, Tab
  is trapped inside while open, and focus returns to the opener on close), the command palette and
  control POSTs. Server messages (toast) take precedence only when no local toast is active.
- Live re-renders preserve focus: before replacing `#main`, the inspector body or the footer
  markup, `app.js` records a structural focus key (`TAG#id` plus identifying `data-*` attributes)
  and index, then restores focus to the matching control if the swap dropped it to `<body>`.
  Main/inspector scroll positions and internal scroll regions marked with `data-scroll-key`
  (the probe history table) are preserved unless the view or inspector kind changed.
- A visually hidden `role="status" aria-live="polite"` region announces connection-state
  transitions (online/API-only/offline, stream connected/polling, paused) without repeating on
  every frame. Native controls (`button`, `a[href]`, `summary`, switches, separator) keep their
  own Space/Enter/letter activation; global single-key shortcuts only fire on non-interactive
  targets (Escape still closes the inspector/dialog).
- `views.js` exports `VIEWS` (id, label, icon, key, title, sub), `viewMeta`, `canonicalView`,
  `renderView(view, state, ui)`, and `mountCharts(root, state, ui)`. Rendering is a pure
  `(view, state, ui) -> HTML string` step; the Overview/Engine/Reliability/Speculation/Latency
  templates, API-only and waiting states live here. Target-controlled strings (model, version,
  fingerprint, error text, latency labels/finish reasons, `cache_dtype`, probe fields, history
  labels) are escaped before interpolation; `tests/js/render.test.js` feeds hostile markup through
  every view and inspector signal. The CSP blocks inline and third-party script as a second layer.
- `components.js` holds reusable markup builders (card, fact grid, vital tile, ring gauge, meter,
  latency spectrum row with data attributes for its exact marker values, a labeled 0 / midpoint /
  rounded-maximum time axis under each track, small buttons) and the
  mirrored snapshot accessors (`finishedTotal`,
  `prefixHitRate`, `specAcceptance`, source-aware `pickPercentiles` for recent/interval/cumulative,
  history `hist`, ...), keeping Rust-only helper methods out of the templates. Latency cards, phase
  rows and the Overview tail bands each use one percentile source per render: Overview and the
  Latency page default to the rolling `recent` window (labelled `last 60s`), while Last interval and
  Cumulative remain selectable. Any empty source keeps the same metric, share, sample and spectrum
  fields visible with no-value placeholders (`—`, `0 samples`) instead of swapping in lifetime
  cumulative percentiles, so values, fields and sample counts do not jump between refreshes.
  Populated spectrum tracks are focusable and carry their exact band/tick/dot values, so
  `mountCharts` can attach the shared floating tooltip on hover or focus, highlight the nearest
  marker (band, p95 tick or avg dot) and list samples/share without changing row height. Long poll
  errors render as a two-line clamped button (`errorNote` + `data-note-tip`); `notes.js` opens the
  full message in the wide shared tooltip on hover or focus, word-wrapped with anywhere breaking,
  and keeps the popover alive across live re-renders while the pointer or keyboard focus stays on
  it. Spectrum track listeners are wired once per element in a `WeakMap` and only rebound across
  same-markup remounts, so theme, window and average changes do not stack handlers. Duration
  formatting carries rounding at unit boundaries (`59.996 s` becomes `1m 00s`, not `60.00 s` or
  `1m 60s`), and the probe timeline's accessibility label reports unavailable decode time as `—`.
  Each
  band also gets a 3-tick x-axis beneath its track (0, half, and a rounded maximum in the same
  duration format); on wide `.spectrum-list` cards the p50/p95/p99/avg legend sits inline beside
  the row heading so the axis adds no card height, while narrow and inspector layouts stack the
  legend below the axis. The
  active spectrum/chart tooltip is remembered across live re-renders and restored with refreshed
  values, markers and pointers every state frame while its target still exists; switching views or
  losing the target clears it. The same field/height contract covers the other cards: finish rows keep
  count/share/delta/meter placeholders, rejection reasons keep a tag-list row, idle speculation
  keeps its trend chart surface and per-position ladder, the spec inspector keeps the
  accepted/proposed draft-step fields, and Live probes keeps every latest-result field and history
  cell (with a fixed two-row tag grid) before the first probe. Optional metric families that a
  server omits are rendered as `n/a` / `not exported` (or omitted from history) rather than zero.
- `probes.js` renders the probe console, latest-result timeline and all recorded probes in a
  vertically scrollable four-row history table (sticky header, `data-scroll-key` scroll/focus
  preservation across live re-renders);
  `inspector.js` renders the drill-down drawer for a selected signal (running, waiting, prefix,
  speculative acceptance, latency, KV cache) using the same components and charts.
- `charts.js` draws inline SVG with a real-pixel viewBox (measured container width, fixed
  height), grid, axes, area fill, multi-series and hover guide/tooltip; it also exports the shared
  `showTooltip`/`hideTooltip` placement helpers used by both charts and spectrum tracks. Lines and area fills use
  monotone cubic Hermite interpolation (Fritsch–Carlson clamping) so curves are smooth without
  overshooting or inventing values between samples; `renderSparkline` uses the same path builder.
  Missing samples stay gaps rather than zeros: contiguous finite runs are drawn solid, a subtle
  dashed smooth bridge continues the neighbouring tangent field across a gap, and isolated points
  get a visible marker so sparse series never render as an empty chart or meet at sharp angles.
  History charts and vital sparklines consume the server's uniform time-binned arrays for the
  selected window: live samples enter at the right edge, older bins scroll left, and
  left/centre/right time ticks (`spanSecs` labels such as `-5m`, `-2m 30s`, `now`) stay at fixed
  plot positions instead of rescaling or shifting on every poll. Long windows are downsampled
  server-side to at most `history` points (default 300), keeping smoothing readable. A topbar
  `Avg` switch overlays a trailing moving-average line (dashed; finite average points are connected
  with one smooth monotone curve across empty bins) and adds average rows to tooltips; only line
  charts draw it, not sparklines. The average
  line uses a dedicated warm yellow/orange `--avg` colour, falling back to the contrasting
  `--avg-alt` when a chart's main series already uses a similar warm colour, and its line stays
  solid even on value-gradient charts. Each average point covers the trailing window of the last
  10% of the visible time span from the chart's time step (at least 7 points when available,
  never more than the points shown; sequence charts use 10% of points with the same minimum of 7
  so sparse probe trends are genuinely smoothed rather than just shifted), ignoring missing bins
  rather than treating them as zero, so smoothing follows both the selected window and
  server-side bin width and does not hug the newest raw samples at the right edge. Probe trend
  charts use probe sequence numbers rather than a time window. The Reliability poll-health chart
  colors its line, area, markers and tooltip swatches with `pollHealthTone()` over the trailing
  five finite poll-failure points: green when all are 0%, amber as soon as any is above 0%, and
  red when their average reaches 10% (matching the Poll failures vital threshold). Charts re-render on resize, sidebar layout changes and theme changes; the
  main/inspector render cache includes the active theme, chart window and average state, and
  layout actions clear it, so paused views also redraw; no chart library is shipped. Each chart is a
  focusable `role="img"` SVG whose label summarizes latest/min/max per series; Left/Right,
  Home/End and PageUp/PageDown move a guide across samples, updating the visual tooltip and a
  polite screen-reader announcement. Hovered or focused charts redraw their tooltip with each live
  frame, keeping the selected sample for keyboard navigation and the pointer position for hover;
  the shared tooltip records its owner so spectrum and chart tooltips never hide each other.
- `app.css` defines ten palettes (`default`, `dark`, `black`, `dracula`, `gruvbox`, `nord`, `monokai`, `tokyo-night`, `purple`, `light`) as
  custom properties on `[data-theme]`; semantic classes (`c-ok`, `c-warn`, `c-err`, …) and SVG
  colours read them so switching theme is a single attribute change. Layout is a responsive
  12-column bento grid inside the workspace, with a sticky sidebar on desktop that can collapse to
  a 64px icon rail or be resized by dragging its right edge (collapsed state and width stored in
  `localStorage`), and a horizontal navigation strip on narrow screens.
- The topbar exposes a chart-window picker popover (30 s, 60 s, 2 m, 5 m, 10 m, 15 m, 30 m, 60 m, 4 h, 6 h, 8 h, 12 h, 16 h, 20 h, 24 h) grouped into Recent and Extended option grids; it is a
  `dialog` popover anchored to the trigger with roving focus, arrow/Home/End navigation, Escape and
  click-away dismissal, and returns focus to the trigger after selection. The adjacent `Avg`
  switch toggles the moving-average overlay; switches use a solid semantic background when on
  (accent for `Avg`, the theme's ok colour for probe auto-probe) with `--on-accent` text and knob
  so the on state is unmistakable. Both persist in `localStorage` (`vllm-telemetry-window`,
  `vllm-telemetry-average`). Changing the window closes the current stream, fetches
  `/api/state?window_s=…`, clears render caches and reconnects `/api/stream?window_s=…`; stale
  responses from a superseded selection are ignored.

The chosen theme is stored in `localStorage`; `--theme`/config only provides the initial value.
Keyboard focus and dialogs use native `<dialog>` elements for the command palette and help sheet;
the palette input exposes combobox semantics and `aria-activedescendant`. The command palette has
`aria-expanded`/option state, the sidebar resizer is a focusable separator with arrow/Home/End
keys and double-click reset, and the inspector is an `aside` with a backdrop, focus trap and
Escape close.

Exports are downloads (`Content-Disposition: attachment`), built from the app's captured records:
JSON holds every poll (snapshot + interval) and probe plus config totals; CSV is one row per poll
with latency phase percentiles in milliseconds. CSV keeps the stable core finish columns and
appends a `finished_<reason>` column for every other finish reason observed in the captured polls,
so non-core reasons such as `repetition` are not silently dropped. Poll records omit the latency
histograms that serialization skips, keeping their memory footprint to exported fields.

## API-only mode

An OpenAI-compatible server without a supported `/metrics` endpoint is still useful: `/health`,
`/version`, `/v1/models` and probes work. In API-only mode `backend` and `snapshot` are `None`,
`metrics_note` records why, metric views show an explanation and the probe view reports that the
probe is the main live signal. If the server later starts exposing metrics, the next scrape moves
out of API-only mode automatically.

## Stack choices and revisit triggers

The stack stays small on purpose: Rust + axum/tokio/serde/reqwest/clap/csv/toml (timestamps are
formatted in UTC with the standard library instead of a date-time crate), and vanilla ES modules
with inline SVG for the UI. Revisit specific pieces only when one of these triggers fires:

- **Custom SSE parser instead of an EventSource polyfill/library:** revisit if the protocol needs
  reconnection semantics beyond native `EventSource`, or multiple event types beyond `state`.
- **`include_str!` assets instead of `rust-embed`/build-time compression:** revisit if assets grow
  large enough to affect binary size or if cache busting per build becomes necessary.
- **Vanilla ES modules instead of a framework/bundler:** revisit if UI state becomes shared across
  many independent interactive widgets, or when component-level testing needs a DOM library.
- **Hand-written SVG charts instead of a chart library:** revisit if charts need zoom/brush,
  stacked or multi-axis layouts, or accessible data-table export from the chart itself.
- **Single binary instead of a crate split:** revisit when embedding into another service
  (below) requires a library API.

## Browser support and accessibility

Supported browsers: current evergreen Chrome/Edge, Firefox and Safari with ES modules,
`EventSource`, native `<dialog>`, `color-mix()` and `:focus-visible`. Web fonts and external
assets are not used, so the UI works offline from the binary alone. Layout is designed for desktop
telemetry use: every view fits above the fold at `1280×800` and `1366×768`, wider screens scale
up to `1920×1080`, and narrow screens collapse to a horizontal nav strip.

Approach: semantic landmarks, skip link, labelled nav/dialogs/controls, native buttons/links,
focus-visible rings, `aria-pressed` on pause, `aria-current` on the active view, combobox/listbox
semantics and `aria-activedescendant` in the palette, focus preservation and inspector focus trap,
`prefers-reduced-motion` support that collapses transitions and animations, and a WCAG AA-leaning
contrast palette with muted text rather than tiny low-contrast labels. Charts expose text summaries and keyboard sample
navigation as described above.

Manual checklist for UI changes (none of this is automated in CI beyond the hostile-string tests):

1. Tab through the skip link, sidebar, topbar, main controls, inspector and palette; focus stays
   visible and does not fall to `<body>` when live frames arrive.
2. Open a signal inspector with keyboard, Tab stays inside, Escape and the close button return
   focus to the originating tile.
3. Focus a chart and use arrow keys: the tooltip moves and the live region announces values.
4. With a screen reader or the accessibility tree, check the live region after target loss and
   recovery, the palette combobox active option, and chart/sparkline names.
5. Check all ten themes for 4.5:1 body-text contrast and that every view remains usable at
   `1366×768` and `1920×1080` without horizontal scrolling.
6. Confirm Space/Enter on focused buttons and links activates the control instead of pausing or
   switching views.

## Embedding into another service

This binary is not a drop-in library today. The router, `WebState`, handlers and assets are
`pub(crate)` inside a binary crate (`src/main.rs`), and the browser asset URLs and fetch/SSE calls
are root-absolute (`/`, `/assets/...`, `/api/...`, `/api/stream`). Mounting the UI under a path
such as `/ui` on another server therefore needs code changes on both sides; it is not simply
"no browser code changes".

The intended path, in order:

1. Move the neutral core (`prometheus.rs`, `metrics/`, `stats.rs`, `probe.rs`, probe-facing parts
   of `api.rs`) into a library crate so `Snapshot`, `IntervalStats` and histogram semantics can be
   reused by other front ends.
2. Extract `app`/`view`/`export`/`web`/`assets` into a library crate exposing a public router
   builder and a base-path-aware asset/fetch path (passed from `index.html`, or templated into the
   shell and JS as a `<base>`/config value). Add the root-absolute asset/API URLs to the
   CSP-safe injection and update the router's routes accordingly.
3. Implement the source seam: feed `ScrapePayload`/`Snapshot` from an in-process engine's live
   scheduler and counters instead of scraping loopback HTTP, keeping the HTTP poller for external
   servers. The state JSON shape stays the contract, guarded by `tests/js/state.fixture.json` and
   the Rust state-shape test.
4. Auth and Host/Origin handling: when embedded behind a host's existing auth, either keep this
   router on its own listener (which already enforces the guard) or pass the public host allowlist
   and auth middleware into the library router. The no-store headers, CSP, frame deny and key
   isolation continue to apply.

Until those steps exist, run this binary next to the host service (or on another port) rather
than mounting it inside the host's server.

## Testing and checks

- Rust unit/handler tests cover config precedence/validation and key redaction, Prometheus parsing,
  the vLLM fixture, histogram percentiles and resets, interval deltas, 24 h history bounds,
  uniform time-binned windows, probe SSE decoding and decode-window rules, app transitions/auto-
  probe, view serialization (no API key, cumulative percentiles, state-shape contract with the JS
  fixture, uniform selected-window series), exports from a captured snapshot, and every HTTP
  handler via `tower::ServiceExt::oneshot`, including SSE frame order and windowed frames, guard
  rejections, window query validation, JSON-only controls, and security headers on assets,
  `/health`, 404s and rejections.
- Local integration tests start in-process axum mocks on `127.0.0.1:0`: poller scrapes
  (full metrics, API-only, both-endpoints-failing), `probe::run` against a streaming SSE mock and
  an upstream HTTP error, and the probe handler flow without touching a real server.
- Browser modules are tested with Node's built-in runner (`node --test tests/js/`, zero
  dependencies): formatters, monotone path math and gap bridges, fixed window ticks, moving
  averages, hostile-string and prototype-named reason escaping across every view,
  API-only/waiting/degraded states and inspector signals, optional-family placeholders and
  speculation bonus-exclusion labels.
- `scripts/mock_server.py` is a stdlib-only vLLM/OpenAI mock (metrics, health, version, models,
  streaming chat, `--api-only`) for manual checks.
- `scripts/capture_demo.mjs` drives the real UI in headless Chrome against the mock server and
  encodes the README screenshot and demo with ffmpeg; it is development-only tooling.
- CI runs gitleaks (actions pinned by commit SHA), `cargo fmt --all --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`, a JavaScript syntax check
  (`node --check` on ESM copies and `scripts/capture_demo.mjs`), the zero-dependency browser
  tests, `cargo test` on Rust 1.88 and on macOS/Windows, and `cargo audit`; Dependabot keeps
  Cargo and Actions current. `dtolnay/rust-toolchain` stays on a toolchain ref because the action
  derives the installed toolchain from that ref.

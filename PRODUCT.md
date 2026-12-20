# Product

## Platform

web

## Users

Primary users are inference operators running a single vLLM server (or other OpenAI-compatible inference server). They use the dashboard from a browser on localhost or a trusted network to watch one live server in real time: throughput, latency, KV cache, scheduler pressure, reliability, speculative decoding and live probe results. They need a quick, trustworthy live view and session export from a browser, without a hosted monitoring stack.

## Product Purpose

vLLM Telemetry Deck is a lightweight, web-native telemetry deck built for vLLM and compatible with other OpenAI-compatible inference servers. One Rust binary serves an embedded single-page UI and polls the target server on the operator's behalf. Success means an operator can see an honest live picture of a single server from a browser, probe generation health on demand, and export the session for later analysis, with no Node toolchain, bundler, CDN or runtime JavaScript dependency beyond the browser.

## Positioning

- **Single binary, no front-end toolchain.** One Rust binary serves the embedded UI and polls the target; assets are compiled in with `include_str!`. Plain HTML, CSS and ES modules use no framework, bundler, npm lockfile or CDN and work offline.
- **Honest numbers.** Every displayed value comes from one scrape or one measured probe. Interval rates never mix cumulative counters with per-interval deltas, and histories stay within bounded memory.
- **Backend-neutral snapshot seam.** The browser, `view.rs`, `stats.rs`, `web.rs` and exports consume only `Snapshot` / `IntervalStats`; vLLM metric names live only in the vLLM backend module under `src/metrics/`.
- **Consistent measurement semantics.** Dashboard views, exports and probes all derive from the same snapshot seam, interval math, histogram quantile rules and probe measurement.
- **Safe defaults.** Binds `127.0.0.1`, has no login, keeps the API key server-side and makes streaming probes opt-in (apart from one one-token fingerprint request when a model is known).

## Operating Context

- The operator runs the dashboard alongside the target inference server, typically on localhost or a trusted network.
- The dashboard polls `/metrics`, `/health`, `/version` and `/v1/models`, and streams state to the browser over Server-Sent Events with a latest-state snapshot on every (re)connect. If the stream drops, the page polls `/api/state` and reconnects automatically.
- Session data lives in bounded memory on the server, including up to 24 hours of time-bucketed chart history; nothing is written to the server's disk. Exports download to the browser as JSON or CSV attachments.
- If the target answers but has no vLLM-compatible `/metrics`, API-only mode still shows server metadata and live probes instead of failing or showing zeros. A server exposing only OpenAI `/v1/*` endpoints is considered reachable once `/v1/models` answers.
- Full metric coverage requires vLLM 0.32+; older versions map the metrics they expose (including legacy KV/prefix/inter-token aliases) and optional families that are absent are shown as not exported rather than as zero.
- Configuration precedence, highest first: command-line flag, environment variable (`VLLM_TELEMETRY_URL`, `VLLM_TELEMETRY_API_KEY`), TOML file (including a `[probe]` section), built-in default.
- `scripts/mock_server.py` (Python standard library only) runs the dashboard without a GPU server, with `--api-only` exercising API-only mode.
- Development and checks use Rust 1.88+ (`cargo fmt`, `cargo clippy`, `cargo test`) plus optional Node for `node --check` syntax checks and the zero-dependency browser module tests (`node --test tests/js/*.test.js`); Node is not needed to build or run.

## Capabilities and Constraints

Capabilities:

- **Overview** — throughput with prefill/decode history, KV-cache and concurrency utilization, key-signal trends, latency tail distribution, finish-reason mix and a Signals feed derived from the current snapshot.
- **Latency** — TTFT and E2E percentile history, engine-phase breakdown (queue, prefill, decode, inter-token gap) with p50/p95/p99/avg, E2E share and a labeled 0 / midpoint / rounded-maximum time axis beneath each band, hover/focus tooltips that map spectrum bands, p95 ticks and average dots to exact values and refresh live with each state update, and a switch between last-60s rolling, last-interval and cumulative percentiles; sparse signals stay populated across quiet scrapes on the rolling window.
- **Engine & cache** — prefill and decode throughput, prefix-cache reuse trend and hit rate, KV-cache occupancy, running vs waiting scheduler history and session counter totals.
- **Reliability** — error rate, preemptions, admission rejects, poll-failure vitals, finish reasons with deltas and share, queue pressure, rejection reasons and poll health whose chart is colored green (no recent failures), amber (recent errors) or red (recent average failure rate of 10% or more); long poll errors clamp to two lines and open the full word-wrapped message in a popover on hover or focus.
- **Speculation** — acceptance rate, accepted draft tokens per draft step (excluding the bonus token), last-interval momentum, acceptance trend and per-draft-position acceptance.
- **Live probes** — an optional synthetic streaming Chat Completions request with real TTFT, token-chunk cadence and approximate decode tok/s (`(tokens − 1)` over the first-to-last token-chunk span, chunk-cadence based and approximate when a chunk carries multiple tokens); each probe opens a fresh non-pooled HTTP connection with `Connection: close`; model picker, auto-probe switch, TTFT/decode timeline, trend history and a scrollable four-row probe history table with a sticky
  header.
- **API-only mode** — servers without compatible `/metrics` still expose metadata and live probes.
- **Operator controls** — chart time-window picker popover (30 s–24 h, grouped recent/extended ranges, keyboard-navigable) and average-line switch remembered by the browser, refresh now, one-shot and auto probe, model selection, JSON/CSV session downloads, selectable themes remembered by the browser, keyboard shortcuts, command palette, help sheet, drill-down inspector for key signals, and pause/resume where pausing freezes the view while the stream keeps buffering the newest state.
- **HTTP surface** — `/`, `/assets/*`, `/health`, `/api/state`, `/api/stream`, `/api/refresh`, `/api/probe`, `/api/probe/auto`, `/api/model`, `/api/export?format=json|csv`.

Durable constraints:

- One dashboard watches one server; multi-target monitoring is a non-goal. Run several instances if needed.
- No users, sessions or login. The dashboard is meant for localhost or a trusted network; bind wider only on a trusted network or behind an authenticating reverse proxy.
- The API key never leaves the server. It is used only as a bearer header on outbound requests and must not appear in `StateView`, exports, error messages, logs or README examples with real values. `CfgView` exposes only `api_key_set`.
- No historical storage on disk; chart/session history is bounded in memory (up to 24 h of time-bucketed chart history) and exports are downloads built in memory.
- Exports never include the API key.
- Streaming probes are opt-in: they run only when requested or while auto-probe is on. One one-token non-streaming request is sent on the first successful scrape once a model is known to learn `system_fingerprint`.
- Environment reads happen only in `src/config.rs`.
- `unsafe` is forbidden (`unsafe_code = "forbid"`).
- Browser assets have no runtime dependencies, no build step, no CDN and must work offline; JS and CSS modules stay focused on one concern.
- `.rs` files stay under 600 lines outside test modules.
- No real hostnames, home paths, credentials or API keys in code, tests, fixtures, docs, comments or screenshots; use `example-model`, `localhost`/`127.0.0.1` and obvious test keys.
- Tests must never be loosened to make a change pass. Impossible-looking metric values (fractional counters, negative rates, missing samples) must be flagged rather than hidden.
- Contributions are Apache-2.0 with a DCO sign-off (`git commit -s`); published history is never rewritten; hooks run gitleaks and fail closed.
- Rust 1.88 or newer, edition 2024.
- The browser never learns vLLM metric names; a new backend is a module under `src/metrics/` plus a fixture test.

Undecided / open:

- No formal accessibility conformance target (see Accessibility & Inclusion).
- Supported browser versions beyond browsers with ES modules and `EventSource` are not documented.
- Embedding the UI into another service is a designed path, not current functionality.

## Brand Commitments

- Product name: vLLM Telemetry Deck (repository slug `vllm-telemetry-deck`, maintained at `github.com/akinsella/vllm-telemetry-deck`). The interface presents the "vLLM / telemetry deck" wordmark and a favicon.
- Terminology: views, live probes, API-only mode, Signals feed, inspector, snapshot seam, rolling-window, interval and cumulative percentiles, session exports.
- Voice: precise, technical, operator-facing and honest about what the data shows; documentation is direct and concise.

## Evidence on Hand

- `README.md` — product overview, views, quick start, configuration, keyboard shortcuts, HTTP surface and security posture.
- `docs/design.md` — architecture, snapshot seam, polling, probing, SSE protocol, browser modules, API-only mode, testing and embedding plan.
- `CHANGELOG.md` — 0.1.0 release contents.
- `CREDITS.md` — standards, techniques and dependency credits.
- `SECURITY.md` — exposure model and secret handling.
- `vllm-telemetry-deck.example.toml` — documented example configuration.
- `scripts/mock_server.py` — standard-library-only mock for vLLM/OpenAI endpoints used for manual checks.
- `tests/fixtures/` — vLLM metrics and SSE stream fixtures.
- There are no testimonials, case studies, press mentions, benchmarks or real deployment data; do not fabricate them.

## Product Principles

1. **Honest numbers first.** Every displayed value traces to one scrape or one measured probe; never mix cumulative counters with per-interval deltas or invent values between samples.
2. **One binary, no front-end toolchain.** Keep the UI embedded, dependency-free and offline-capable; no framework, bundler, CDN or npm lockfile.
3. **Backend-neutral by seam.** UI and export layers consume only `Snapshot` / `IntervalStats`; add new backends under `src/metrics/` with fixture tests rather than teaching the UI metric names.
4. **Safe by default.** Bind localhost, keep the API key server-side, keep probes opt-in, avoid server-side persistence, and make exports explicit downloads.
5. **Operator-first live view.** Optimize for an operator watching one server in real time: latest-state streaming, pause that buffers the newest state, honest API-only degradation instead of zeros, and exports for later analysis.

## Accessibility & Inclusion

- Baseline: keyboard-first interaction with no formal WCAG conformance target yet.
- Preserve semantic HTML, ARIA labels and state (`aria-pressed`, `aria-label`, labels on navigation and sidebar regions), a skip-to-content link, native `<dialog>` elements for the command palette and help sheet, documented keyboard shortcuts (`1`–`6`, `Space`, `⌘K`/`Ctrl+K`, `/`, `k`, `p`, `a`, `m`, `r`, `t`, `d`/`D`, `e`, `c`, `?`, `h`, `Esc`), visible keyboard focus, and a usable narrow-screen layout alongside desktop.
- Open: whether to adopt a formal conformance level such as WCAG 2.2 AA.

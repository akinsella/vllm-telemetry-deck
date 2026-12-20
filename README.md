# vLLM Telemetry Deck

[![CI](https://github.com/akinsella/vllm-telemetry-deck/actions/workflows/ci.yml/badge.svg)](https://github.com/akinsella/vllm-telemetry-deck/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

A lightweight, single-binary web dashboard for monitoring a **vLLM** server (and other
OpenAI-compatible inference servers). It polls the target server from the server side and streams
a live browser UI over Server-Sent Events. The UI is embedded in the Rust binary — no Node
toolchain, bundler, CDN or frontend runtime dependency.

<p align="center">
  <a href="docs/media/demo.mp4" title="Open the full-quality MP4 demo (28 s)">
    <img src="docs/media/demo.gif" alt="Animated demo of the vLLM Telemetry Deck: live overview, signal inspector, labeled latency spectrum axes, reliability and poll health, a streaming probe and theme cycling" width="900" />
  </a>
</p>

The animation above is a GIF, so it plays inline on GitHub; click it to open the full-quality
[`docs/media/demo.mp4`](docs/media/demo.mp4) (1920×1080, 28 s). Also available:
[static overview screenshot](docs/media/overview.png). All media are captured from the bundled
mock server's synthetic data with `node scripts/capture_demo.mjs` and show the current embedded UI,
including the labeled latency spectrum axes, poll-health chart styling and live-probe history.

## What it shows

The interface is a web-native telemetry deck: a sidebar of views, bento cards, ring gauges,
latency spectrum bands, smooth SVG charts, a drill-down inspector drawer, a command palette and a
pausable live stream.

- **Chart controls** — the topbar opens a time-window picker popover with the fixed history ranges
  grouped into recent (30 s, 60 s, 2 m, 5 m, 10 m, 15 m, 30 m, 60 m) and extended (4 h, 6 h, 8 h,
  12 h, 16 h, 20 h, 24 h) grids, supporting arrow-key navigation, Escape and click-away close; the
  same topbar toggles a dashed trailing moving-average line on line charts with average values in
  the tooltip. The average line uses a distinct warm yellow/orange colour (or a contrasting accent
  when the chart's main series is already warm), averages over the last 10% of the visible window
  (at least 7 points when available, never more than the points shown), scaled to the selected
  time range and bin width, and joins finite average points across empty bins with one smooth
  curve. Probe trend charts use the same 10% rule over probe sequence points with the same
  minimum of 7 points, so the overlay smooths the sequence instead of merely lagging it. Both
  preferences are remembered in the browser. The server retains
  the last 24 hours of chart history in bounded memory (1-second-minimum buckets) and downsamples
  each selected window to at most `history` uniform epoch-aligned points per chart, so long windows
  stay smooth, state frames stay bounded, and refreshes do not resample the chart or jump its
  Y axis.
- **Overview** — throughput hero with prefill/decode chart, KV-cache and concurrency ring gauges,
  key-signal tiles with sparklines (click any tile for details), a latency tail spectrum, finish
  reasons and a compact **Signals** feed derived from the current snapshot.
- **Latency** — TTFT and E2E percentile cards with history charts, plus an engine-phase spectrum
  (queue, prefill, decode, inter-token gap) showing p50/p95/p99/avg and E2E share, with a labeled
  0 / midpoint / maximum time axis beneath each band so marker positions are readable. The default
  source sums histogram deltas from the last 60 seconds server-side, so sparse traffic does not
  flicker between bars and `0 samples`; switch between last 60s, last interval and cumulative
  percentiles. Hovering or focusing a spectrum track shows a tooltip that maps the p50→p99 band,
  p95 tick and avg dot to their exact values (plus samples and E2E share), highlighting the nearest
  marker; the tooltip stays live and updates its values on every state refresh while hovered or
  focused, as do chart tooltips. Signals with no observations in the selected source show no-value placeholders (`—`,
  `0 samples`) instead of hiding fields or mixing in lifetime cumulative values.
- **Engine & cache** — prefill and decode throughput streams, prefix-cache reuse trend and hit
  ring, KV-cache occupancy, running vs waiting scheduler chart and session counter totals.
- **Reliability** — error rate, preemptions, admission rejects and poll-failure vitals; finish
  reasons with deltas and share meters; queue pressure and rejection reasons; poll health with a
  history chart whose line and area are green when the trailing five points show no failures,
  amber as soon as recent points show errors, and red once their average reaches 10%. Poll errors
  clamp to two lines so they never widen the card, and hovering or focusing the clipped note opens
  a popover with the full word-wrapped message.
- **Speculation** — acceptance ring, accepted draft tokens per draft step (the bonus token is
  not counted), last-interval momentum, acceptance trend and per-draft-position acceptance bars.
- **Live probes** — optional synthetic streaming Chat Completions request with real TTFT, mean
  token-bearing chunk gap and approximate decode tok/s (`(tokens − 1)` over the first-to-last
  token-chunk span, falling back to stream end when chunks arrive together; multi-token chunks
  make it an estimate); model picker, auto-probe switch, TTFT/decode flight timeline, trend charts
  and a scrollable four-row probe history table with a sticky header. Each probe uses a fresh HTTP
  connection (`Connection: close`, no idle pooling) so gateways cannot answer 502 by reusing a
  connection that just carried an SSE stream, and every probe has a 120 s overall deadline
  (connect, headers and stream) in addition to the per-chunk idle timeout. Latest-result fields and
  history columns stay visible with placeholders before the first probe.
- **API-only mode** — if the server answers but has no vLLM-compatible `/metrics`, the deck still
  shows server metadata and live probes instead of failing.
- **Ten built-in themes** — `default`, `dark`, `black`, `dracula`, `gruvbox`, `nord`, `monokai`,
  `tokyo-night`, `purple` and `light`; cycle with `t` and the choice is remembered in the browser.

State reaches the browser over Server-Sent Events with a latest-state snapshot on every (re)connect.
If the stream drops, the page polls `/api/state` and reconnects on its own. Pausing freezes the view
while the stream keeps buffering the newest state.

## Requirements

- **To run:** a vLLM server (or another OpenAI-compatible server), or the bundled Python mock.
  No Node or JavaScript runtime is needed.
- **To build:** Rust 1.88 or newer.
- **Optional dev tools:** Python 3 for the mock server, Node for the browser module tests, and
  Chrome + ffmpeg only for regenerating the README media.

## Install

Build from source:

```sh
git clone https://github.com/akinsella/vllm-telemetry-deck.git
cd vllm-telemetry-deck
cargo build --release
```

The binary is `./target/release/vllm-telemetry-deck` (a single stripped executable, about 5 MB).

To put it on your `PATH`:

```sh
cargo install --path .
```

Or install directly from GitHub without cloning first:

```sh
cargo install --git https://github.com/akinsella/vllm-telemetry-deck
```

Then check the flags with `vllm-telemetry-deck --help`.

## Use with vLLM

1. Start your vLLM server (default port 8000):

   ```sh
   vllm serve <model> --port 8000
   ```

2. Start the dashboard against it:

   ```sh
   vllm-telemetry-deck --url http://localhost:8000
   ```

3. Open <http://127.0.0.1:8080/>.

If vLLM requires an API key, pass it through the environment so it stays out of shell history and
process lists:

```sh
export VLLM_TELEMETRY_API_KEY="your-api-key"
vllm-telemetry-deck --url http://localhost:8000
```

The key is used only by the server as a bearer token for outbound requests and never reaches the
browser, state frames or exports. You can also put it in a `0600` TOML config file or use
`--api-key` (which is visible in `ps`). The target URL must use `http://` or `https://` and must
not embed credentials, a query string or a fragment; validation errors never echo the raw URL.

### vLLM version coverage

The full mapped metric set requires **vLLM 0.32 or newer** (tested against the v0.34.0 exposition).

| vLLM version | Coverage |
| --- | --- |
| 0.32+ | All mapped families, including waiting-by-reason and admission rejections |
| 0.20–0.31 | Waiting-by-reason works; admission rejections are shown as not exported |
| 0.16–0.19 | Cached prefill works; waiting-by-reason and admission rejections are not exported |
| 0.11–0.15 | Inter-token latency, prefix reuse and spec decoding; cached prefill is not exported |
| 0.7–0.10 | Legacy KV (`gpu_cache_usage_perc`), legacy prefix counters and legacy TPOT aliases are mapped; spec decoding needs 0.9+ |
| 0.6 | Core counters only; legacy gauge-only KV/prefix/spec names are not mapped |

Multi-engine deployments average per-engine KV usage, sum per-engine cache capacity and report
sleeping unless every engine is awake. Optional families that a server does not export are shown
as not exported (or omitted from history) rather than as zero. A server exposing only OpenAI
`/v1/*` endpoints works in API-only mode once `/v1/models` answers.

### Try it without a GPU

The repository includes a standard-library-only mock server with synthetic vLLM-style metrics:

```sh
python3 scripts/mock_server.py
vllm-telemetry-deck --url http://127.0.0.1:8000
```

Open <http://127.0.0.1:8080/>. If you have not installed the binary yet, run the second command as
`cargo run --release -- --url http://127.0.0.1:8000`.

`python3 scripts/mock_server.py --api-only` hides `/metrics` to exercise API-only mode.

## Run with options

Every command-line option has a matching TOML key where applicable, and the URL and API key can
also come from the environment (see [Configuration](#configuration) for precedence).

```sh
# Target the default vLLM URL, change the dashboard listener and polling limits
vllm-telemetry-deck \
  --url http://localhost:8000 \
  --host 127.0.0.1 \
  --port 9090 \
  --refresh-ms 500 \
  --timeout-ms 5000 \
  --history 600

# Choose the initial theme and default live-probe model
# (use a model name returned by the target's /v1/models endpoint)
vllm-telemetry-deck --theme purple --model example-model

# URL and API key from the environment (preferred over --api-key)
export VLLM_TELEMETRY_URL="http://localhost:8000"
export VLLM_TELEMETRY_API_KEY="your-api-key"
vllm-telemetry-deck

# Or pass URL and API key as flags (the key is visible in ps)
vllm-telemetry-deck --url http://localhost:8000 --api-key "your-api-key"

# Use an explicit TOML config file
cp vllm-telemetry-deck.example.toml ./config.toml
# edit ./config.toml, then:
vllm-telemetry-deck --config ./config.toml

# Print help or version
vllm-telemetry-deck --help
vllm-telemetry-deck --version
```

`--host` defaults to `127.0.0.1`. Only bind a wider address on a trusted network (or behind an
authenticating reverse proxy), since the dashboard has no login.

## Configuration

Precedence, highest first: command-line flag, environment variable, TOML file, built-in default.

| Environment variable | Equivalent flag | Purpose |
| --- | --- | --- |
| `VLLM_TELEMETRY_URL` | `--url` | Base URL of the target server |
| `VLLM_TELEMETRY_API_KEY` | `--api-key` | Bearer token sent to the target |

Environment variables are read only in `src/config.rs`.

Default config file location:

- Linux: `~/.config/vllm-telemetry-deck/config.toml`
- macOS: `~/Library/Application Support/vllm-telemetry-deck/config.toml`
- Windows: `%APPDATA%\vllm-telemetry-deck\config.toml`

Example config file (all keys; see
[`vllm-telemetry-deck.example.toml`](vllm-telemetry-deck.example.toml) for comments):

```toml
url = "http://localhost:8000"
# api_key = "your-api-key"          # prefer VLLM_TELEMETRY_API_KEY or chmod 600

host = "127.0.0.1"
port = 8080
refresh_ms = 1000
timeout_ms = 10000
theme = "default"
# model = "example-model"           # default: first model from /v1/models
history = 300

[probe]
prompt = "Reply with the single word: pong"
max_tokens = 16
auto_interval_secs = 5
```

| Flag | Default | Meaning |
| --- | --- | --- |
| `--url <URL>` | `http://localhost:8000` | Target OpenAI-compatible server (`http://` or `https://`, no credentials, query string or fragment) |
| `--api-key <KEY>` | none | Bearer token sent to the target; never sent to the browser (visible in `ps`; prefer `VLLM_TELEMETRY_API_KEY` or a `0600` config file) |
| `--host <ADDR>` | `127.0.0.1` | Dashboard listen address |
| `--port <PORT>` | `8080` | Dashboard listen port |
| `--refresh-ms <MS>` | `1000` | Metrics poll interval (minimum 100) |
| `--timeout-ms <MS>` | `10000` | HTTP timeout / streaming idle timeout against the target (minimum 100); probes also stop after 120 s overall |
| `--theme <NAME>` | `default` | Initial theme: `default`, `dark`, `black`, `dracula`, `gruvbox`, `nord`, `monokai`, `tokyo-night`, `purple`, `light` |
| `--model <MODEL>` | first from `/v1/models` | Default model for the live probe |
| `--history <N>` | `300` | Maximum points returned per history chart window (10–10000); the server retains up to 24 h in time buckets and downsamples the selected 30 s–24 h window to this many points |
| `--config <PATH>` | platform config dir | Explicit TOML config file |
| `-h`, `--help` | — | Print help |
| `-V`, `--version` | — | Print version |

The TOML file also has a `[probe]` section: `prompt`, `max_tokens` (default 16, minimum 1) and
`auto_interval_secs` (default 5, minimum 1).

The server warns on Unix if a config file containing a key is readable by other users, and redacts
the key from debug output, TOML parse errors and upstream error snippets.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `1`–`6` | Overview, Latency, Engine & cache, Reliability, Speculation, Live probes |
| `Space` | Pause / resume the live view (stream keeps buffering) |
| `⌘K` / `Ctrl+K` or `/` or `k` | Open the command palette |
| `p` | Run one streaming probe |
| `a` | Toggle auto-probe |
| `m` | Cycle the probe model |
| `r` | Poll the target now |
| `t` | Cycle the colour theme (remembered in `localStorage`) |
| `d` / `Shift+D` | Cycle the chart time window forward / back (`30s` → `24h`, remembered in `localStorage`) |
| `[` | Collapse or expand the sidebar rail (remembered in `localStorage`) |
| `e` / `c` | Download the session as JSON / CSV |
| `?` / `h` | Open help; `Esc` closes dialogs, the inspector drawer or help |

Legacy hash names (`#dashboard`, `#throughput`, `#outcomes`, `#spec`, `#probe`) still resolve to
their new views.

## HTTP surface

| Route | Method | Purpose |
| --- | --- | --- |
| `/` and `/assets/*` | GET | Embedded UI (HTML, CSS, ES modules, inline icons) |
| `/health` | GET | Dashboard liveness |
| `/api/state` | GET | Current state snapshot as JSON |
| `/api/stream` | GET | SSE stream (`state` events carrying the same JSON) |
| `/api/refresh` | POST | Ask the poller to scrape now (429 if the bounded queue is already full) |
| `/api/probe` | POST | Start one streaming probe (409 if none can start) |
| `/api/probe/auto` | POST | `{"enabled": true\|false}` toggles auto-probe |
| `/api/model` | POST | `{"model": "..."}` selects a listed probe model |
| `/api/export?format=json\|csv` | GET | Session download (polls + probes; never the API key) |

Every control `POST` must send `Content-Type: application/json` and an explicit JSON body (`{}`
when there are no fields); `POST /api/probe/auto` and `POST /api/model` also reject non-JSON
bodies. All responses carry a CSP and `nosniff`; see [SECURITY.md](SECURITY.md) for the full
request guard.

## Security posture

- **No login.** The dashboard is meant for localhost or a trusted network; keep the default
  `127.0.0.1` bind unless you trust everyone who can reach the port, or put an authenticating
  reverse proxy in front of it.
- **Browser trust boundary.** A loopback bind only accepts loopback `Host` headers (DNS-rebinding
  protection). Control requests must be same-origin JSON `POST`s: cross-site `Sec-Fetch-Site`,
  foreign or `null` `Origin`, non-JSON `Content-Type` and missing/foreign `Host` are rejected
  before handlers run. Wildcard binds (`0.0.0.0`/`::`) accept any `Host`, so treat them as
  explicit network exposure.
- **Security headers.** Every response (including rejections and `404`s) carries a
  same-origin CSP (`script-src 'self'`), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY` and `Cache-Control: no-store` (assets
  use `no-cache`).
- **The API key stays on the server.** It is used only as a bearer token for outbound requests to
  the configured target, cross-origin redirects are refused, and it never appears in state frames,
  exports, error snippets or logs. Target-controlled metadata that reaches state (version, model
  IDs, metric labels, fingerprint, finish reason, probe errors) is scrubbed of the key in case an
  upstream echoes it; URLs with credentials, query strings or fragments are rejected at startup
  without echoing the raw input.
- **Bounded resources.** Target response bodies, metric samples, label lengths, metadata fields
  and label cardinality are capped, probe streams stop at 8 MiB and 120 s, chart history retains
  at most 24 hours in bounded time buckets, poll history is limited to 14,400 records without
  retaining non-exported histograms, SSE connections are capped, and session exports serialize
  from a captured copy without holding the app lock.
- **Exports are downloads.** Export endpoints build the file in memory and return it as an
  attachment; nothing is written to the server's disk.
- **Probes are opt-in.** A streaming probe runs only when requested or while auto-probe is on.
  One one-token non-streaming request is sent on the first successful scrape once a model is
  known to learn `system_fingerprint`, and refreshed on reconnect or periodically.

See [SECURITY.md](SECURITY.md) for reporting.

## Browser support and accessibility

The UI needs a current evergreen browser with ES modules, `EventSource`, native `<dialog>`,
`color-mix()` and `:focus-visible` (current Chrome/Edge, Firefox, Safari). It works offline with no
external fonts, scripts, images or CDN. Charts are focusable SVGs with text summaries and arrow-key
point navigation; the inspector traps focus and returns it on close; connection-state changes are
announced through a polite live region. See [docs/design.md](docs/design.md) for the accessibility
approach and manual checklist.

## Development and contributing

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
node --test tests/js/*.test.js
```

To regenerate the README screenshot and demo (needs a built release binary, Python 3, Chrome and
ffmpeg):

```sh
cargo build --release
node scripts/capture_demo.mjs
```

More detail:

- [docs/design.md](docs/design.md) — architecture, snapshot seam, SSE protocol, browser modules,
  backend extension and embedding.
- [CONTRIBUTING.md](CONTRIBUTING.md) — checks, hooks and what a pull request should contain.
- [CREDITS.md](CREDITS.md) — standards, techniques and dependency credits.
- [AGENTS.md](AGENTS.md) — repository rules for humans and coding agents.

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

This project is independent and is not affiliated with or endorsed by the vLLM project.

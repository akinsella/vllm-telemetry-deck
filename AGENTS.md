# Repository rules

For humans and coding agents working in `vllm-telemetry-deck`.

## Before coding

1. Read [README.md](README.md) and [docs/design.md](docs/design.md).
2. Design for the end state first, then build the smallest clean piece that moves toward it.

## Conventions

- **Backends live behind the snapshot seam.** The browser, `view.rs`, `stats.rs`, `web.rs` and
  exports only consume `Snapshot` / `IntervalStats` from `src/metrics/`. They never learn vLLM
  metric names. A new backend is a module under `src/metrics/` plus a fixture test.
- **Environment reads happen only in `src/config.rs`** (`VLLM_TELEMETRY_URL`, `VLLM_TELEMETRY_API_KEY`).
- **No `unsafe`.** The crate has `unsafe_code = "forbid"`.
- **No private information.** No real hostnames, home paths, credentials or API keys in code,
  tests, fixtures, docs or comments. Use `example-model`, `localhost`/`127.0.0.1`, and obvious
  test keys.
- **The API key never leaves the server.** It may be used only as a bearer header on outbound
  requests, must not appear in `StateView`, exports, error messages, logs or README examples with
  real values. Tests assert that exports and state do not contain the key.
- **Keep files short and readable.** `.rs` files stay under 600 lines outside test modules; JS and
  CSS modules stay focused on one concern. Split early.
- **No runtime dependencies in the browser.** Plain HTML/CSS/ES modules embedded with
  `include_str!`; no framework, no bundler, no CDN. UI assets must work offline.
- **Never loosen a test** to make a change pass. Fix the code or add a narrower test with a reason
  in its name.
- **Flag odd numbers.** If a metric, fixture or test value looks impossible (fractional counters
  in real scrapes, negative rates, missing samples), surface it in the PR instead of hiding it.

## Checks

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

JavaScript syntax check (ES modules) and zero-dependency browser module tests:

```sh
tmp="$(mktemp -d)"
for f in assets/*.js; do cp "$f" "$tmp/$(basename "${f%.js}").mjs"; done
for f in "$tmp"/*.mjs; do node --check "$f"; done
node --test tests/js/*.test.js
```

Manual smoke test:

```sh
python3 scripts/mock_server.py            # add --api-only to hide /metrics
cargo run -- --url http://127.0.0.1:8000  # open http://127.0.0.1:8080/
```

## Git hygiene

- Contributions are Apache-2.0 with a DCO sign-off: `git commit -s`.
- Never rewrite published history.
- Enable hooks with `git config core.hooksPath .githooks`; they run gitleaks and fail closed.
  Never bypass with `--no-verify`.

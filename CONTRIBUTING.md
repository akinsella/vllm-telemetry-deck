# Contributing

Thank you for looking. Issues and pull requests are welcome.

## Sign-off

Contributions are under Apache-2.0 and follow the
[Developer Certificate of Origin](https://developercertificate.org/). Sign every commit:

```sh
git commit -s
```

That adds a `Signed-off-by:` line with your name and email address. A CI check (`dco`) fails a pull
request if any of its commits lacks it.

## Set up

1. Install Rust 1.88 or newer with `rustfmt` and `clippy` (`rustup component add rustfmt clippy`).
   Node is optional and only used to syntax-check the browser modules and run their
   zero-dependency unit tests.
2. Optional but recommended: install [gitleaks](https://github.com/gitleaks/gitleaks) and turn on
   the repository hooks:

   ```sh
   git config core.hooksPath .githooks
   ```

The hooks run gitleaks on what you commit and push and refuse to run without it. Never bypass them
with `--no-verify`; CI scans for secrets too.

## Build and test

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

JavaScript syntax check:

```sh
tmp="$(mktemp -d)"
for f in assets/*.js; do cp "$f" "$tmp/$(basename "${f%.js}").mjs"; done
for f in "$tmp"/*.mjs; do node --check "$f"; done
```

Browser module tests (zero dependencies, plain `node --test`):

```sh
node --test tests/js/*.test.js
```

To try the dashboard without a server, start the mock and point the binary at it:

```sh
python3 scripts/mock_server.py
cargo run --release -- --url http://127.0.0.1:8000
```

Open <http://127.0.0.1:8080/>. `python3 scripts/mock_server.py --api-only` hides `/metrics` to
exercise API-only mode.

## README media

The overview screenshot and animated demo under `docs/media/` are generated from the real
dashboard and the bundled mock server, not mocked up. Refresh them after a visible UI change:

```sh
cargo build --release
node scripts/capture_demo.mjs
```

The script needs Python 3, Google Chrome or Chromium (`CHROME_BIN` overrides the path) and ffmpeg
(`FFMPEG_BIN` overrides the path). It writes `overview.png`, `demo.mp4` and `demo.gif`, and leaves
the app runtime untouched. All values in the media come from synthetic `example-model` data on
loopback.

## What a pull request should have

- One concern per pull request, with a short explanation of the why.
- Tests for behaviour changes: Rust unit/handler/integration tests and `node --test` tests for
  browser rendering/escaping changes, plus a manual or automated check of the affected browser
  view. Never loosen an existing test to make a change pass.
- No real hostnames, paths, credentials or API keys in code, fixtures, docs or screenshots.
- `.rs` files under 600 lines outside tests where practical, and browser assets with no new
  runtime dependency, build step or CDN reference.
- Updated README, `docs/design.md` or `vllm-telemetry-deck.example.toml` when behaviour or configuration
  changes.
- Open standards, techniques and third-party dependencies credited in `CREDITS.md`.

## Reporting problems

- Bugs and feature requests: use the issue templates.
- Security issues: follow [SECURITY.md](SECURITY.md), not a public issue.

## What and why

<!-- One concern per pull request. Say what changes and why, for a reader who was not there. -->

## Checklist

- [ ] Every commit is signed off (`git commit -s`).
- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass.
- [ ] Tests that would fail without the change; any new metric or fixture is sanitized.
- [ ] Backend change: parser lives in `src/metrics/`, the UI needs no change.
- [ ] No private information (hosts, addresses, home paths), no secret, no API key in exports.
- [ ] If AI wrote part of this, I say so here and I answer for every line.

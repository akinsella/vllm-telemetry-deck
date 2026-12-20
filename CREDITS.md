# Credits

vLLM Telemetry Deck implements open standards and builds on the projects below.

## Measurement core

- **[vLLM](https://github.com/vllm-project/vllm)** — Prometheus metric family names and semantics
  (`vllm:*` counters/histograms, cache config info, finish reasons, speculative decoding stats).
- **[Prometheus](https://prometheus.io/docs/concepts/metric_types/#histogram)** — histogram
  quantile interpolation and the text exposition format.
- **[OpenAI Chat Completions API](https://platform.openai.com/docs/api-reference/chat)** —
  streaming SSE chunk format, `stream_options.include_usage`, and `system_fingerprint`.

## Visualisation and techniques

- **Monotone cubic Hermite interpolation (Fritsch–Carlson)** — smooth curve paths in
  `assets/charts.js` that never overshoot the samples; implemented directly, no plotting library.

## Libraries

- [axum](https://github.com/tokio-rs/axum), [tokio](https://tokio.rs), [serde](https://serde.rs),
  [reqwest](https://github.com/seanmonstar/reqwest), [rustls](https://github.com/rustls/rustls),
  [clap](https://github.com/clap-rs/clap), [csv](https://github.com/BurntSushi/rust-csv),
  [toml](https://github.com/toml-rs/toml), [futures-util](https://github.com/rust-lang/futures-rs),
  [anyhow](https://github.com/dtolnay/anyhow), [dirs](https://github.com/dirs-dev/dirs-rs).

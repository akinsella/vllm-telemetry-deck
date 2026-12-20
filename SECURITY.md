# Security policy

`vllm-telemetry-deck` is a monitoring dashboard: it scrapes metrics from a configured server and, when
asked, sends a small synthetic chat request. It has no login and is intended for localhost or a
trusted network.

## Reporting a vulnerability

Please report privately, not in a public issue.

Use GitHub's private vulnerability reporting: open the **Security** tab of this repository and
choose **Report a vulnerability**. Only the maintainers see the report.

Include what you found, how to reproduce it and what you think it affects. You will get an answer,
and a fix or an explanation when we have one. Please give us time to fix before you disclose.

## Exposure and request guard

The dashboard binds `127.0.0.1` by default. It still performs no authentication, so anyone who can
reach the port can read state, download exports and trigger probes. Only bind a wider address on a
network you trust, or put an authenticating reverse proxy in front of it.

The HTTP server enforces a browser trust boundary derived from the configured listen host:

- **Host allowlist.** A loopback bind (`127.0.0.1`, `::1`, `localhost`) only accepts loopback
  `Host` headers. This blocks DNS-rebinding attacks where a malicious site resolves its own name to
  loopback. A specific non-loopback bind accepts that host name plus loopback names. A wildcard
  bind (`0.0.0.0`, `::`, `*`) accepts any non-empty `Host` and is an explicit network exposure.
  Requests without a `Host` header are refused. If an authenticating reverse proxy forwards a
  public `Host`, bind to that host name (or rewrite `Host` to `127.0.0.1:<port>`) so the allowlist
  matches.
- **CSRF defense in depth on control requests.** Every `POST`, `PUT`, `PATCH` and `DELETE` must
  carry `Content-Type: application/json`, must not send a cross-site `Sec-Fetch-Site` value (only
  `same-origin` and `none` are allowed), and if it sends an `Origin` header that origin must match
  the request's `Host` (the literal `null` origin is refused). Rejected requests do not reach
  handlers. For example, `POST /api/refresh` needs an explicit `{}` JSON body.
- **Response headers.** Every response, including guard rejections, `404`s and extractor errors,
  carries `Content-Security-Policy` (`default-src 'self'; script-src 'self'; style-src 'self'
  'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none';
  frame-ancestors 'none'; form-action 'none'`), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, and `Cache-Control: no-store` unless the
  handler sets `no-cache` for embedded assets. The CSP allows inline `style` attributes used for
  chart geometry/colours; it does not allow inline scripts or third-party origins.

These checks stop browser-driven cross-site requests and DNS rebinding; they are not a substitute
for authentication when the port is reachable by untrusted clients.

## Secrets

The configured API key is sent only as an `Authorization: Bearer` header to the configured target
server. It is never sent to the browser, written to exports, logged, or shown in the UI beyond
whether one is set.

- Prefer `VLLM_TELEMETRY_API_KEY` or a config file readable only by you (`chmod 600`) over `--api-key`,
  whose value is visible in process listings. The server warns on Unix when a config file that
  contains an `api_key` is group- or world-readable.
- `Debug` output for configuration redacts the key, TOML parse errors mask `api_key` lines, and
  upstream error bodies are truncated and scrubbed of the configured key before they reach the
  browser or stderr. Target-controlled metadata that enters state (version, model IDs, metric
  labels, fingerprint, finish reason, probe content-type errors) is scrubbed too, so an upstream
  echoing the bearer token cannot surface it in state or exports.
- The target URL may not embed credentials, a query string or a fragment, and validation errors do
  not echo the raw URL.
- Outbound requests only follow redirects that stay on the exact same scheme, host and port;
  cross-origin redirects are refused, so a redirect can never forward the bearer token or probe
  traffic to another origin. Streaming probes are also bounded by a 120 s overall deadline.

If you find a secret anywhere in this repository or its history, report it the same way. Do not
post it publicly.

## Supported versions

Security fixes target the latest release. Before the first release, fixes land on the `main`
branch only.

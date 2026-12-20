//! Command line, environment, and TOML configuration.
//!
//! Precedence (highest first): command line flag, environment variable, config file, default.
//! Environment variables are read only in this module: `VLLM_TELEMETRY_URL` and `VLLM_TELEMETRY_API_KEY`.

use std::env;
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::theme;

pub(crate) const DEFAULT_URL: &str = "http://localhost:8000";
pub(crate) const DEFAULT_HOST: &str = "127.0.0.1";
pub(crate) const DEFAULT_PORT: u16 = 8080;
pub(crate) const DEFAULT_REFRESH_MS: u64 = 1_000;
pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub(crate) const DEFAULT_HISTORY: usize = 300;
pub(crate) const DEFAULT_PROBE_PROMPT: &str = "Reply with the single word: pong";
pub(crate) const DEFAULT_PROBE_MAX_TOKENS: u32 = 16;
pub(crate) const DEFAULT_PROBE_INTERVAL_SECS: u64 = 5;

/// Export format for a session download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ExportFormat {
    Json,
    Csv,
}

impl ExportFormat {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ExportFormat::Json => "json",
            ExportFormat::Csv => "csv",
        }
    }

    pub(crate) fn content_type(self) -> &'static str {
        match self {
            ExportFormat::Json => "application/json",
            ExportFormat::Csv => "text/csv; charset=utf-8",
        }
    }
}

/// Bearer token wrapper whose `Debug`/`Display` never expose the secret.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ApiKey(String);

impl ApiKey {
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The only way to read the secret; callers must not log or serialize the result.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(\"***\")")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl FromStr for ApiKey {
    type Err = std::convert::Infallible;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(Self(value.to_string()))
    }
}

/// Command line flags for the web dashboard.
#[derive(Clone, Parser)]
#[command(name = "vllm-telemetry-deck", version, about, long_about = None)]
pub struct Cli {
    /// Path to the TOML config file [default: <config dir>/vllm-telemetry-deck/config.toml]
    #[arg(long, value_name = "PATH")]
    pub(crate) config: Option<PathBuf>,
    /// Base URL of the server (overrides config and VLLM_TELEMETRY_URL)
    #[arg(long, value_name = "URL")]
    pub(crate) url: Option<String>,
    /// API key sent as a Bearer token (overrides config and VLLM_TELEMETRY_API_KEY; visible in ps)
    #[arg(long, value_name = "KEY")]
    pub(crate) api_key: Option<ApiKey>,
    /// Address the dashboard listens on (default: 127.0.0.1)
    #[arg(long, value_name = "ADDR")]
    pub(crate) host: Option<String>,
    /// Port the dashboard listens on (default: 8080)
    #[arg(long, value_name = "PORT")]
    pub(crate) port: Option<u16>,
    /// Metrics poll interval in milliseconds (minimum 100)
    #[arg(long, value_name = "MS")]
    pub(crate) refresh_ms: Option<u64>,
    /// HTTP timeout in milliseconds (minimum 100)
    #[arg(long, value_name = "MS")]
    pub(crate) timeout_ms: Option<u64>,
    /// Colour theme: default, dark, black, dracula, gruvbox, nord, monokai, tokyo-night, purple, light
    #[arg(long, value_name = "NAME")]
    pub(crate) theme: Option<String>,
    /// Default model for the live probe (default: first model the server reports)
    #[arg(long, value_name = "MODEL")]
    pub(crate) model: Option<String>,
    /// Maximum points per history chart window (10-10000); up to 24 h is retained
    #[arg(long, value_name = "N")]
    pub(crate) history: Option<usize>,
}

impl fmt::Debug for Cli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cli")
            .field("config", &self.config)
            .field("url", &self.url)
            .field("api_key", &self.api_key)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("refresh_ms", &self.refresh_ms)
            .field("timeout_ms", &self.timeout_ms)
            .field("theme", &self.theme)
            .field("model", &self.model)
            .field("history", &self.history)
            .finish()
    }
}

/// Settings for the optional synthetic streaming probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ProbeSection {
    /// User message sent by the probe.
    pub(crate) prompt: String,
    /// Maximum decode tokens for the probe reply.
    pub(crate) max_tokens: u32,
    /// Seconds between probes while auto-probe is on.
    pub(crate) auto_interval_secs: u64,
}

impl Default for ProbeSection {
    fn default() -> Self {
        Self {
            prompt: DEFAULT_PROBE_PROMPT.to_string(),
            max_tokens: DEFAULT_PROBE_MAX_TOKENS,
            auto_interval_secs: DEFAULT_PROBE_INTERVAL_SECS,
        }
    }
}

/// Resolved runtime configuration for the dashboard and its target server.
#[derive(Debug, Clone)]
pub struct Config {
    pub(crate) url: String,
    pub(crate) api_key: Option<ApiKey>,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) refresh_ms: u64,
    pub(crate) timeout_ms: u64,
    pub(crate) theme: String,
    pub(crate) model: Option<String>,
    pub(crate) history: usize,
    pub(crate) probe: ProbeSection,
    /// Path the configuration was (or would be) read from.
    pub(crate) config_path: PathBuf,
    /// Whether `config_path` existed and was loaded.
    pub(crate) config_loaded: bool,
}

impl Config {
    /// Resolves configuration from every source and validates the result.
    pub(crate) fn load(cli: Cli) -> Result<Self> {
        let explicit = cli.config.is_some();
        let path = cli.config.clone().unwrap_or_else(default_config_path);
        let mut file_has_key = false;
        let (file, loaded) = if path.exists() {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("reading config {}", path.display()))?;
            let parsed: FileConfig = toml::from_str(&text).map_err(|error| {
                let message = safe_toml_error(&error, &text);
                anyhow!("parsing config {}: {message}", path.display())
            })?;
            file_has_key = parsed.api_key.as_deref().is_some_and(|key| !key.is_empty());
            (Some(parsed), true)
        } else if explicit {
            bail!("config file not found: {}", path.display());
        } else {
            (None, false)
        };

        let env_url = env_nonempty("VLLM_TELEMETRY_URL");
        let env_key = env_nonempty("VLLM_TELEMETRY_API_KEY");
        let cli_key_present = cli.api_key.as_ref().is_some_and(|key| !key.is_empty());
        // Warn only when the file's key is the one actually used; env/CLI overrides replace it.
        if file_has_key
            && !cli_key_present
            && env_key.is_none()
            && let Some(insecure) = insecure_config_permissions(&path)
        {
            eprintln!(
                "warning: config file {} holds an api_key but is accessible by other users (mode {:o}); run chmod 600",
                path.display(),
                insecure
            );
        }
        Self::resolve(cli, file, loaded, env_url, env_key, path)
    }

    /// Pure merge of the four sources, kept separate so precedence is unit-tested.
    fn resolve(
        cli: Cli,
        file: Option<FileConfig>,
        loaded: bool,
        env_url: Option<String>,
        env_key: Option<String>,
        config_path: PathBuf,
    ) -> Result<Self> {
        let mut config = Config {
            url: DEFAULT_URL.to_string(),
            api_key: None,
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            refresh_ms: DEFAULT_REFRESH_MS,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            theme: "default".to_string(),
            model: None,
            history: DEFAULT_HISTORY,
            probe: ProbeSection::default(),
            config_path,
            config_loaded: loaded,
        };

        if let Some(file) = file {
            apply_file(&mut config, file);
        }
        if let Some(url) = env_url {
            config.url = url;
        }
        if let Some(key) = env_key {
            config.api_key = Some(ApiKey::new(key));
        }
        if let Some(url) = cli.url {
            config.url = url;
        }
        if let Some(key) = cli.api_key
            && !key.is_empty()
        {
            config.api_key = Some(key);
        }
        if let Some(host) = cli.host {
            config.host = host;
        }
        if let Some(port) = cli.port {
            config.port = port;
        }
        if let Some(refresh_ms) = cli.refresh_ms {
            config.refresh_ms = refresh_ms;
        }
        if let Some(timeout_ms) = cli.timeout_ms {
            config.timeout_ms = timeout_ms;
        }
        if let Some(theme) = cli.theme {
            config.theme = theme;
        }
        if let Some(model) = cli.model {
            config.model = Some(model);
        }
        if let Some(history) = cli.history {
            config.history = history;
        }

        config.url = config.url.trim().trim_end_matches('/').to_string();
        config.host = config.host.trim().to_string();
        config.model = config
            .model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());

        if !(config.url.starts_with("http://") || config.url.starts_with("https://")) {
            bail!("url must start with http:// or https://");
        }
        let parsed_url =
            reqwest::Url::parse(&config.url).map_err(|_| anyhow!("url is not valid"))?;
        if !matches!(parsed_url.scheme(), "http" | "https") || parsed_url.cannot_be_a_base() {
            bail!("url must start with http:// or https://");
        }
        if !parsed_url.username().is_empty() || parsed_url.password().is_some() {
            bail!(
                "url must not include credentials; use --api-key, VLLM_TELEMETRY_API_KEY or config api_key"
            );
        }
        if parsed_url.host_str().is_none() {
            bail!("url must include a host");
        }
        if parsed_url.query().is_some() || parsed_url.fragment().is_some() {
            bail!("url must not include a query string or fragment");
        }
        if config.probe.prompt.trim().is_empty() {
            bail!("probe.prompt must not be empty");
        }
        if config.host.is_empty() {
            bail!("host must not be empty");
        }
        if config.port == 0 {
            bail!("port must be between 1 and 65535");
        }
        if config.refresh_ms < 100 {
            bail!("refresh_ms must be at least 100");
        }
        if config.timeout_ms < 100 {
            bail!("timeout_ms must be at least 100");
        }
        if !(10..=10_000).contains(&config.history) {
            bail!("history must be between 10 and 10000");
        }
        if config.probe.max_tokens == 0 {
            bail!("probe.max_tokens must be at least 1");
        }
        if config.probe.auto_interval_secs == 0 {
            bail!("probe.auto_interval_secs must be at least 1");
        }
        let theme = theme::canonical(&config.theme).ok_or_else(|| {
            anyhow!(
                "unknown theme '{}' (available: {})",
                config.theme,
                theme::names()
            )
        })?;
        config.theme = theme.to_string();

        Ok(config)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FileConfig {
    url: Option<String>,
    api_key: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    refresh_ms: Option<u64>,
    timeout_ms: Option<u64>,
    theme: Option<String>,
    model: Option<String>,
    history: Option<usize>,
    probe: Option<ProbeFileSection>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProbeFileSection {
    prompt: Option<String>,
    max_tokens: Option<u32>,
    auto_interval_secs: Option<u64>,
}

fn apply_file(config: &mut Config, file: FileConfig) {
    if let Some(url) = file.url {
        config.url = url;
    }
    if let Some(key) = file.api_key.filter(|k| !k.is_empty()) {
        config.api_key = Some(ApiKey::new(key));
    }
    if let Some(host) = file.host {
        config.host = host;
    }
    if let Some(port) = file.port {
        config.port = port;
    }
    if let Some(refresh_ms) = file.refresh_ms {
        config.refresh_ms = refresh_ms;
    }
    if let Some(timeout_ms) = file.timeout_ms {
        config.timeout_ms = timeout_ms;
    }
    if let Some(theme) = file.theme {
        config.theme = theme;
    }
    if let Some(model) = file.model {
        config.model = Some(model);
    }
    if let Some(history) = file.history {
        config.history = history;
    }
    if let Some(probe) = file.probe {
        if let Some(prompt) = probe.prompt {
            config.probe.prompt = prompt;
        }
        if let Some(max_tokens) = probe.max_tokens {
            config.probe.max_tokens = max_tokens;
        }
        if let Some(auto_interval_secs) = probe.auto_interval_secs {
            config.probe.auto_interval_secs = auto_interval_secs;
        }
    }
}

/// Describes a TOML error by line/column and redacted diagnostic only: never echoes source
/// lines (which could contain a single- or multi-line api_key) or quoted values.
fn safe_toml_error(error: &toml::de::Error, text: &str) -> String {
    let message = redact_quoted(error.message());
    match error.span() {
        Some(span) => {
            let offset = span.start.min(text.len());
            let prefix = &text[..offset];
            let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
            let column = prefix
                .rsplit('\n')
                .next()
                .map(|chunk| chunk.chars().count() + 1)
                .unwrap_or(1);
            format!("line {line}, column {column}: {message}")
        }
        None => message,
    }
}

/// Replaces the contents of double-quoted spans in a diagnostic with `***`.
fn redact_quoted(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut inside = false;
    let mut escaped = false;
    for ch in message.chars() {
        if inside {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                inside = false;
                out.push_str("***\"");
            }
        } else if ch == '"' {
            inside = true;
            out.push('"');
        } else {
            out.push(ch);
        }
    }
    if inside {
        out.push_str("***");
    }
    out
}

/// Returns the file mode when a config file is group/world accessible, or `None` when private
/// or on non-Unix platforms where this check does not apply.
#[cfg(unix)]
fn insecure_config_permissions(path: &std::path::Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then_some(mode)
}

#[cfg(not(unix))]
fn insecure_config_permissions(_path: &std::path::Path) -> Option<u32> {
    None
}

fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .map(|dir| dir.join("vllm-telemetry-deck").join("config.toml"))
        .unwrap_or_else(|| PathBuf::from("vllm-telemetry-deck.toml"))
}

fn env_nonempty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_cli(args: &[&str]) -> Cli {
        Cli::parse_from(std::iter::once("vllm-telemetry-deck").chain(args.iter().copied()))
    }

    fn resolve(cli: Cli) -> Result<Config> {
        Config::resolve(
            cli,
            None,
            false,
            None,
            None,
            PathBuf::from("/tmp/none.toml"),
        )
    }

    #[test]
    fn defaults_are_usable() {
        let config = resolve(parse_cli(&[])).expect("defaults are valid");
        assert_eq!(config.url, DEFAULT_URL);
        assert_eq!(config.host, DEFAULT_HOST);
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.refresh_ms, 1_000);
        assert_eq!(config.theme, "default");
        assert_eq!(config.api_key, None);
    }

    #[test]
    fn precedence_is_cli_then_env_then_file_then_default() {
        let file = FileConfig {
            url: Some("http://file.example:9000".into()),
            refresh_ms: Some(2_000),
            port: Some(9000),
            ..FileConfig::default()
        };
        let config = Config::resolve(
            parse_cli(&["--url", "http://cli.example:7000/", "--port", "7070"]),
            Some(file),
            true,
            Some("http://env.example:8000".into()),
            Some("env-key".into()),
            PathBuf::from("/tmp/file.toml"),
        )
        .expect("valid");
        assert_eq!(config.url, "http://cli.example:7000");
        assert_eq!(config.port, 7070);
        assert_eq!(config.api_key.as_ref().map(ApiKey::expose), Some("env-key"));
        assert_eq!(config.refresh_ms, 2_000);
        assert!(config.config_loaded);

        let config = Config::resolve(
            parse_cli(&[]),
            None,
            false,
            Some("http://env.example:8000/".into()),
            None,
            PathBuf::from("/tmp/none.toml"),
        )
        .expect("valid");
        assert_eq!(config.url, "http://env.example:8000");
    }

    #[test]
    fn toml_file_parses_and_rejects_unknown_keys() {
        let file: FileConfig = toml::from_str(
            r#"
            url = "http://localhost:8000"
            refresh_ms = 500
            theme = "nord"
            host = "127.0.0.1"
            port = 8090

            [probe]
            max_tokens = 8
            "#,
        )
        .expect("valid toml");
        assert_eq!(file.refresh_ms, Some(500));
        assert_eq!(file.port, Some(8090));
        let probe = file.probe.expect("probe section");
        assert_eq!(probe.max_tokens, Some(8));
        assert_eq!(probe.prompt, None);

        let bad: Result<FileConfig, _> = toml::from_str("mystery = 1\n");
        assert!(bad.is_err());
    }

    #[test]
    fn invalid_values_are_rejected_with_a_reason() {
        assert!(resolve(parse_cli(&["--url", "localhost:8000"])).is_err());
        assert!(resolve(parse_cli(&["--theme", "solarized"])).is_err());
        assert!(resolve(parse_cli(&["--refresh-ms", "10"])).is_err());
        assert!(resolve(parse_cli(&["--history", "3"])).is_err());
        assert!(resolve(parse_cli(&["--timeout-ms", "0"])).is_err());
        assert!(resolve(parse_cli(&["--host", " "])).is_err());
        assert!(resolve(parse_cli(&["--port", "0"])).is_err());
    }

    #[test]
    fn probe_section_defaults_fill_missing_fields() {
        let section: ProbeSection = toml::from_str("max_tokens = 4\n").expect("partial probe");
        assert_eq!(section.max_tokens, 4);
        assert_eq!(section.prompt, DEFAULT_PROBE_PROMPT);
        assert_eq!(section.auto_interval_secs, DEFAULT_PROBE_INTERVAL_SECS);
    }

    #[test]
    fn explicit_missing_config_file_is_an_error() {
        let cli = parse_cli(&["--config", "/definitely/not/a/real/config.toml"]);
        assert!(Config::load(cli).is_err());
    }

    #[test]
    fn debug_output_redacts_the_api_key() {
        let config = Config::resolve(
            parse_cli(&["--api-key", "super-secret-key"]),
            None,
            false,
            None,
            None,
            PathBuf::from("/tmp/none.toml"),
        )
        .expect("valid");
        let debug = format!("{config:?}");
        assert!(!debug.contains("super-secret-key"), "{debug}");
        assert!(debug.contains("ApiKey(\"***\")"), "{debug}");
        assert_eq!(config.api_key.unwrap().to_string(), "***");

        let cli = parse_cli(&["--api-key", "super-secret-key"]);
        let debug = format!("{cli:?}");
        assert!(!debug.contains("super-secret-key"), "{debug}");
    }

    #[test]
    fn toml_parse_errors_do_not_echo_the_api_key() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "api_key = \"super-secret-key\"\nrefresh_ms = \"not-a-number\"\n",
        )
        .expect("write config");
        let cli = parse_cli(&["--config", path.to_str().unwrap()]);
        let error = Config::load(cli).expect_err("invalid config");
        let message = format!("{error:#}");
        assert!(!message.contains("super-secret-key"), "{message}");

        let multiline = dir.path().join("multiline.toml");
        fs::write(
            &multiline,
            "api_key = \"\"\"\nsuper-secret-key\n\"\"\"\nrefresh_ms = [\n",
        )
        .expect("write config");
        let error = Config::load(parse_cli(&["--config", multiline.to_str().unwrap()]))
            .expect_err("invalid multiline config");
        let message = format!("{error:#}");
        assert!(!message.contains("super-secret-key"), "{message}");
        assert!(!message.contains("refresh_ms ="), "{message}");

        let error = toml::from_str::<FileConfig>("api_key = [\"super-secret-key\"]\n")
            .err()
            .expect("wrong type");
        let message = safe_toml_error(&error, "api_key = [\"super-secret-key\"]\n");
        assert!(!message.contains("super-secret-key"), "{message}");
        assert!(message.contains("line 1"), "{message}");
    }

    #[test]
    fn urls_with_credentials_and_empty_prompts_are_rejected() {
        let error = resolve(parse_cli(&["--url", "http://user:pass@localhost:8000"]))
            .expect_err("credentials in URL");
        let message = format!("{error:#}");
        assert!(!message.contains("pass"), "{message}");

        for url in [
            "http://localhost:8000?api_key=secret-query-token",
            "https://localhost:8000/#secret-fragment-token",
        ] {
            let error = resolve(parse_cli(&["--url", url])).expect_err("query or fragment in URL");
            let message = format!("{error:#}");
            assert!(message.contains("query string or fragment"), "{message}");
            assert!(!message.contains("secret-"), "{message}");
        }
        let error = resolve(parse_cli(&[
            "--url",
            "ftp://localhost:8000?token=secret-scheme-token",
        ]))
        .expect_err("non-http scheme");
        let message = format!("{error:#}");
        assert!(message.contains("start with http://"), "{message}");
        assert!(!message.contains("secret-scheme-token"), "{message}");

        let file = FileConfig {
            probe: Some(ProbeFileSection {
                prompt: Some("   ".into()),
                ..ProbeFileSection::default()
            }),
            ..FileConfig::default()
        };
        let error = Config::resolve(
            parse_cli(&[]),
            Some(file),
            true,
            None,
            None,
            PathBuf::from("/tmp/file.toml"),
        )
        .expect_err("empty prompt");
        assert!(format!("{error:#}").contains("probe.prompt"));
    }

    #[cfg(unix)]
    #[test]
    fn group_or_world_readable_config_modes_are_flagged() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        fs::write(&path, "url = \"http://localhost:8000\"\n").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(insecure_config_permissions(&path), Some(0o644));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
        assert_eq!(insecure_config_permissions(&path), None);
    }
}

//! vllm-telemetry-deck: a lightweight web dashboard for OpenAI-compatible inference servers, tuned for vLLM.
//!
//! The binary wires the pieces together:
//! - [`config`] resolves command line, environment, and TOML settings;
//! - [`poller`] scrapes `/metrics`, `/health`, `/version`, and `/v1/models` on a timer;
//! - [`probe`] optionally sends one streaming Chat Completions request to measure TTFT and rate;
//! - [`app`] and [`view`] keep state and turn it into the JSON the browser consumes;
//! - [`web`] serves the embedded single-page UI and a small JSON/SSE API.

mod api;
mod app;
mod config;
mod export;
mod format;
mod metrics;
mod poller;
mod probe;
mod prometheus;
mod stats;
mod stream;
mod theme;
mod view;
mod web;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, channel, unbounded_channel};
use tokio::sync::watch;

use crate::api::Api;
use crate::app::new_app_now;
use crate::config::{Cli, Config};
use crate::format::now_ms;
use crate::poller::AppEvent;
use crate::view::state_json;
use crate::web::WebState;

/// How often the monitor loop wakes to expire messages and check auto-probe.
const TICK: Duration = Duration::from_millis(250);
/// Longest gap between published state frames when nothing else happens.
const IDLE_PUBLISH: Duration = Duration::from_secs(1);
/// Repeat the same probe failure in stderr at most this often.
const PROBE_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(60);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = Config::load(cli)?;
    let api = Api::new(&config)?;
    let app = new_app_now(config.clone());

    let (event_tx, event_rx) = unbounded_channel();
    let (poll_tx, poll_rx) = channel(8);
    let initial = state_json(&app, now_ms()).context("serializing initial dashboard state")?;
    let (state_tx, _) = watch::channel(Arc::new(initial));

    let state = WebState {
        app: Arc::new(Mutex::new(app)),
        state_tx,
        poll_tx,
        event_tx: event_tx.clone(),
        api: api.clone(),
        sse_connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };

    let monitor = tokio::spawn(run_monitor(state.clone(), event_rx));
    let poller = tokio::spawn(poller::run(api, config.clone(), event_tx, poll_rx));

    let router = web::router(state);
    let listener = TcpListener::bind((config.host.as_str(), config.port))
        .await
        .with_context(|| {
            format!(
                "binding {}",
                crate::view::format_host_port(&config.host, config.port)
            )
        })?;
    let listen_addr = listener.local_addr().context("reading listen address")?;

    eprintln!("vllm-telemetry-deck {}", env!("CARGO_PKG_VERSION"));
    eprintln!("  dashboard: http://{listen_addr}/");
    eprintln!("  server:    {}", config.url);
    eprintln!(
        "  config:    {} ({})",
        config.config_path.display(),
        if config.config_loaded {
            "loaded"
        } else {
            "not found, using defaults"
        }
    );
    eprintln!(
        "  api key:   {}",
        if config.api_key.is_some() {
            "set (never sent to the browser)"
        } else {
            "not set"
        }
    );
    if !config.host.starts_with("127.") && config.host != "localhost" && config.host != "::1" {
        eprintln!(
            "  warning:   the dashboard has no login; only bind a wider host on a trusted network"
        );
    }

    // SSE connections never finish on their own, so stop the server when the signal arrives
    // instead of waiting for every open stream to close.
    tokio::select! {
        result = axum::serve(listener, router) => {
            result.context("serving dashboard")?;
        }
        _ = shutdown_signal() => {
            eprintln!("shutting down");
        }
    }

    monitor.abort();
    poller.abort();
    Ok(())
}

/// Applies poll results and probe results to [`App`] and publishes state frames to SSE clients.
async fn run_monitor(state: WebState, mut events: UnboundedReceiver<AppEvent>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_publish = Instant::now();
    let mut last_probe_failure: Option<(String, Instant)> = None;

    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                {
                    let mut app = lock(&state.app);
                    let now = now_ms();
                    match event {
                        AppEvent::Scrape(result) => app.apply_scrape(*result, now),
                        AppEvent::ProbeDone(result) => {
                            if !result.ok {
                                let detail = result.error.clone().unwrap_or_else(|| "unknown error".to_string());
                                let due = last_probe_failure.as_ref().is_none_or(|(previous, at)| {
                                    *previous != detail || at.elapsed() >= PROBE_FAILURE_LOG_INTERVAL
                                });
                                if due {
                                    let status = result.status.map(|code| format!(" (HTTP {code})")).unwrap_or_default();
                                    eprintln!("probe failed{status}: {detail}");
                                    last_probe_failure = Some((detail, Instant::now()));
                                }
                            } else {
                                last_probe_failure = None;
                            }
                            app.on_probe_done(*result, now);
                        }
                    }
                }
                publish(&state);
                last_publish = Instant::now();
            }
            _ = tick.tick() => {
                let now = now_ms();
                let mut changed = false;
                let mut launch = None;
                {
                    let mut app = lock(&state.app);
                    changed |= app.prune_message(now);
                    if let Some(model) = app.maybe_auto_probe(now) {
                        launch = Some((app.cfg.clone(), model));
                        changed = true;
                    }
                }
                if let Some((cfg, model)) = launch {
                    launch_probe(&state, cfg, model);
                }
                if changed || last_publish.elapsed() >= IDLE_PUBLISH {
                    publish(&state);
                    last_publish = Instant::now();
                }
            }
        }
    }
}

/// Serializes the latest state and hands it to every SSE subscriber.
fn publish(state: &WebState) {
    let result = {
        let app = lock(&state.app);
        state_json(&app, now_ms())
    };
    match result {
        Ok(json) => {
            state.state_tx.send_replace(Arc::new(json));
        }
        Err(error) => eprintln!("error: could not serialize dashboard state: {error}"),
    }
}

/// Starts one streaming probe in the background; its result comes back as an [`AppEvent`].
fn launch_probe(state: &WebState, cfg: Config, model: String) {
    let api = state.api.clone();
    let tx: UnboundedSender<AppEvent> = state.event_tx.clone();
    tokio::spawn(async move {
        let result = probe::run(&api, &cfg, &model).await;
        let _ = tx.send(AppEvent::ProbeDone(Box::new(result)));
    });
}

/// Resolves on Ctrl-C (or SIGTERM on Unix). Open SSE streams are closed after a short grace period.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

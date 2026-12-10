use anyhow::Result;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{error, info, warn};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use beamxng::{bind_listener, build_app_state_inner, config::Config, proxy::AppState, serve};

fn main() -> Result<()> {
    init_tracing();
    print_banner();

    let config = Config::from_env();

    let mut rt_builder = tokio::runtime::Builder::new_multi_thread();
    rt_builder.enable_all().max_blocking_threads(16);
    if let Some(threads) = config.worker_threads {
        rt_builder.worker_threads(threads);
    }
    let runtime = rt_builder.build()?;
    runtime.block_on(async_main(config))
}

fn init_tracing() {
    let default_targets = "beamxng=info";
    let raw = std::env::var("RUST_LOG").unwrap_or_else(|_| default_targets.to_string());
    let targets = raw
        .parse::<Targets>()
        .unwrap_or_else(|_| default_targets.parse().expect("valid default Targets"));

    tracing_subscriber::registry()
        .with(targets)
        .with(tracing_subscriber::fmt::layer())
        .init();
}

async fn async_main(config: Config) -> Result<()> {
    info!("🛸 BeamXNG v{} starting...", env!("CARGO_PKG_VERSION"));
    info!(
        addr = %config.bind_address(),
        strategy = ?config.strategy,
        max_retries = config.max_retries,
        cache_ttl_secs = config.cache_ttl.as_secs(),
        discover_public = config.discover_public,
        custom_instances = config.custom_instances.len(),
        "Configuration loaded"
    );

    // Promote process-lifetime state to &'static for true 0-atomic-refcount per-request dispatch.
    let inner = build_app_state_inner(config.clone())?;
    let state = AppState::from_static(Box::leak(Box::new(inner)));

    // Bind TCP socket BEFORE spawning background tasks so port conflicts fail immediately.
    let bind_addr = config.bind_address();
    let listener = bind_listener(&bind_addr).await?;
    let local_addr = listener.local_addr()?;

    if config.discover_public {
        info!(
            "Fetching initial instance list from {}...",
            config.searx_space_url
        );
        match state.manager.fetch_instances().await {
            Ok(_) => {
                let (healthy, total) = state.manager.instance_count();
                info!(
                    "✅ Discovered {} instances ({} initially healthy)",
                    total, healthy
                );
            }
            Err(e) => {
                error!("❌ Failed to fetch instances: {}", e);
                error!("Will retry rapidly in background...");
            }
        }
    } else {
        let (healthy, total) = state.manager.instance_count();
        if total == 0 {
            warn!(
                "⚠️  No valid custom instances configured and public discovery is disabled; \
                 /search will return 503 until valid BEAMXNG_INSTANCES are supplied."
            );
        } else {
            info!(
                "✅ Loaded {} configured instances ({} healthy)",
                total, healthy
            );
        }
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    if config.discover_public {
        let state_bg = state.clone();
        let refresh_interval = config.instance_refresh_interval;
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            // If startup discovery failed (0 instances), retry rapidly with exponential backoff
            // (5s -> 10s -> 20s -> 40s -> 60s) instead of waiting the full 5-minute interval.
            let mut backoff_secs = 5u64;
            while state_bg.manager.instance_count().1 == 0 {
                let wait = Duration::from_secs(backoff_secs).min(refresh_interval);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {
                        info!("Retrying initial instance discovery...");
                        match state_bg.manager.fetch_instances().await {
                            Ok(n) if n > 0 => break,
                            Ok(_) => warn!("Discovery returned 0 usable instances; retrying..."),
                            Err(e) => error!("Discovery retry failed: {}", e),
                        }
                        backoff_secs = (backoff_secs * 2).min(60);
                    }
                    _ = wait_shutdown(&mut rx) => return,
                }
            }

            let Some(first_tick) = Instant::now().checked_add(refresh_interval) else {
                return;
            };
            let mut interval = tokio::time::interval_at(first_tick, refresh_interval);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        info!("Refreshing instance list...");
                        if let Err(e) = state_bg.manager.fetch_instances().await {
                            error!("Failed to refresh instances: {}", e);
                        }
                    }
                    _ = wait_shutdown(&mut rx) => break,
                }
            }
        });
    }

    {
        let state_bg = state.clone();
        let health_interval = config.health_check_interval;
        let health_timeout = config.health_check_timeout;
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(health_interval);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        state_bg.cache.purge_expired();
                        state_bg.manager.health_check(health_timeout).await;
                    }
                    _ = wait_shutdown(&mut rx) => break,
                }
            }
        });
    }

    info!("🚀 BeamXNG listening on http://{}", local_addr);
    info!("📡 Ready to beam your searches across the SearXNG universe!");
    info!("");
    info!("Endpoints:");
    info!(
        "  • Search:    http://{}/search?q=your+query&format=json",
        local_addr
    );
    info!("  • Health:    http://{}/health", local_addr);
    info!("  • Instances: http://{}/instances", local_addr);
    info!("  • Metrics:   http://{}/metrics", local_addr);
    info!("");

    tokio::spawn(shutdown_signal(shutdown_tx));
    serve(listener, state, shutdown_rx).await?;

    info!("BeamXNG shut down cleanly.");
    Ok(())
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&v| v).await;
}

async fn shutdown_signal(shutdown_tx: watch::Sender<bool>) {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            error!("Failed to listen for Ctrl+C: {}", e);
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                error!("Failed to listen for SIGTERM: {}", e);
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("Received Ctrl+C, initiating graceful shutdown..."),
        _ = terminate => info!("Received SIGTERM, initiating graceful shutdown..."),
    }

    let _ = shutdown_tx.send(true);
}

fn print_banner() {
    let banner = r#"
    ╔══════════════════════════════════════════════╗
    ║                                              ║
    ║         🛸  B E A M X N G  🛸                ║
    ║                                              ║
    ║   Ultra-lightweight SearXNG Gateway          ║
    ║   Beam your LLM searches across the universe ║
    ║                                              ║
    ╚══════════════════════════════════════════════╝
    "#;
    println!("{}", banner);
}

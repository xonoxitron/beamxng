mod config;
mod instance;
mod proxy;

use anyhow::Result;
use axum::{routing::get, Router};
use std::sync::Arc;
use tower_http::cors::CorsLayer;
use tracing::{error, info};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use config::Config;
use instance::InstanceManager;
use proxy::AppState;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "beamxng=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    print_banner();

    let config = Config::from_env();
    info!("🛸 BeamXNG starting...");
    info!("Configuration: {:?}", config);

    let manager = Arc::new(InstanceManager::new());

    info!("Fetching initial instance list from searx.space...");
    match manager.fetch_instances().await {
        Ok(_) => {
            let (healthy, total) = manager.instance_count().await;
            info!(
                "✅ Discovered {} instances ({} initially healthy)",
                total, healthy
            );
        }
        Err(e) => {
            error!("❌ Failed to fetch instances: {}", e);
            error!("Will retry in background...");
        }
    }

    let manager_clone = manager.clone();
    let refresh_interval = config.instance_refresh_interval;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(refresh_interval);
        loop {
            interval.tick().await;
            info!("Refreshing instance list...");
            if let Err(e) = manager_clone.fetch_instances().await {
                error!("Failed to refresh instances: {}", e);
            }
        }
    });

    let manager_clone = manager.clone();
    let health_interval = config.health_check_interval;
    let health_timeout = config.health_check_timeout;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(health_interval);
        loop {
            interval.tick().await;
            manager_clone.health_check(health_timeout).await;
        }
    });

    let client = reqwest::Client::builder()
        .timeout(config.request_timeout)
        .build()?;

    let state = AppState {
        manager: manager.clone(),
        config: config.clone(),
        client,
    };

    let app = Router::new()
        .route("/search", get(proxy::search_handler))
        .route("/health", get(proxy::health_handler))
        .route("/instances", get(proxy::instances_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = config.bind_address();
    info!("🚀 BeamXNG listening on http://{}", addr);
    info!("📡 Ready to beam your searches across the SearXNG universe!");
    info!("");
    info!("Endpoints:");
    info!(
        "  • Search:    http://{}/search?q=your+query&format=json",
        addr
    );
    info!("  • Health:    http://{}/health", addr);
    info!("  • Instances: http://{}/instances", addr);
    info!("");

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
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

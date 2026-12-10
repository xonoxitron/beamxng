pub mod cache;
pub mod config;
pub mod dns;
pub mod instance;
pub mod proxy;

use anyhow::Result;
use http::HeaderValue;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

use cache::ResponseCache;
use config::Config;
use dns::CachingDnsResolver;
use instance::{extract_custom_hosts, InstanceManager};
use proxy::{handle_request, AppState, AppStateInner};

/// Builds a single shared, tuned HTTP client used for discovery, health probes, and search
/// proxying:
/// - No redirects (`Policy::none()`) to prevent SSRF via malicious 3xx `Location` headers.
/// - Zero-dep caching DNS resolver with SSRF IP filtering for public discovered hosts.
/// - Larger HTTP/2 stream/connection windows (512 KiB / 2 MiB) avoiding extra WAN RTTs.
/// - No redundant global `.timeout()` (every call site sets its own explicit timeout).
pub fn build_http_client(config: &Config) -> Result<reqwest::Client> {
    let mut custom_hosts = extract_custom_hosts(&config.custom_instances);
    if config.searx_space_url != config::DEFAULT_SEARX_SPACE_URL {
        if let Ok(parsed) = url::Url::parse(&config.searx_space_url) {
            if let Some(host) = parsed.host_str() {
                custom_hosts.insert(
                    host.trim_matches(|c| c == '[' || c == ']')
                        .trim_end_matches('.')
                        .to_ascii_lowercase(),
                );
            }
        }
    }
    let resolver = Arc::new(CachingDnsResolver::new(custom_hosts));

    let mut builder = reqwest::Client::builder()
        .connect_timeout(config.connect_timeout)
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(30))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .http2_adaptive_window(true)
        .http2_initial_stream_window_size(512 * 1024)
        .http2_initial_connection_window_size(2 * 1024 * 1024)
        .http2_keep_alive_interval(Duration::from_secs(20))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(resolver)
        .user_agent(&config.user_agent);

    if !has_proxy_env() {
        builder = builder.no_proxy();
    }

    Ok(builder.build()?)
}

fn has_proxy_env() -> bool {
    const KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    KEYS.iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

pub fn build_app_state_inner(config: Config) -> Result<AppStateInner> {
    let client = build_http_client(&config)?;
    let manager = InstanceManager::new(&config, client.clone());
    let cache = Arc::new(ResponseCache::new(config.cache_ttl, config.cache_max_bytes));
    let cors_origin = config.cors_origin.as_deref().and_then(|s| {
        if s == "*" {
            Some(HeaderValue::from_static("*"))
        } else {
            match HeaderValue::from_str(s) {
                Ok(val) => Some(val),
                Err(_) => {
                    warn!(value = %s, "Invalid BEAMXNG_CORS_ORIGIN header value; disabling CORS");
                    None
                }
            }
        }
    });

    Ok(AppStateInner {
        manager,
        cache,
        config,
        client,
        cors_origin,
    })
}

pub fn build_app_state(config: Config) -> Result<AppState> {
    Ok(AppState::from_shared(build_app_state_inner(config)?))
}

/// Binds a `TcpListener` across all resolved addresses (falling back cleanly if e.g. IPv6 `::1`
/// is unavailable on `localhost`), with Unix-only `SO_REUSEADDR` (preventing Windows port
/// hijacking) and a 4096-connection listen backlog.
pub async fn bind_listener(addr_str: &str) -> Result<TcpListener> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host(addr_str).await?.collect();
    if addrs.is_empty() {
        return Err(anyhow::anyhow!(
            "Could not resolve listen address: {}",
            addr_str
        ));
    }

    let mut last_err = None;
    for addr in addrs {
        match bind_single_addr(addr) {
            Ok(listener) => return Ok(listener),
            Err(e) => last_err = Some(e),
        }
    }

    Err(last_err.unwrap().into())
}

fn bind_single_addr(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = match addr {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(4096)
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&v| v).await;
}

/// High-throughput raw Hyper 1.x HTTP/1.1 accept loop with `TCP_NODELAY`, `pipeline_flush`,
/// Slowloris `header_read_timeout`, `EMFILE` backoff, zero-retention connection tasks, and
/// graceful drain on shutdown signal.
pub async fn serve(
    listener: TcpListener,
    state: AppState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let (drain_tx, mut drain_rx) = mpsc::channel::<()>(1);

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                let (stream, _peer) = match accept_res {
                    Ok(pair) => pair,
                    Err(e) => {
                        match e.kind() {
                            io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::BrokenPipe => {
                                debug!("Transient TCP accept error: {}", e);
                            }
                            _ => {
                                warn!("TCP accept error (backing off 50ms): {}", e);
                                tokio::select! {
                                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                                    _ = wait_shutdown(&mut shutdown_rx) => break,
                                }
                            }
                        }
                        continue;
                    }
                };
                if let Err(e) = stream.set_nodelay(true) {
                    debug!("Failed to set TCP_NODELAY: {}", e);
                }

                let state_conn = state.clone();
                let mut conn_shutdown = shutdown_rx.clone();
                let _drain_guard = drain_tx.clone();
                tokio::spawn(async move {
                    let _guard = _drain_guard;
                    let io = TokioIo::new(stream);
                    let service = service_fn(move |req| {
                        // With `AppStateRef::Static` in production, `clone()` is a plain pointer copy (0 atomics!).
                        let state_req = state_conn.clone();
                        async move {
                            Ok::<_, Infallible>(handle_request(&state_req, req).await)
                        }
                    });

                    let mut builder = http1::Builder::new();
                    builder
                        .keep_alive(true)
                        .pipeline_flush(true)
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(10));

                    let conn = builder.serve_connection(io, service);
                    tokio::pin!(conn);

                    tokio::select! {
                        res = conn.as_mut() => {
                            if let Err(e) = res {
                                debug!("HTTP connection closed with error: {}", e);
                            }
                        }
                        _ = wait_shutdown(&mut conn_shutdown) => {
                            conn.as_mut().graceful_shutdown();
                            let _ = tokio::time::timeout(Duration::from_secs(5), conn).await;
                        }
                    }
                });
            }
            _ = wait_shutdown(&mut shutdown_rx) => {
                break;
            }
        }
    }

    // Drop the listener's sender; `drain_rx.recv()` resolves as soon as every spawned connection
    // task drops its clone of `drain_tx` (bounded by a 5-second graceful drain cap).
    drop(drain_tx);
    let _ = tokio::time::timeout(Duration::from_secs(5), drain_rx.recv()).await;

    Ok(())
}

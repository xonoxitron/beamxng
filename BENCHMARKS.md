# 🚀 BeamXNG Performance Benchmarks

## Executive Summary (v0.2.0 vs v0.1.0 Baseline)

All numbers below were measured on the **same machine** (Linux x86_64, 12 cores, 62 GiB RAM, `rustc 1.96.0`) using stripped LTO release binaries (`target/release/beamxng`).

| Metric | v0.1.0 Baseline | v0.2.0 Final | Improvement |
|--------|-----------------|--------------|-------------|
| **Binary size (stripped, fat LTO)** | 3.7 MiB (`3,841,000` B) | **3.6 MiB (`3,785,544` B)** | **-55 KB smaller** *(with HTTP/2, gzip, cache, singleflight, hedging, DNS cache & `/metrics`)* |
| **Cold startup (custom instances)** | N/A | **~15 ms** | Instant local/private startup |
| **Cold startup (public `searx.space`)** | ~379 ms | **~350–420 ms** | Includes live HTTPS discovery |
| **Idle RSS (custom / public)** | 7.0 MB (public) | **5.3 MB** / **7.9 MB** | Lean single-client footprint |
| **Load RSS** | 17.1 MB *(after 80k reqs)* | **15.5 MB** *(after 730k reqs @ 300c)* | Lower RSS at **9× more requests** |
| **`/health` (`ab -n 10000 -c 50`, no KA)** | 8,355 req/s (p99: 9 ms) | **9,631 req/s (p99: 6 ms)** | **+15% RPS, -33% p99** |
| **`/health` (`ab -k -n 50000 -c 100`, 1 client)** | 50,815 req/s (p99: 4 ms) | **65,975 req/s (p99: 2 ms)** | **+30% RPS, p99 halved** |
| **`/health` (6× `ab -k`, 300k reqs, 300c)** | — | **184,059 req/s** *(0 failures)* | Multi-core zero-alloc inline body |
| **`/instances` (`ab -k -n 20000 -c 100`, 1 client)** | 34,732 req/s (p99: 10 ms) | **61,087 req/s (p99: 3 ms)** | **+76% RPS, p99 cut 3.3×** |
| **`/instances` (6× `ab -k`, 180k reqs, 300c)** | — | **189,054 req/s** *(0 failures)* | Lock-free RCU-cached `Bytes` |
| **`/search` cache HIT (1 client, multi-param)** | N/A *(no cache)* | **66,154 req/s (p99: 3 ms)** | **0 failures**, stack canonicalizer |
| **`/search` cache HIT (6× `ab -k`, 300k reqs)** | N/A *(no cache)* | **164,383 req/s** *(0 failures)* | 64-shard RwLock + fast seeded hash |
| **Health check sweep (~75 instances)** | 150–250+ s *(sequential)* | **~2–5 s** *(16 concurrent)* | **~50× faster** + passive skip |
| **`/search` uncached latency** | 200–600 ms typical | **200–600 ms typical** | Dominated by upstream SearXNG RTT |

---

## Methodology

- **Test Environment:** Linux x86_64, 12 logical CPU cores, 62 GiB RAM, `rustc 1.96.0`, `cargo build --release` (`opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"`).
- **Why multi-process `ab -k`:** Apache Bench (`ab`) is single-threaded and saturates one CPU core around ~50–66k req/s. Running 6 parallel `ab -k -c 50` workers (300 concurrent keep-alive connections) measures BeamXNG's multi-core scaling cleanly.
- **Startup behavior:** When `BEAMXNG_DISCOVER_PUBLIC=true` (the default), BeamXNG binds the listening socket immediately and performs its initial `searx.space` fetch (10s timeout) before entering the accept loop, so the very first `/search` sees a populated pool; if that initial fetch fails, BeamXNG still starts serving and retries rapidly in the background (5s → 10s → 20s → 40s → 60s backoff). When `BEAMXNG_INSTANCES` is configured without public discovery, startup completes in ~15 ms with zero outbound discovery calls.
- **Why no universal uncached `/search` RPS number:** Uncached `/search` latency is dominated by the selected public SearXNG instance's network RTT and upstream search engines (typically 200–600 ms). BeamXNG's own proxy overhead is < 2 ms; run `benchmarks/quick-bench.sh` or `benchmarks/full-bench.sh` against your own network or private instance pool to measure end-to-end search latency.

---

## What Changed Under the Hood in v0.2.0

1. **Raw Hyper 1.x HTTP/1.1 Server (`src/lib.rs`, `src/proxy.rs`)**:
   - Eliminated Axum `UnsyncBoxBody` / `RouteFuture` heap boxing, per-request `HeaderMap` cloning, and `tower-http`'s 3–4 heap allocations per request in `CorsLayer::permissive()`.
   - Custom `RespBody` (`Empty | Inline([u8; 104]) | Bytes`) gives **zero heap allocations** on `/health`, `HEAD`, `OPTIONS`, and static error responses.
   - Production `AppState::Static(&'static AppStateInner)` eliminates cross-core `Arc` refcount bouncing completely (**0 atomic refcount ops per HTTP request**).
   - `TcpSocket` configured with `listen(4096)` backlog, `TCP_NODELAY`, `pipeline_flush(true)`, and 10s header/POST body Slowloris timeouts.
2. **Lock-Free Instance Pool & Peak-EWMA Routing (`src/instance.rs`)**:
   - Replaced global `tokio::sync::RwLock<Vec<Instance>>` (and per-request `Vec<Instance>` cloning + write-lock `RoundRobin` counter) with wait-free `ArcSwap<InstancePool>` and `Arc<InstanceEntry>` reused across refreshes.
   - Cache-line-separated hot selection atomics (`state` bit-packing `in_flight` + `healthy` + `json_verified`, `ewma_latency_us`, `circuit_open_until_ms`) eliminate cross-core false sharing.
   - Version-split RCU snapshots (`health_version` vs `instances_version`) ensure 1 ms EWMA changes never invalidate `/health`.
   - Per-thread striped `GatewayMetrics` (16 cache-padded shards) eliminate hot-path MESI bouncing.
3. **64-Shard Globally-Bounded Response Cache & Singleflight (`src/cache.rs`)**:
   - Separate cache-padded `RwLock` (parallel reads) and `Mutex` (lazy `watch::channel` singleflight) with a fast per-process seeded hash.
   - Detached leader tasks prevent client-disconnect thundering herds; global byte budget avoids per-shard fragmentation for large 100–512 KiB SearXNG JSON pages.
4. **Tuned Shared HTTP Client & Caching DNS Resolver (`src/lib.rs`, `src/dns.rs`)**:
   - Shared `reqwest::Client` across health probes and searches warms TCP/TLS/HTTP/2 connections.
   - HTTP/2 multiplexing + `gzip` decompression + enlarged HTTP/2 windows (512 KiB stream / 2 MiB connection) avoid extra WAN RTT stalls on large search JSON payloads.
   - Zero-dep 5-minute caching DNS resolver eliminates blocking `getaddrinfo` calls and enforces SSRF IP filtering for public hosts.

---

## Reproducing These Benchmarks

```bash
# Quick check (~20 seconds)
./benchmarks/quick-bench.sh

# Comprehensive report saved to benchmarks/benchmark-results/
./benchmarks/full-bench.sh
```

Override the target URL via `BEAMXNG_URL=http://127.0.0.1:8080`. Both scripts run on Linux and macOS and pass `Cache-Control: no-cache` when measuring uncached `/search` round-trips.

---

## Performance Tuning Notes

### System-level (Linux)

```bash
# Raise file descriptor limit for high concurrency
ulimit -n 65535

# TCP listen backlog tuning (BeamXNG requests listen(4096))
sysctl -w net.core.somaxconn=65535
sysctl -w net.ipv4.tcp_max_syn_backlog=65535
```

### Application-level

```bash
# Peak-EWMA + P2C (default) routes to fastest low-concurrency healthy instances
export BEAMXNG_STRATEGY=latency

# Tune response cache (default 60s TTL, 4 MiB global cap; 0 disables)
export BEAMXNG_CACHE_TTL_SECS=120
export BEAMXNG_CACHE_MAX_BYTES=8388608

# Optional speculative hedging for ultra-low p99 tail latency (e.g. 800ms)
export BEAMXNG_HEDGE_DELAY_MS=800

# Pin Tokio worker threads on small VPS/containers for minimal RSS
export BEAMXNG_WORKER_THREADS=2

# Cap per-attempt wait to fail over faster on slow public instances
export BEAMXNG_ATTEMPT_TIMEOUT_SECS=6
```

---

Last updated: 2026-12-10 · BeamXNG v0.2.0 · Measured on Linux x86_64 (12 cores), Rust 1.96.0

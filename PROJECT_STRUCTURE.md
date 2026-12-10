# 🛸 BeamXNG Project Structure

## Overview

BeamXNG is a lean, high-performance Rust gateway organized as a reusable library (`src/lib.rs`) plus a thin binary entry point (`src/main.rs`), backed by 44 automated unit and integration tests.

## Directory Structure

```
beamxng/
├── src/
│   ├── main.rs            # Entry point, Tokio runtime setup, background tasks, signals
│   ├── lib.rs             # Library root, tuned reqwest client, TcpSocket & raw Hyper 1.x server
│   ├── config.rs          # Environment variable parsing, validation & clamping
│   ├── dns.rs             # Zero-dep caching DNS resolver & SSRF IP filter
│   ├── instance.rs        # Lock-free ArcSwap instance pool, Peak-EWMA/P2C, circuit breaker & health checks
│   ├── cache.rs           # 64-shard globally-bounded TTL cache & lazy singleflight coalescing
│   └── proxy.rs           # Zero-alloc HTTP router, query canonicalizer, failover, hedging & /metrics
├── tests/
│   └── integration.rs     # End-to-end integration tests against real local mock HTTP servers
├── benchmarks/
│   ├── quick-bench.sh     # Portable Linux/macOS quick benchmark
│   ├── full-bench.sh      # Comprehensive benchmark report generator
│   └── README.md          # Benchmark usage guide
├── .github/
│   ├── workflows/ci.yml   # Format, strict Clippy, cross-OS release build & tests
│   └── workflows/release.yml # Tag/version check, multi-target archives & SHA256SUMS
├── Cargo.toml             # Dependencies & release optimization profile (Cargo.lock untracked)
├── Dockerfile             # Multi-stage Debian slim container with HEALTHCHECK
├── .dockerignore          # Minimal Docker build context
├── docker-compose.yml     # Ready-to-run Compose stack
├── beamxng.service        # Hardened systemd unit (DynamicUser=true)
├── install.sh             # User / system-wide binary installer
├── .env.example           # Documented environment variable reference
└── *.md                   # Documentation (README, BENCHMARKS, BUILD, EXAMPLES, QUICKSTART, etc.)
```

## Module Architecture

```
                         ┌────────────────────────────┐
                         │          main.rs           │
                         │ Tokio runtime, discovery & │
                         │ health loops, SIGINT/TERM  │
                         └─────────────┬──────────────┘
                                       │
                         ┌─────────────▼──────────────┐
                         │           lib.rs           │
                         │  TcpSocket(4096) + Hyper   │
                         │  1.x serve loop & HTTP     │
                         │  client builder            │
                         └─────────────┬──────────────┘
                                       │
         ┌─────────────────────────────┼─────────────────────────────┐
         ▼                             ▼                             ▼
┌─────────────────┐          ┌──────────────────┐          ┌──────────────────┐
│    config.rs    │          │     proxy.rs     │          │      dns.rs      │
│ 18 BEAMXNG_*    │          │ /search GET/POST │          │ 5-min DNS cache  │
│ env vars,       │          │ /health /metrics │          │ + SSRF global IP │
│ safe clamping   │          │ /instances, CORS │          │ enforcement      │
└─────────────────┘          └────┬────────┬────┘          └──────────────────┘
                                  │        │
                   ┌──────────────▼─┐    ┌─▼──────────────┐
                   │    cache.rs    │    │  instance.rs   │
                   │ 64-shard TTL   │    │ ArcSwap pool,  │
                   │ + lazy single- │    │ Peak-EWMA+P2C, │
                   │ flight coalesce│    │ circuit breaker│
                   └────────────────┘    └────────────────┘
```

## Key Design Patterns

### Zero-Atomic & Zero-Allocation Hot Paths
- **State sharing:** Production `main()` promotes `AppStateInner` to `AppState::Static(&'static AppStateInner)` (0 atomic refcount ops per request); tests use `AppState::Shared(Arc<AppStateInner>)`.
- **Response body (`RespBody`):** Custom `hyper::body::Body` enum (`Empty | Inline([u8; 104]) | Bytes`) eliminates heap allocations on `/health`, `HEAD`, `OPTIONS`, and static error responses.
- **Lock-free instance pool:** `ArcSwap<InstancePool>` stores `Box<[Arc<InstanceEntry>]>`, reusing surviving `Arc<InstanceEntry>` instances across 5-minute discovery refreshes so in-flight counts, latencies, and circuit breakers are never lost or torn.
- **Cache-line isolation:** Hot selection atomics (`HotState`), cold telemetry (`ColdStats`), `GatewayMetrics` (16 per-thread shards), and `ResponseCache` (64 shards) are `#[repr(align(64))]` padded to prevent cross-core false sharing.
- **Version-split RCU caches:** `InstancePool` separates `health_version` (bumped only on health flips) from `instances_version` (bumped on health flip or displayed ms change), updated via `ArcSwapOption::rcu` so older versions can never overwrite newer ones.

### Data Flow (`GET`/`POST /search`)

```
Client Request
     │
     ▼
Hyper 1.x → handle_request()
     │
     ├─► Fast canonicalization (0-alloc stack array / fast path)
     │
     ├─► 64-shard ResponseCache lookup ──(HIT)──► Zero-copy Bytes response
     │
     ├─► Lazy Singleflight coalescing ──(Follower)──► Shared Bytes response
     │
     └─► Detached Leader → execute_search_with_failover()
             │
             ├─► Lock-free select_from_pool() + ExcludedSet bitmask
             ├─► Optional speculative hedge (BEAMXNG_HEDGE_DELAY_MS)
             ├─► Shared HTTP/2+gzip reqwest::Client (Policy::none, CachingDnsResolver)
             ├─► Streaming read_body_capped() + strict JSON validation
             └─► Lock-free EWMA / circuit-breaker update → cache insert → Response
```

## Code & Dependency Summary

- **Language:** Rust (edition 2021)
- **Direct runtime dependencies:** 15 (`tokio`, `hyper`, `hyper-util`, `http`, `http-body-util`, `reqwest`, `url`, `serde`, `serde_json`, `tracing`, `tracing-subscriber`, `anyhow`, `arc-swap`, `bytes`, `itoa`; `Cargo.lock` intentionally untracked per `.gitignore`)
- **Dev dependencies:** 1 (`futures-core` for chunked streaming integration tests)
- **Release binary size:** ~3.6 MiB (`3,785,544` bytes, stripped, fat LTO)
- **Automated tests:** 32 unit tests + 12 end-to-end integration tests (`cargo test --release`)

# Changelog

All notable changes to BeamXNG will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-10

### Added
- **Raw Hyper 1.x HTTP/1.1 server** with custom zero-allocation `RespBody`, `TCP_NODELAY`, `pipeline_flush`, `listen(4096)` backlog, Slowloris header/body timeouts, and graceful `SIGINT`/`SIGTERM` connection draining.
- **Lock-free `InstanceManager`** backed by `ArcSwap<InstancePool>`, cache-line-separated `Arc<InstanceEntry>` atomics reused across refreshes, and version-split RCU snapshots for `/health` and `/instances`.
- **Peak-EWMA + Power-of-Two-Choices (P2C)** latency-based load balancing with RAII `in_flight` tracking and per-request bitmask exclusion sets so retries never hit the same broken instance twice.
- **64-shard globally-bounded TTL response cache & singleflight request coalescing** (`BEAMXNG_CACHE_TTL_SECS`, `BEAMXNG_CACHE_MAX_BYTES`), supporting detached leader tasks, periodic expired-entry purging, `Cache-Control: no-cache`/`no-store`/`max-age=0` & `Pragma: no-cache` bypass, and `X-BeamXNG-Cache` / `X-BeamXNG-Instance` response headers.
- **Optional speculative request hedging** (`BEAMXNG_HEDGE_DELAY_MS`) respecting `BEAMXNG_MAX_RETRIES` and penalizing stalled primary EWMA latency.
- **Full SearXNG API compatibility**: `GET`, `HEAD`, and `POST` `/search` (form-urlencoded + query merge), verbatim forwarding of all SearXNG query parameters, `Content-Type` preservation (`json`, `html`, `csv`, `rss`, etc.), and RFC 9110 `Allow` headers on `405`.
- **Prometheus `/metrics` endpoint** backed by 16-shard per-thread striped atomic counters (`text/plain; version=0.0.4`).
- **Custom/private instance pools (`BEAMXNG_INSTANCES`)** with hybrid discovery toggle (`BEAMXNG_DISCOVER_PUBLIC`), plus 18 total configurable `BEAMXNG_*` env vars including `BEAMXNG_CORS_ORIGIN` and `BEAMXNG_WORKER_THREADS`.
- **Zero-dependency caching DNS resolver** (`src/dns.rs`) with 5-minute TTL and SSRF IP filtering (blocking loopback, RFC1918, cloud IMDS, CGNAT, NAT64, SIIT, 6to4, ULA, and link-local addresses for public discovered hosts).
- **Library crate (`src/lib.rs`)** and comprehensive automated test suite (32 unit tests + 12 end-to-end integration tests covering failover, SSRF defense, chunked streaming caps, caching, singleflight, hedging, health checks, and graceful shutdown).

### Fixed
- **Critical**: Replaced sequential health-check loop (150–250s per cycle) with bounded-concurrency parallel probes (`BEAMXNG_HEALTH_CHECK_CONCURRENCY`) with passive skipping for recently-verified healthy instances and `MissedTickBehavior::Delay`.
- **Critical**: Eliminated duplicate startup `searx.space` fetch at `t = 0` and preserved learned latencies/health/circuit-breaker state across 5-minute discovery refreshes.
- **Critical**: Filtered out `.onion` (Tor), `.i2p`, non-HTTPS, private/loopback/IMDS, and errored instances from `searx.space` discovery; disabled upstream redirects (`Policy::none()`) to prevent SSRF exfiltration.
- **Critical**: Replaced unbounded `response.bytes().await` with streaming chunk-by-chunk `read_body_capped` (preventing chunked/gzip-bomb OOMs and enabling packet-1 fail-fast rejection of HTML bot challenges).
- **Critical**: Fixed missing `Content-Type` header on `/search` (previously defaulted to `application/octet-stream`), fixed unrecorded timeout/network failures on early `?` returns, fixed fast-failing instances polluting latency rankings, and prevented duplicate/uppercase `format` or upstream `400`/`414` responses from poisoning the pool.
- **Fixed**: IPv6 `bind_address()` formatting (`[::1]:8080`), Unix-only `SO_REUSEADDR` (preventing Windows port hijacking), multi-address `bind_listener` fallback, rapid exponential backoff when startup discovery fails, and duration clamping to prevent `Instant + Duration` overflow panics.
- **Fixed**: Updated `Dockerfile` (`rust:1-slim`, `ENV BEAMXNG_ADDR=0.0.0.0`, `HEALTHCHECK`, `.dockerignore`), hardened `beamxng.service` (`DynamicUser=true`, `LimitNOFILE=65535`), fixed `install.sh` and portable Linux/macOS benchmark scripts, and aligned release pipeline with tag/version verification + `SHA256SUMS.txt`.

### Performance
- Binary size reduced to **3.6 MiB** (`3,785,544` bytes — smaller than v0.1.0 despite HTTP/2, gzip, caching, singleflight, hedging, DNS cache, and `/metrics`).
- Multi-core throughput measured at **~184k req/s** (`/health`), **~189k req/s** (`/instances`), and **~164k req/s** (cached `/search`) with 0 failures and ~5.3–7.9 MB idle RSS.

## [0.1.1] - 2026-08-21

### Changed
- Modernized crate dependencies (`axum 0.8`, `tower-http 0.6`, `rand 0.9`, `reqwest 0.12`).
- Stopped tracking `Cargo.lock` so builds track latest compatible crate releases.
- Fixed GitHub Actions CI and multi-target release packaging workflows.

## [0.1.0] - 2026-08-19

### Added
- Initial release 🛸
- Automatic discovery of SearXNG instances from `searx.space`
- Three load balancing strategies: Round-robin, Latency-based, Random
- Health checking with automatic failover
- RESTful API endpoints: `/search`, `/health`, `/instances`
- Configuration via environment variables
- Production-ready release profile (LTO, stripped binary)
- Docker support, systemd service file, and installation script

[0.2.0]: https://github.com/xonoxitron/beamxng/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/xonoxitron/beamxng/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/xonoxitron/beamxng/releases/tag/v0.1.0

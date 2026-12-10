# 🛸 BeamXNG

**The fastest way to give your local LLM web search superpowers**

Stop running heavy SearXNG containers. BeamXNG is a single-binary, zero-external-service Rust gateway that beams your queries across SearXNG instances (public via `searx.space` or your own private/custom instances) with lock-free Peak-EWMA load balancing, sharded TTL response caching, singleflight coalescing, automatic failover, and Prometheus metrics.

Perfect for: **Ollama · LM Studio · Open WebUI · MCP Servers · Any LLM Stack**

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org)
[![CI](https://github.com/xonoxitron/beamxng/actions/workflows/ci.yml/badge.svg)](https://github.com/xonoxitron/beamxng/actions/workflows/ci.yml)
[![Release](https://github.com/xonoxitron/beamxng/releases)](https://github.com/xonoxitron/beamxng/releases)

## ✨ Features

- 🛸 **Smart lock-free routing** across public `searx.space` instances or custom/private instances (`BEAMXNG_INSTANCES`)
- ⚡ **Ultra-lightweight**: **3.6 MiB** stripped LTO binary, **~5.3 MB** idle RSS (custom) / **~7.9 MB** idle RSS (public discovery), **~15 ms** cold start (custom) — see [BENCHMARKS.md](BENCHMARKS.md)
- 🚀 **Raw Hyper 1.x performance**: **~184k req/s** `/health`, **~189k req/s** `/instances`, **~164k req/s** cached `/search` (measured multi-core, zero failures)
- 🧠 **Peak-EWMA + Power-of-Two-Choices (P2C)** load balancing (plus lock-free `roundrobin` and uniform `random`) — eliminates thundering herds against single volunteer instances
- 💾 **64-shard bounded TTL cache + singleflight request coalescing**: deduplicates concurrent identical queries into 1 upstream call, survives client disconnects, and respects `Cache-Control: no-cache` / `no-store` / `max-age=0` & `Pragma: no-cache`
- 🔄 **Smart circuit breaker & instant failover**: strict per-request instance exclusion (retries never hit the same broken server twice), HTTP `429` `Retry-After` cooldowns, automatic detection & polite backoff of `403`/HTML bot-challenge/malformed-JSON responses, and optional speculative hedging (`BEAMXNG_HEDGE_DELAY_MS`)
- 🔒 **Hardened by default**: SSRF-safe public URL validation & DNS IP filtering (blocks `.onion`, `.i2p`, loopback, RFC1918, cloud IMDS, NAT64/6to4), zero redirects (`Policy::none()`), strict streaming body size caps, and Slowloris header/body timeouts
- 🔌 **Drop-in SearXNG replacement**: supports `GET`, `HEAD`, and `POST` `/search`, forwards **all** SearXNG parameters, preserves `Content-Type` (`json`, `html`, `csv`, `rss`), and exposes `X-BeamXNG-Cache` / `X-BeamXNG-Instance` headers
- 📊 **Observability**: lock-free `/health`, sorted `/instances`, and zero-dependency Prometheus `/metrics`
- 🛡️ **Production lifecycle**: concurrent bounded health checks with passive skipping, graceful `SIGINT`/`SIGTERM` connection draining, and configurable CORS (`BEAMXNG_CORS_ORIGIN`)

## 🚀 Quick Start

### Download Binary (Recommended)

Grab the archive for your platform from the [latest release](https://github.com/xonoxitron/beamxng/releases/latest), then:

```bash
tar -xzf beamxng-x86_64-unknown-linux-gnu.tar.gz
chmod +x beamxng
./beamxng
```

Prebuilt archives (plus `SHA256SUMS.txt`) are published for Linux (`x86_64`), macOS (`x86_64`, Apple Silicon), and Windows (`x86_64`) on every tagged release.

### Build from Source

```bash
git clone https://github.com/xonoxitron/beamxng.git
cd beamxng
cargo build --release
./target/release/beamxng
```

BeamXNG starts on `http://127.0.0.1:8080` by default. See [QUICKSTART.md](QUICKSTART.md) and [BUILD.md](BUILD.md) for Docker, systemd, and cross-compilation instructions.

## 📡 Usage

### Basic Search (`GET` or `POST`)

```bash
curl "http://localhost:8080/search?q=rust+programming&format=json"

# Form-urlencoded POST (used by Open WebUI and HTML clients)
curl -X POST "http://localhost:8080/search" -d "q=rust+programming&format=json"
```

### With Any SearXNG Parameters

```bash
curl "http://localhost:8080/search?q=machine+learning&format=json&categories=science&engines=google,duckduckgo&language=en&safesearch=1"
```

### Bypass Response Cache

```bash
curl -H "Cache-Control: no-cache" "http://localhost:8080/search?q=breaking+news&format=json"
```

### Health, Instances & Prometheus Metrics

```bash
curl "http://localhost:8080/health"
curl "http://localhost:8080/instances"
curl "http://localhost:8080/metrics"
```

## 🔧 Configuration

BeamXNG works out of the box with zero configuration and can be tuned via environment variables (see [.env.example](.env.example) for a ready-to-source template):

| Variable | Default | Description |
|----------|---------|-------------|
| `BEAMXNG_ADDR` | `127.0.0.1` | Listen host/IP (`0.0.0.0` or `::1` supported) |
| `BEAMXNG_PORT` | `8080` | Listen port |
| `BEAMXNG_STRATEGY` | `latency` | Load balancer: `latency` (Peak-EWMA + P2C), `roundrobin`, `random` |
| `BEAMXNG_INSTANCES` | *(empty)* | Comma-separated custom/private SearXNG base URLs (disables public discovery unless `BEAMXNG_DISCOVER_PUBLIC=true`) |
| `BEAMXNG_DISCOVER_PUBLIC` | `true`* | Enable `searx.space` discovery (`false` by default when `BEAMXNG_INSTANCES` is set) |
| `BEAMXNG_SEARX_SPACE_URL` | `https://searx.space/data/instances.json` | Custom instance directory JSON URL |
| `BEAMXNG_CACHE_TTL_SECS` | `60` | Response cache TTL in seconds (`0` disables caching & coalescing) |
| `BEAMXNG_CACHE_MAX_BYTES` | `4194304` | Global response cache memory cap in bytes (4 MiB; `0` disables) |
| `BEAMXNG_MAX_RETRIES` | `3` | Maximum distinct upstream attempts per search (`1..=16`) |
| `BEAMXNG_CONNECT_TIMEOUT_SECS` | `3` | Upstream TCP/TLS connect timeout |
| `BEAMXNG_ATTEMPT_TIMEOUT_SECS` | `10` | Per-attempt upstream timeout (clamped to `BEAMXNG_REQUEST_TIMEOUT_SECS`) |
| `BEAMXNG_REQUEST_TIMEOUT_SECS` | `30` | Overall end-to-end request budget |
| `BEAMXNG_HEDGE_DELAY_MS` | `0` | Optional speculative hedge delay in ms (`0` = disabled) |
| `BEAMXNG_REFRESH_INTERVAL_SECS` | `300` | Public instance directory refresh interval |
| `BEAMXNG_HEALTH_CHECK_INTERVAL_SECS` | `60` | Background health probe interval |
| `BEAMXNG_HEALTH_CHECK_TIMEOUT_SECS` | `5` | Per-instance health probe timeout |
| `BEAMXNG_HEALTH_CHECK_CONCURRENCY` | `16` | Max concurrent health probes (`1..=128`) |
| `BEAMXNG_CORS_ORIGIN` | `*` | `Access-Control-Allow-Origin` value (`none`/`off` disables CORS) |
| `BEAMXNG_USER_AGENT` | `BeamXNG/0.2.0` | Outbound HTTP `User-Agent` header |
| `BEAMXNG_WORKER_THREADS` | *(CPU count)* | Optional Tokio worker thread cap (`1..=256`) |
| `RUST_LOG` | `beamxng=info` | Tracing log filter (e.g. `beamxng=debug`) |

## 🤖 Integration Examples

See [EXAMPLES.md](EXAMPLES.md) for complete recipes covering Ollama + Open WebUI, LM Studio, Claude Desktop / MCP (`mcp-searxng`), Python, LangChain, Node.js, Express, and `curl`.

### MCP Server Integration

```json
{
  "mcpServers": {
    "searxng": {
      "command": "npx",
      "args": ["-y", "mcp-searxng"],
      "env": {
        "SEARXNG_URL": "http://localhost:8080"
      }
    }
  }
}
```

## 🎯 Why BeamXNG?

| Before (Self-hosted SearXNG) | After (BeamXNG v0.2.0) |
|------------------------------|------------------------|
| ❌ Docker + Redis + uwsgi | ✅ Single 3.6 MiB binary |
| ❌ ~200 MB memory | ✅ ~5.3–7.9 MB idle memory |
| ❌ Manual configuration | ✅ Zero config (or private cluster via `BEAMXNG_INSTANCES`) |
| ❌ Single point of failure | ✅ Instant failover + Peak-EWMA + circuit breaker |
| ❌ Repeated LLM queries hit upstream | ✅ 64-shard TTL cache + singleflight coalescing |

## 📊 Performance

Measured on Linux x86_64 (12 cores, `rustc 1.96.0`, stripped LTO release build) — full methodology and before/after tables in [BENCHMARKS.md](BENCHMARKS.md):

- **Binary size**: **3.6 MiB** (`3,785,544` bytes, stripped, fat LTO)
- **Cold startup**: **~15 ms** (custom instances) / **~350–420 ms** (including live `searx.space` discovery)
- **Idle memory (RSS)**: **~5.3 MB** (custom) / **~7.9 MB** (public discovery)
- **Memory under load**: **~15.5 MB** after 730,000+ requests @ 300 concurrent connections
- **`/health` throughput**: **~66,000 req/s** (1 client, p99 = 2 ms) · **~184,000 req/s** (multi-core, 0 failures)
- **`/instances` throughput**: **~61,000 req/s** (1 client, p99 = 3 ms) · **~189,000 req/s** (multi-core, 0 failures)
- **`/search` cached HIT**: **~66,000 req/s** (1 client, p99 = 3 ms) · **~164,000 req/s** (multi-core, 0 failures)
- **`/search` uncached latency**: dominated by the selected upstream SearXNG instance (typically 200–600 ms on public instances); BeamXNG's own proxy overhead is < 2 ms

## 📝 API Reference

### `GET` / `HEAD` / `POST /search`

Drop-in SearXNG search endpoint. All query (and `POST` form-urlencoded) parameters are forwarded verbatim; `q` is required (non-blank) and `format` defaults to `json` (also supports `html`, `csv`, `rss`, etc.).

**Response Headers:**
- `Content-Type`: `application/json; charset=utf-8` (for `format=json`), or preserved/format-appropriate upstream type
- `X-BeamXNG-Cache`: `HIT` | `MISS` | `COALESCED` | `BYPASS`
- `X-BeamXNG-Instance`: Selected upstream SearXNG base URL

**Error Status Codes (JSON `{"error": "...", "message": "..."}`):**
- `400 Bad Request` — Missing/blank `q`, > 64 parameters, invalid UTF-8 POST body, or upstream parameter rejection
- `408 Request Timeout` — Client stalled while sending POST body
- `413 Payload Too Large` — POST body exceeds 64 KiB
- `414 URI Too Long` — Query string exceeds 8 KiB
- `503 Service Unavailable` — No healthy upstream instances available or all attempts failed
- `504 Gateway Timeout` — Timed out waiting for an in-flight coalesced search

### `GET` / `HEAD /health`

Returns HTTP `200 OK` with live gateway status (`"healthy"` when `healthy_instances > 0`, else `"unhealthy"`):

```json
{"status":"healthy","healthy_instances":75,"total_instances":75}
```

### `GET` / `HEAD /instances`

Lists healthy instances sorted fastest-first (`response_time_ms` is `null` until measured):

```json
[
  {"url":"https://search.example.com","response_time_ms":142},
  {"url":"https://other.example.com","response_time_ms":null}
]
```

### `GET` / `HEAD /metrics`

Prometheus exposition format (`text/plain; version=0.0.4; charset=utf-8`) exposing `beamxng_requests_total`, `beamxng_requests_failed_total`, `beamxng_cache_hits_total`, `beamxng_cache_misses_total`, `beamxng_requests_coalesced_total`, `beamxng_upstream_retries_total`, `beamxng_hedges_triggered_total`, `beamxng_health_checks_total`, `beamxng_instances_total`, `beamxng_instances_healthy`, `beamxng_cache_entries`, and `beamxng_cache_bytes`.

## 📚 Documentation

- [QUICKSTART.md](QUICKSTART.md) — Fast setup & deployment guide
- [BUILD.md](BUILD.md) — Building from source, cross-compilation & Docker
- [EXAMPLES.md](EXAMPLES.md) — LLM, MCP, Python, Node.js & curl integration recipes
- [BENCHMARKS.md](BENCHMARKS.md) — Detailed measured benchmarks & tuning
- [PROJECT_STRUCTURE.md](PROJECT_STRUCTURE.md) — Architecture & module layout
- [CONTRIBUTING.md](CONTRIBUTING.md) — Development workflow & PR checklist
- [CHANGELOG.md](CHANGELOG.md) — Release history

## 📄 License

MIT License — see [LICENSE](LICENSE) for details.

---

Made with 🦀 and 🛸 by the BeamXNG community

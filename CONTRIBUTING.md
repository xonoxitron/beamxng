# Contributing to BeamXNG

Thank you for considering contributing to BeamXNG! 🛸

## Code of Conduct

Be respectful, inclusive, and constructive. We're building something awesome together.

## Getting Started

1. Fork the repository
2. Clone your fork: `git clone https://github.com/xonoxitron/beamxng.git`
3. Create a branch: `git checkout -b feature/amazing-feature`
4. Make your changes
5. Verify formatting, lints, and tests pass
6. Commit: `git commit -m 'Add amazing feature'`
7. Push: `git push origin feature/amazing-feature`
8. Open a Pull Request

## Development Setup

### Prerequisites
- Latest stable Rust (install from https://rustup.rs)
- Git

### Common Commands
```bash
# Build & run
cargo build
cargo run

# Run all unit & integration tests
cargo test
cargo test --release

# Format check (matches CI)
cargo fmt --all
cargo fmt --all -- --check

# Strict Clippy lint (matches CI)
cargo clippy --all-targets --all-features -- -D warnings
```

## Project Structure

```
beamxng/
├── src/
│   ├── main.rs          # Entry point, Tokio runtime & background loops
│   ├── lib.rs           # Shared HTTP client, TcpSocket & raw Hyper 1.x server
│   ├── config.rs        # Environment configuration & validation
│   ├── dns.rs           # Caching DNS resolver & SSRF IP filter
│   ├── instance.rs      # Lock-free instance pool, Peak-EWMA/P2C & health checks
│   ├── cache.rs         # 64-shard TTL response cache & singleflight coalescing
│   └── proxy.rs         # Request handlers, failover, hedging & /metrics
├── tests/
│   └── integration.rs   # End-to-end integration tests against mock HTTP servers
├── Cargo.toml           # Dependencies & release profile
└── README.md
```

## Coding Standards

### Rust Style
- Follow standard Rust idioms and `rustfmt` formatting
- Keep `cargo clippy --all-targets --all-features -- -D warnings` 100% clean
- Add unit and/or integration tests for every new feature or bug fix

### Performance & Footprint Goals
- Release binary size: < 5 MiB (currently ~3.6 MiB)
- Idle RSS: < 10 MB (currently ~5.3–7.9 MB)
- Zero locks or unbounded allocations on hot paths

## Testing

Unit tests live alongside each module in `src/*.rs`, and end-to-end HTTP integration tests live in [tests/integration.rs](tests/integration.rs) (spinning up real local mock SearXNG servers on ephemeral loopback ports).

```bash
# Run full suite in release mode
cargo test --release
```

## Roadmap & Ideas

### Completed in v0.2.0
- [x] Cross-platform CI testing (Linux, macOS, Windows)
- [x] Peak-EWMA + P2C instance scoring & circuit breaker
- [x] Per-instance rate-limit (`429` `Retry-After`) & bot-challenge backoff
- [x] 64-shard TTL response caching & singleflight request coalescing
- [x] Speculative request hedging
- [x] Custom / private instance list (`BEAMXNG_INSTANCES`)
- [x] Graceful `SIGINT`/`SIGTERM` shutdown & connection draining
- [x] Prometheus `/metrics` endpoint
- [x] Portable benchmark scripts & measured multi-core benchmarks

### Future Ideas
- [ ] Optional TOML/YAML configuration file support
- [ ] Optional lightweight monitoring web UI
- [ ] Per-client rate limiting middleware
- [ ] OpenTelemetry tracing export (feature-gated)

## Release Process

1. Bump `version` in `Cargo.toml`
2. Update `CHANGELOG.md` and docs
3. Verify `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --release`
4. Create git tag matching `Cargo.toml` version: `git tag -a v0.2.0 -m "Release v0.2.0"`
5. Push branch and tag (`git push origin main --tags`) — `.github/workflows/release.yml` verifies tag/version parity, runs tests, builds release archives, generates `SHA256SUMS.txt`, and publishes the GitHub release

## License

By contributing, you agree that your contributions will be licensed under the MIT License.

---

Thank you for making BeamXNG better! 🚀

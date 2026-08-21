# Changelog

All notable changes to BeamXNG will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-08-19

### Added
- Initial release 🛸
- Automatic discovery of SearXNG instances from searx.space
- Three load balancing strategies: Round-robin, Latency-based, Random
- Health checking with automatic failover
- RESTful API endpoints: /search, /health, /instances
- Configuration via environment variables
- Production-ready optimizations (LTO, stripped binary)
- Comprehensive documentation and examples
- Docker support with multi-stage build
- Systemd service file
- Installation script

### Features
- Ultra-lightweight: 5.1MB binary, <10MB RAM usage
- Blazingly fast: Built with Rust and async I/O
- Zero dependencies: No Docker or Python required
- Smart routing: Automatic instance selection
- Retry logic: Up to 3 attempts with exponential backoff
- CORS support: Works with web applications
- JSON API: Full SearXNG compatibility

### Performance
- Response time: 200-500ms average
- Concurrent requests: 1000+ supported
- Instance refresh: Every 5 minutes
- Health checks: Every 60 seconds

[0.1.0]: https://github.com/xonoxitron/beamxng/releases/tag/v0.1.0

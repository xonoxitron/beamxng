# 🛸 BeamXNG Quick Start Guide

## Option 1: Prebuilt Release Binary (Fastest)

Download the archive for your OS/architecture from the [latest GitHub release](https://github.com/xonoxitron/beamxng/releases/latest):

```bash
tar -xzf beamxng-x86_64-unknown-linux-gnu.tar.gz
chmod +x beamxng
./beamxng
```

## Option 2: Build from Source (3 Steps)

### 1. Build the Binary
```bash
cargo build --release
```

Creates an optimized ~3.6 MiB binary at `target/release/beamxng`.

### 2. Run BeamXNG
```bash
./target/release/beamxng
```

BeamXNG is now listening on `http://127.0.0.1:8080`.

### 3. Test It
```bash
curl "http://localhost:8080/search?q=rust+programming&format=json"
curl "http://localhost:8080/health"
curl "http://localhost:8080/instances"
curl "http://localhost:8080/metrics"
```

## What Just Happened?

BeamXNG automatically:
- ✅ Discovered clearnet HTTPS SearXNG instances from `searx.space` (filtering out `.onion`, `.i2p`, and broken hosts)
- ✅ Started bounded parallel health checks with JSON API validation
- ✅ Routed queries using lock-free Peak-EWMA + P2C load balancing
- ✅ Enabled 64-shard TTL response caching (60s) & singleflight request coalescing

## Next Steps

### Install System-Wide
```bash
sudo ./install.sh --system
```

### Configure via Environment Variables
```bash
# Custom port & strategy
BEAMXNG_PORT=3000 BEAMXNG_STRATEGY=roundrobin ./target/release/beamxng

# Route through your own private/local SearXNG instances (~15ms startup!)
BEAMXNG_INSTANCES="http://127.0.0.1:8888,https://searx.example.com" ./target/release/beamxng

# Disable response caching
BEAMXNG_CACHE_TTL_SECS=0 ./target/release/beamxng
```

### Run as a Systemd Service (Linux)
```bash
sudo ./install.sh --system
sudo cp beamxng.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now beamxng
```

*(Note: `beamxng.service` uses `DynamicUser=true`, so no manual user creation is required. Optional overrides go in `/etc/beamxng/beamxng.env`.)*

### Docker Compose
```bash
docker compose up -d
```

## Integration Examples

### Ollama + Open WebUI
1. Start BeamXNG
2. In Open WebUI: **Admin Panel → Settings → Web Search → SearXNG URL**: `http://localhost:8080`
3. Enable web search in chat ✅ (both `GET` and `POST /search` are supported)

### MCP Server (Claude Desktop)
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

### Python
```python
import requests
results = requests.get(
    "http://localhost:8080/search",
    params={"q": "AI news", "format": "json"},
).json()
```

## Troubleshooting

```bash
# Check health & metrics
curl http://localhost:8080/health
curl http://localhost:8080/metrics

# View healthy instances sorted fastest-first
curl http://localhost:8080/instances | jq '.'

# Enable debug logging
RUST_LOG=beamxng=debug ./target/release/beamxng
```

## More Documentation

- [README.md](README.md) — Full overview, configuration table & API reference
- [BUILD.md](BUILD.md) — Build, cross-compilation & Docker instructions
- [EXAMPLES.md](EXAMPLES.md) — Ollama, LM Studio, MCP, Python, Node.js & curl examples
- [BENCHMARKS.md](BENCHMARKS.md) — Measured benchmarks & tuning notes
- [CONTRIBUTING.md](CONTRIBUTING.md) — Development setup & PR guidelines
- [CHANGELOG.md](CHANGELOG.md) — Release history

---

**Made with 🦀 and 🛸**

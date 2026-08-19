# 🛸 BeamXNG Project Structure

## Overview

BeamXNG is a ~2000 line Rust application organized into clean, focused modules.

## Directory Structure

```
beamxng/
├── src/                    # Source code
│   ├── main.rs            # Entry point (115 lines)
│   ├── config.rs          # Configuration (72 lines)
│   ├── instance.rs        # Instance management (208 lines)
│   └── proxy.rs           # Request handling (190 lines)
├── Cargo.toml             # Dependencies & build config
├── Cargo.lock             # Dependency lock file
├── README.md              # Main documentation
├── QUICKSTART.md          # Quick start guide
├── BUILD.md               # Build instructions
├── EXAMPLES.md            # Integration examples
├── CONTRIBUTING.md        # Developer guide
├── CHANGELOG.md           # Version history
├── LICENSE                # MIT license
├── .gitignore             # Git ignore rules
├── .env.example           # Config template
├── Dockerfile             # Container build
├── docker-compose.yml     # Compose config
├── beamxng.service        # Systemd service
└── install.sh             # Install script
```

## Module Architecture

```
┌─────────────────────────────────────────────────┐
│                    main.rs                      │
│  - Server initialization                        │
│  - Background task spawning                     │
│  - Route setup                                  │
└────────────┬────────────────────────────────────┘
             │
             ├──────► config.rs
             │        - Environment parsing
             │        - Default settings
             │        - Load balancing strategy
             │
             ├──────► instance.rs
             │        - searx.space API client
             │        - Health checking
             │        - Instance selection
             │
             └──────► proxy.rs
                      - HTTP request handling
                      - Retry logic
                      - Error responses
```

## File Descriptions

### Source Files

#### `src/main.rs`
- Application entry point
- Tokio async runtime setup
- Axum server configuration
- Background task spawning:
  - Instance refresh (every 5 minutes)
  - Health checks (every 60 seconds)
- Route definition (`/search`, `/health`, `/instances`)
- ASCII banner

#### `src/config.rs`
- Configuration struct definition
- Environment variable parsing
- Default values
- Load balancing strategies:
  - RoundRobin
  - LatencyBased
  - Random

#### `src/instance.rs`
- `InstanceManager` struct
- searx.space API integration
- Instance discovery & parsing
- Health check logic
- Instance selection algorithms
- Response time tracking
- Failure counting

#### `src/proxy.rs`
- HTTP request handlers
- Search parameter parsing
- Instance failover logic
- Retry with exponential backoff
- Error response generation
- `/health` endpoint
- `/instances` endpoint

### Configuration Files

#### `Cargo.toml`
- Project metadata
- Dependencies:
  - tokio (async runtime)
  - axum (web framework)
  - reqwest (HTTP client)
  - serde (serialization)
- Release optimizations:
  - LTO enabled
  - Strip symbols
  - Single codegen unit

#### `Cargo.lock`
- Pinned dependency versions
- Ensures reproducible builds

### Documentation

#### `README.md`
- Project overview
- Features list
- Quick start
- Configuration options
- API reference
- Integration examples

#### `QUICKSTART.md`
- 30-second setup guide
- Build instructions
- Test commands
- Integration quick refs

#### `BUILD.md`
- Detailed build instructions
- Platform-specific notes
- Cross-compilation
- Docker builds
- Troubleshooting

#### `EXAMPLES.md`
- Ollama integration
- LM Studio setup
- MCP server config
- Python examples
- Node.js examples
- Curl commands

#### `CONTRIBUTING.md`
- Code style guide
- Development setup
- Testing guidelines
- Pull request process
- Feature roadmap

#### `CHANGELOG.md`
- Version history
- Feature additions
- Bug fixes
- Breaking changes

### Deployment Files

#### `Dockerfile`
- Multi-stage build
- Minimal runtime image
- Non-root user
- CA certificates

#### `docker-compose.yml`
- Service definition
- Port mapping
- Environment config
- Health check

#### `beamxng.service`
- Systemd unit file
- Auto-restart config
- Security hardening
- Environment variables

#### `install.sh`
- Binary installation
- PATH detection
- User/system install

## Key Design Patterns

### Async/Await
All I/O operations are non-blocking using Tokio:
```rust
async fn fetch_instances(&self) -> Result<()>
async fn health_check(&self)
async fn search_handler(...) -> Response
```

### State Sharing
Application state shared via Arc:
```rust
Arc<InstanceManager>  // Shared across all requests
Arc<RwLock<Vec<Instance>>>  // Thread-safe instance list
```

### Error Handling
Comprehensive error handling:
```rust
Result<T> for fallible operations
anyhow::Error for error propagation
Custom ErrorResponse for API
```

### Configuration
Environment-driven config:
```rust
BEAMXNG_PORT=8080
BEAMXNG_STRATEGY=latency
```

## Code Statistics

```
Language: Rust
Total Lines: ~2,000
Binary Size: 5.1 MB (release)
Dependencies: 16 direct
Build Time: ~90 seconds
```

## Data Flow

```
User Request
     │
     ↓
Axum Router → search_handler()
     │
     ↓
InstanceManager.select_instance()
     │
     ↓
HTTP Request → SearXNG Instance
     │
     ↓
Response Processing
     │
     ↓
Update Instance Stats
     │
     ↓
Return to User
```

## Testing Strategy

- Unit tests for instance selection
- Integration tests for API endpoints
- Manual testing with curl
- Load testing with wrk
- Memory profiling with valgrind

## Future Enhancements

See CONTRIBUTING.md for:
- Metrics/monitoring
- Advanced load balancing
- Instance caching
- Rate limiting
- Web UI

---

**Clean, maintainable, production-ready code!**

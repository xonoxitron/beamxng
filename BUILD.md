# 🛸 BeamXNG - Build Instructions

## Prerequisites

### Install Rust
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source $HOME/.cargo/env
```

### Verify Installation
```bash
rustc --version  # Any current stable toolchain - this project tracks latest crates and does not pin an MSRV
cargo --version
```

## Quick Build

### Development Build
```bash
cargo build
./target/debug/beamxng
```

### Release Build (Optimized)
```bash
cargo build --release
./target/release/beamxng
```

The release binary will be at: `target/release/beamxng` (~5MB)

## Build Optimization

The release build is already optimized with:
- ✅ LTO (Link Time Optimization)
- ✅ Single codegen unit
- ✅ Stripped symbols
- ✅ Panic abort (smaller binary)
- ✅ Max optimization level

See `Cargo.toml` `[profile.release]` section for details.

## Platform-Specific Builds

### Linux
```bash
cargo build --release
```

### macOS
```bash
cargo build --release
```

### Windows
```bash
cargo build --release
```

### Cross-Compilation
```bash
# Install cross
cargo install cross

# Build for different targets
cross build --release --target x86_64-unknown-linux-musl
cross build --release --target aarch64-unknown-linux-gnu
cross build --release --target x86_64-pc-windows-gnu
```

## Docker Build

### Build Image
```bash
docker build -t beamxng:latest .
```

### Run Container
```bash
docker run -p 8080:8080 beamxng:latest
```

### Docker Compose
```bash
docker-compose up -d
```

## Installation

### Local Installation
```bash
# After building
./install.sh
```

### System-Wide Installation
```bash
# After building
sudo ./install.sh --system
```

## Testing the Build

### Run
```bash
./target/release/beamxng
```

### Test Endpoints
```bash
# Health check
curl http://localhost:8080/health

# Search test
curl "http://localhost:8080/search?q=test&format=json"

# List instances
curl http://localhost:8080/instances
```

## Build Troubleshooting

### Rust Version Too Old
```bash
rustup update stable
```

### Missing Dependencies (Linux)
```bash
# Debian/Ubuntu
sudo apt install build-essential libssl-dev pkg-config

# Fedora
sudo dnf install gcc openssl-devel

# Arch
sudo pacman -S base-devel openssl
```

### Clean Build
```bash
cargo clean
cargo build --release
```

## Binary Size Analysis

```bash
# Check binary size
ls -lh target/release/beamxng

# Analyze binary sections
size target/release/beamxng

# Strip additional symbols (already done in release)
strip target/release/beamxng
```

## Performance Testing

```bash
# Run with debug logging
RUST_LOG=debug ./target/release/beamxng

# Memory profiling
/usr/bin/time -v ./target/release/beamxng

# Load testing
wrk -t12 -c400 -d30s "http://localhost:8080/health"
```

## Development

### Run tests
```bash
cargo test
```

### Format code
```bash
cargo fmt
```

### Lint
```bash
cargo clippy -- -D warnings
```

### Watch mode (auto-rebuild)
```bash
cargo install cargo-watch
cargo watch -x run
```

## Expected Build Times

- Debug build: ~60 seconds
- Release build: ~90 seconds (with optimizations)
- Clean build: ~120 seconds (downloads dependencies)

## Binary Characteristics

- **Size**: ~5.1 MB (stripped)
- **Runtime**: <10 MB memory
- **Startup**: <1 second
- **Dependencies**: None (statically linked)

---

**Ready to build!** Just run: `cargo build --release`

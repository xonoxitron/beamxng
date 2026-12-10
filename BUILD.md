# 🛸 BeamXNG - Build Instructions

## Prerequisites

### Install Rust
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source $HOME/.cargo/env
```

### Verify Installation
```bash
rustc --version  # Any current stable toolchain (pure-Rust TLS via rustls — no OpenSSL needed)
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

The release binary will be at: `target/release/beamxng` (~3.6 MiB).

## Build Optimization

The release profile in `Cargo.toml` is already optimized with:
- ✅ Fat LTO (`lto = true`)
- ✅ Single codegen unit (`codegen-units = 1`)
- ✅ Stripped symbols (`strip = true`)
- ✅ Panic abort (`panic = "abort"`)
- ✅ Max optimization level (`opt-level = 3`)

## Platform-Specific Builds

BeamXNG uses pure-Rust TLS (`rustls` + embedded `webpki-roots`), so **no OpenSSL (`libssl-dev`) or system TLS headers are required** on Linux, macOS, or Windows:

```bash
cargo build --release
```

### Cross-Compilation
```bash
# Install cross
cargo install cross

# Build fully static Linux musl or ARM64 binaries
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
# Dockerfile sets ENV BEAMXNG_ADDR=0.0.0.0 and BEAMXNG_PORT=8080 automatically
docker run -p 8080:8080 beamxng:latest
```

### Docker Compose
```bash
docker compose up -d
```

## Installation

### Local Installation (`~/.local/bin`)
```bash
./install.sh
```

### System-Wide Installation (`/usr/local/bin`)
```bash
sudo ./install.sh --system
```

## Testing the Build

```bash
# Run unit & integration test suite
cargo test --release

# Verify endpoints against a running binary
curl http://localhost:8080/health
curl "http://localhost:8080/search?q=test&format=json"
curl http://localhost:8080/instances
curl http://localhost:8080/metrics
```

## Development & CI Checks

```bash
# Format check (matches CI)
cargo fmt --all -- --check

# Clippy strict lint (matches CI)
cargo clippy --all-targets --all-features -- -D warnings

# Run tests (matches CI)
cargo test --release
```

## Troubleshooting

### Rust Version Too Old
```bash
rustup update stable
```

### Missing C Linker (Linux)
Only a standard C toolchain (`cc`/`ld`) is needed for linking (`ring` / system libc):
```bash
# Debian/Ubuntu
sudo apt install build-essential

# Fedora
sudo dnf install gcc

# Arch
sudo pacman -S base-devel
```

## Binary Characteristics

- **Size**: ~3.6 MiB (stripped, fat LTO)
- **Idle Memory**: ~5.3 MB (custom instances) / ~7.9 MB (public discovery)
- **Cold Startup**: ~15 ms (custom) / ~350–420 ms (with live `searx.space` fetch)
- **Runtime dependencies**: Standard OS libc only (or fully static when compiled for `*-musl`); TLS root CAs are bundled via `webpki-roots`

---

**Ready to build!** Just run: `cargo build --release`

#!/bin/bash
# BeamXNG Installation Script

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BINARY="$REPO_ROOT/target/release/beamxng"

usage() {
    echo "Usage: $0 [--system | --help]"
    echo ""
    echo "Options:"
    echo "  (default)  Install to \$HOME/.local/bin"
    echo "  --system   Install system-wide to /usr/local/bin (requires root/sudo)"
    echo "  --help     Show this help message"
}

MODE="user"
if [ "$#" -gt 1 ]; then
    usage >&2
    exit 1
elif [ "$#" -eq 1 ]; then
    case "$1" in
        --system) MODE="system" ;;
        -h|--help) usage; exit 0 ;;
        *) echo "❌ Unknown option: $1" >&2; usage >&2; exit 1 ;;
    esac
fi

echo "🛸 BeamXNG Installation"
echo "======================="
echo ""

if [ ! -f "$BINARY" ]; then
    echo "❌ Release binary not found at $BINARY" >&2
    echo "Build it first with: cargo build --release" >&2
    exit 1
fi

if [ "$MODE" = "system" ]; then
    if [ "$EUID" -ne 0 ]; then
        echo "Please run as root for system-wide installation (sudo ./install.sh --system)" >&2
        exit 1
    fi
    INSTALL_DIR="/usr/local/bin"
    echo "Installing system-wide to $INSTALL_DIR"
else
    INSTALL_DIR="$HOME/.local/bin"
    echo "Installing to user directory $INSTALL_DIR"
    mkdir -p "$INSTALL_DIR"
fi

echo "Copying beamxng binary..."
cp "$BINARY" "$INSTALL_DIR/beamxng"
chmod 755 "$INSTALL_DIR/beamxng"

echo ""
echo "✅ Installation complete!"
echo ""
echo "Binary location: $INSTALL_DIR/beamxng"
echo ""

if [[ ":$PATH:" != *":$INSTALL_DIR:"* ]]; then
    echo "⚠️  Warning: $INSTALL_DIR is not in your PATH"
    echo ""
    echo "Add this line to your ~/.bashrc or ~/.zshrc:"
    echo "  export PATH=\"\$PATH:$INSTALL_DIR\""
    echo ""
fi

echo "Run BeamXNG with:"
echo "  beamxng"
echo ""
echo "Or with custom configuration:"
echo "  BEAMXNG_PORT=3000 beamxng"
echo ""

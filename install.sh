#!/bin/bash
# BeamXNG Installation Script

set -e

echo "🛸 BeamXNG Installation"
echo "======================="
echo ""

# Check if running as root for system-wide install
if [ "$EUID" -ne 0 ] && [ "$1" == "--system" ]; then 
    echo "Please run as root for system-wide installation (sudo ./install.sh --system)"
    exit 1
fi

# Determine installation directory
if [ "$1" == "--system" ]; then
    INSTALL_DIR="/usr/local/bin"
    echo "Installing system-wide to $INSTALL_DIR"
else
    INSTALL_DIR="$HOME/.local/bin"
    echo "Installing to user directory $INSTALL_DIR"
    mkdir -p "$INSTALL_DIR"
fi

# Copy binary
echo "Copying beamxng binary..."
cp target/release/beamxng "$INSTALL_DIR/"
chmod +x "$INSTALL_DIR/beamxng"

echo ""
echo "✅ Installation complete!"
echo ""
echo "Binary location: $INSTALL_DIR/beamxng"
echo ""

# Check if directory is in PATH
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

#!/bin/bash
# BeamXNG Quick Benchmark Script (Linux & macOS portable)

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="$REPO_ROOT/target/release/beamxng"
BASE_URL="${BEAMXNG_URL:-http://localhost:8080}"

echo "🛸 BeamXNG Quick Benchmark"
echo "=========================="
echo ""

# Check if BeamXNG is running
if ! curl -fsS "$BASE_URL/health" > /dev/null 2>&1; then
    echo "❌ BeamXNG is not running on $BASE_URL"
    echo "Please start it first: ./target/release/beamxng"
    exit 1
fi

echo "✅ BeamXNG is running ($BASE_URL)"
echo ""

# Binary size
echo "📦 Binary Size:"
if [ -f "$BINARY" ]; then
    ls -lh "$BINARY" | awk '{print "   " $5}'
else
    echo "   ⚠️  Release binary not found at $BINARY (run: cargo build --release)"
fi
echo ""

# Memory usage
echo "💾 Memory Usage:"
PID="$(pgrep -x beamxng 2>/dev/null | head -n1 || true)"
if [ -n "$PID" ]; then
    ps -o pid,rss,vsz,pcpu -p "$PID" | awk 'NR==2 {printf "   PID: %s\n   RSS: %s KB\n   VSZ: %s KB\n   CPU: %s%%\n", $1, $2, $3, $4}'
else
    echo "   ⚠️  Could not locate local beamxng PID"
fi
echo ""

# Health endpoint benchmark
echo "🏥 Health Endpoint Test:"
if command -v wrk > /dev/null 2>&1; then
    wrk -t2 -c10 -d10s "$BASE_URL/health" 2>&1 | grep -E "Requests/sec|Latency" || true
elif command -v ab > /dev/null 2>&1; then
    ab -q -k -n 20000 -c 50 "$BASE_URL/health" 2>&1 | grep -E "Requests per second|Time per request|Failed requests" || true
else
    echo "   ⚠️  Neither wrk nor ab installed"
fi
echo ""

# Search endpoint test (uncached)
echo "🔍 Search Endpoint Test (5 uncached requests with Cache-Control: no-cache):"
total_ms=0
for i in 1 2 3 4 5; do
    out="$(curl -s -o /dev/null -w "%{http_code} %{time_total}" -H "Cache-Control: no-cache" "$BASE_URL/search?q=test&format=json" || echo "000 0")"
    code="${out%% *}"
    secs="${out#* }"
    elapsed_ms="$(awk -v s="$secs" 'BEGIN {printf "%.1f", s * 1000}')"
    echo "   Request $i (HTTP $code): ${elapsed_ms}ms"
    total_ms="$(awk -v a="$total_ms" -v b="$elapsed_ms" 'BEGIN {printf "%.1f", a + b}')"
done
avg_ms="$(awk -v t="$total_ms" 'BEGIN {printf "%.1f", t / 5}')"
echo "   Average: ${avg_ms}ms"
echo ""

# Instance count
echo "📡 Available Instances:"
instances_json="$(curl -s "$BASE_URL/instances" || echo "[]")"
instance_count="$(printf '%s' "$instances_json" | grep -o '"url"' | wc -l | tr -d ' ')"
echo "   Healthy instances: $instance_count"
echo ""

echo "✅ Benchmark complete!"
echo ""
echo "For detailed benchmarks, see BENCHMARKS.md"

#!/bin/bash
# BeamXNG Quick Benchmark Script

set -e

echo "🛸 BeamXNG Quick Benchmark"
echo "=========================="
echo ""

# Check if BeamXNG is running
if ! curl -s http://localhost:8080/health > /dev/null 2>&1; then
    echo "❌ BeamXNG is not running on localhost:8080"
    echo "Please start it first: ./target/release/beamxng"
    exit 1
fi

echo "✅ BeamXNG is running"
echo ""

# Binary size
echo "📦 Binary Size:"
ls -lh target/release/beamxng | awk '{print "   " $5}'
echo ""

# Memory usage
echo "💾 Memory Usage:"
ps aux | grep "[b]eamxng" | awk '{printf "   RSS: %s KB\n   VSZ: %s KB\n", $6, $5}'
echo ""

# Health endpoint benchmark
echo "🏥 Health Endpoint Test (10s):"
if command -v wrk > /dev/null 2>&1; then
    wrk -t2 -c10 -d10s http://localhost:8080/health 2>&1 | grep -E "Requests/sec|Latency"
else
    echo "   ⚠️  wrk not installed. Install with: git clone https://github.com/wg/wrk && cd wrk && make"
fi
echo ""

# Search endpoint test
echo "🔍 Search Endpoint Test (5 requests):"
total=0
for i in {1..5}; do
    start=$(date +%s%N)
    curl -s "http://localhost:8080/search?q=test&format=json" > /dev/null
    end=$(date +%s%N)
    elapsed=$((($end - $start) / 1000000))
    echo "   Request $i: ${elapsed}ms"
    total=$((total + elapsed))
done
avg=$((total / 5))
echo "   Average: ${avg}ms"
echo ""

# Instance count
echo "📡 Available Instances:"
instance_count=$(curl -s http://localhost:8080/instances | grep -o '"url"' | wc -l)
echo "   Healthy instances: $instance_count"
echo ""

echo "✅ Benchmark complete!"
echo ""
echo "For detailed benchmarks, see BENCHMARKS.md"
echo "For load testing, install wrk: https://github.com/wg/wrk"

#!/bin/bash
# BeamXNG Comprehensive Benchmark Suite (Linux & macOS portable)

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="$REPO_ROOT/target/release/beamxng"
BASE_URL="${BEAMXNG_URL:-http://localhost:8080}"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

echo -e "${BLUE}"
echo "╔══════════════════════════════════════════════╗"
echo "║   🛸 BeamXNG Comprehensive Benchmark Suite  ║"
echo "╚══════════════════════════════════════════════╝"
echo -e "${NC}"

if ! curl -fsS "$BASE_URL/health" > /dev/null 2>&1; then
    echo -e "${RED}❌ BeamXNG is not running on $BASE_URL${NC}"
    echo "Please start it first: ./target/release/beamxng"
    exit 1
fi

echo -e "${GREEN}✅ BeamXNG is running ($BASE_URL)${NC}"
echo ""

RESULTS_DIR="$REPO_ROOT/benchmarks/benchmark-results"
mkdir -p "$RESULTS_DIR"
TIMESTAMP="$(date +%Y%m%d_%H%M%S)"
REPORT="$RESULTS_DIR/report_${TIMESTAMP}.txt"

echo "📊 Saving results to: $REPORT"
echo ""

{
    echo "BeamXNG Benchmark Report"
    echo "========================"
    echo "Timestamp: $(date)"
    echo "Hostname: $(hostname)"
    echo "OS: $(uname -s) $(uname -r)"
    echo ""
} > "$REPORT"

# Binary Information
echo -e "${BLUE}📦 Binary Analysis${NC}"
{
    echo "Binary Analysis"
    echo "---------------"
    if [ -f "$BINARY" ]; then
        ls -lh "$BINARY"
        file "$BINARY" || true
        command -v size > /dev/null 2>&1 && size "$BINARY" || true
    else
        echo "Release binary not found at $BINARY"
    fi
    echo ""
} | tee -a "$REPORT"

# Memory Usage
echo -e "${BLUE}💾 Memory Usage${NC}"
{
    echo "Memory Usage"
    echo "------------"
    PID="$(pgrep -x beamxng 2>/dev/null | head -n1 || true)"
    if [ -n "$PID" ]; then
        ps -o pid,pcpu,pmem,rss,vsz -p "$PID" | awk 'NR==2 {printf "PID: %s\nCPU: %s%%\nMEM: %s%%\nRSS: %s KB\nVSZ: %s KB\n", $1, $2, $3, $4, $5}'
    else
        echo "Could not locate local beamxng PID"
    fi
    echo ""
} | tee -a "$REPORT"

# Health Endpoint (wrk)
if command -v wrk > /dev/null 2>&1; then
    echo -e "${BLUE}🏥 Health Endpoint Benchmark (wrk)${NC}"
    echo "Running 15-second test with 100 connections..."
    {
        echo "Health Endpoint (/health, wrk)"
        echo "------------------------------"
        wrk -t4 -c100 -d15s "$BASE_URL/health"
        echo ""
    } | tee -a "$REPORT"
else
    echo -e "${YELLOW}⚠️  wrk not installed, skipping wrk load tests${NC}"
fi

# Search Endpoint Response Times (uncached)
echo -e "${BLUE}🔍 Search Endpoint Response Times (20 uncached requests)${NC}"
{
    echo "Search Endpoint Response Times (Cache-Control: no-cache)"
    echo "--------------------------------------------------------"

    sum=0
    min=""
    max=""
    for i in $(seq 1 20); do
        out="$(curl -s -o /dev/null -w "%{http_code} %{time_total}" -H "Cache-Control: no-cache" "$BASE_URL/search?q=test&format=json" || echo "000 0")"
        code="${out%% *}"
        secs="${out#* }"
        ms="$(awk -v s="$secs" 'BEGIN {printf "%.1f", s * 1000}')"
        echo "Request $i (HTTP $code): ${ms}ms"
        sum="$(awk -v a="$sum" -v b="$ms" 'BEGIN {printf "%.1f", a + b}')"
        if [ -z "$min" ] || awk -v x="$ms" -v m="$min" 'BEGIN {exit !(x < m)}'; then min="$ms"; fi
        if [ -z "$max" ] || awk -v x="$ms" -v m="$max" 'BEGIN {exit !(x > m)}'; then max="$ms"; fi
    done

    avg="$(awk -v s="$sum" 'BEGIN {printf "%.1f", s / 20}')"
    echo ""
    echo "Statistics:"
    echo "  Min: ${min}ms"
    echo "  Max: ${max}ms"
    echo "  Avg: ${avg}ms"
    echo ""
} | tee -a "$REPORT"

# Concurrent Load Tests (ab)
if command -v ab > /dev/null 2>&1; then
    echo -e "${BLUE}⚡ Concurrent Load Tests (ab, keep-alive)${NC}"
    {
        echo "Concurrent Load Test (/health, keep-alive)"
        echo "------------------------------------------"
        ab -q -k -n 50000 -c 100 "$BASE_URL/health" 2>&1 | grep -E "Complete requests|Failed requests|Requests per second|Time per request|50%|95%|99%" || true
        echo ""
        echo "Concurrent Load Test (/instances, keep-alive)"
        echo "---------------------------------------------"
        ab -q -k -n 20000 -c 100 "$BASE_URL/instances" 2>&1 | grep -E "Complete requests|Failed requests|Requests per second|Time per request|50%|95%|99%" || true
        echo ""
    } | tee -a "$REPORT"
else
    echo -e "${YELLOW}⚠️  Apache Bench (ab) not installed, skipping ab tests${NC}"
fi

# Instance Health & Metrics
echo -e "${BLUE}📡 Instance Status & Metrics${NC}"
{
    echo "Instance Status"
    echo "---------------"
    instances="$(curl -s "$BASE_URL/instances" || echo "[]")"
    instance_count="$(printf '%s' "$instances" | grep -o '"url"' | wc -l | tr -d ' ')"
    echo "Total healthy instances: $instance_count"
    echo ""
    echo "Top 10 fastest instances:"
    if command -v jq > /dev/null 2>&1; then
        printf '%s' "$instances" | jq -r '.[:10][] | "\(.response_time_ms // "unmeasured")ms - \(.url)"' 2>/dev/null || true
    else
        echo "jq not installed, skipping JSON pretty list"
    fi
    echo ""
    echo "Prometheus Metrics (/metrics):"
    curl -s "$BASE_URL/metrics" || true
    echo ""
} | tee -a "$REPORT"

# System Info (Linux & macOS portable)
echo -e "${BLUE}💻 System Information${NC}"
{
    echo "System Information"
    echo "------------------"
    if [ "$(uname -s)" = "Darwin" ]; then
        echo "CPU: $(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
        echo "Cores: $(sysctl -n hw.ncpu 2>/dev/null || echo unknown)"
        echo "RAM: $(sysctl -n hw.memsize 2>/dev/null | awk '{printf "%.1f GiB", $1/1024/1024/1024}')"
    else
        echo "CPU: $(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2 | xargs || echo unknown)"
        echo "Cores: $(nproc 2>/dev/null || echo unknown)"
        echo "RAM: $(free -h 2>/dev/null | awk '/^Mem:/ {print $2}' || echo unknown)"
    fi
    echo "Disk: $(df -h . | awk 'NR==2 {print $4 " free"}')"
    echo ""
} | tee -a "$REPORT"

echo -e "${GREEN}"
echo "╔══════════════════════════════════════════════╗"
echo "║            ✅ Benchmark Complete             ║"
echo "╚══════════════════════════════════════════════╝"
echo -e "${NC}"
echo ""
echo "Full report saved to: $REPORT"

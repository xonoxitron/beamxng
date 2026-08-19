#!/bin/bash
# BeamXNG Comprehensive Benchmark Suite

set -e

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

echo -e "${BLUE}"
echo "╔══════════════════════════════════════════════╗"
echo "║   🛸 BeamXNG Comprehensive Benchmark Suite  ║"
echo "╚══════════════════════════════════════════════╝"
echo -e "${NC}"

# Check if BeamXNG is running
if ! curl -s http://localhost:8080/health > /dev/null 2>&1; then
    echo -e "${RED}❌ BeamXNG is not running on localhost:8080${NC}"
    echo "Please start it first: ./target/release/beamxng"
    exit 1
fi

echo -e "${GREEN}✅ BeamXNG is running${NC}"
echo ""

# Create results directory
mkdir -p benchmark-results
TIMESTAMP=$(date +%Y%m%d_%H%M%S)
REPORT="benchmark-results/report_${TIMESTAMP}.txt"

echo "📊 Saving results to: $REPORT"
echo ""

# Header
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
    ls -lh target/release/beamxng
    file target/release/beamxng
    size target/release/beamxng
    echo ""
} | tee -a "$REPORT"

# Memory Usage
echo -e "${BLUE}💾 Memory Usage${NC}"
{
    echo "Memory Usage"
    echo "------------"
    ps aux | grep "[b]eamxng" | awk '{printf "PID: %s\nCPU: %s%%\nMEM: %s%%\nRSS: %s KB\nVSZ: %s KB\n", $2, $3, $4, $6, $5}'
    echo ""
} | tee -a "$REPORT"

# Health Endpoint
if command -v wrk > /dev/null 2>&1; then
    echo -e "${BLUE}🏥 Health Endpoint Benchmark${NC}"
    echo "Running 30-second test with 100 connections..."
    {
        echo "Health Endpoint (/health)"
        echo "-------------------------"
        wrk -t4 -c100 -d30s http://localhost:8080/health
        echo ""
    } | tee -a "$REPORT"
else
    echo -e "${YELLOW}⚠️  wrk not installed, skipping load tests${NC}"
fi

# Search Endpoint Response Times
echo -e "${BLUE}🔍 Search Endpoint Response Times${NC}"
echo "Testing with 20 requests..."
{
    echo "Search Endpoint Response Times"
    echo "------------------------------"
    
    declare -a times
    for i in {1..20}; do
        start=$(date +%s%N)
        curl -s "http://localhost:8080/search?q=test&format=json" > /dev/null
        end=$(date +%s%N)
        elapsed=$((($end - $start) / 1000000))
        times+=($elapsed)
        echo "Request $i: ${elapsed}ms"
    done
    
    # Calculate statistics
    total=0
    min=${times[0]}
    max=${times[0]}
    
    for time in "${times[@]}"; do
        total=$((total + time))
        [ "$time" -lt "$min" ] && min=$time
        [ "$time" -gt "$max" ] && max=$time
    done
    
    avg=$((total / ${#times[@]}))
    
    echo ""
    echo "Statistics:"
    echo "  Min: ${min}ms"
    echo "  Max: ${max}ms"
    echo "  Avg: ${avg}ms"
    echo ""
} | tee -a "$REPORT"

# Concurrent Load Test
if command -v ab > /dev/null 2>&1; then
    echo -e "${BLUE}⚡ Concurrent Load Test${NC}"
    echo "Testing with 1000 requests, 50 concurrent..."
    {
        echo "Concurrent Load Test"
        echo "--------------------"
        ab -n 1000 -c 50 "http://localhost:8080/health" 2>&1 | grep -A 20 "Requests per second"
        echo ""
    } | tee -a "$REPORT"
else
    echo -e "${YELLOW}⚠️  Apache Bench (ab) not installed, skipping concurrent test${NC}"
fi

# Instance Health
echo -e "${BLUE}📡 Instance Status${NC}"
{
    echo "Instance Status"
    echo "---------------"
    instances=$(curl -s http://localhost:8080/instances)
    instance_count=$(echo "$instances" | grep -o '"url"' | wc -l)
    
    echo "Total healthy instances: $instance_count"
    echo ""
    
    echo "Top 10 fastest instances:"
    echo "$instances" | jq -r '.[] | "\(.response_time_ms)ms - \(.url)"' 2>/dev/null | sort -n | head -10 || echo "jq not installed, cannot parse JSON"
    echo ""
} | tee -a "$REPORT"

# System Info
echo -e "${BLUE}💻 System Information${NC}"
{
    echo "System Information"
    echo "------------------"
    echo "CPU: $(grep "model name" /proc/cpuinfo | head -1 | cut -d: -f2 | xargs)"
    echo "Cores: $(nproc)"
    echo "RAM: $(free -h | awk '/^Mem:/ {print $2}')"
    echo "Disk: $(df -h . | awk 'NR==2 {print $4 " free"}')"
    echo ""
} | tee -a "$REPORT"

# Summary
echo -e "${GREEN}"
echo "╔══════════════════════════════════════════════╗"
echo "║            ✅ Benchmark Complete             ║"
echo "╚══════════════════════════════════════════════╝"
echo -e "${NC}"
echo ""
echo "Full report saved to: $REPORT"
echo ""
echo "To install missing tools:"
echo "  wrk: git clone https://github.com/wg/wrk && cd wrk && make"
echo "  ab: sudo apt install apache2-utils"
echo "  jq: sudo apt install jq"
echo ""

# BeamXNG Benchmarks

This directory contains benchmark scripts to test BeamXNG performance.

## Quick Benchmark

Fast 30-second performance check:

```bash
chmod +x quick-bench.sh
./quick-bench.sh
```

Tests:
- Binary size
- Memory usage
- Health endpoint response
- Search endpoint latency
- Instance count

## Full Benchmark Suite

Comprehensive performance analysis:

```bash
chmod +x full-bench.sh
./full-bench.sh
```

Tests:
- Binary analysis
- Memory profiling
- Load testing (wrk)
- Concurrent requests (ab)
- Response time statistics
- Instance health status
- System information

Results saved to `benchmark-results/report_TIMESTAMP.txt`

## Prerequisites

### Required
- BeamXNG running on localhost:8080
- curl

### Optional (for full suite)
- **wrk**: HTTP benchmarking tool
  ```bash
  git clone https://github.com/wg/wrk
  cd wrk && make
  sudo cp wrk /usr/local/bin/
  ```

- **Apache Bench (ab)**: Concurrent load testing
  ```bash
  sudo apt install apache2-utils  # Debian/Ubuntu
  sudo dnf install httpd-tools     # Fedora
  ```

- **jq**: JSON parsing
  ```bash
  sudo apt install jq
  ```

## Expected Results

### Quick Bench
```
Binary Size: ~5.1 MB
Memory: ~8 MB RSS
Health Latency: <5ms
Search Latency: 200-500ms
Instances: 80-100+
```

### Full Bench
```
Throughput: 10,000+ req/s (health)
Throughput: 300+ req/s (search)
Concurrent: 500+ users
CPU: <1% idle, <15% under load
```

## Custom Benchmarks

### Manual Testing

```bash
# Quick response test
time curl -s "http://localhost:8080/search?q=test&format=json" > /dev/null

# Load test with wrk
wrk -t4 -c100 -d30s http://localhost:8080/health

# Concurrent with ab
ab -n 10000 -c 100 http://localhost:8080/health
```

### Memory Monitoring

```bash
# Watch memory usage
watch -n 1 'ps aux | grep beamxng'

# Detailed memory profile
valgrind --tool=massif ./target/release/beamxng
```

### CPU Profiling

```bash
# Monitor CPU
top -p $(pgrep beamxng)

# Profile with perf
perf record -g ./target/release/beamxng
perf report
```

## Benchmark Comparison

See `../BENCHMARKS.md` for:
- Detailed performance data
- Comparison with alternatives
- Real-world scenarios
- Optimization analysis
- Historical benchmarks

## Troubleshooting

### "BeamXNG not running"
```bash
# Start BeamXNG first
cd .. && cargo build --release
./target/release/beamxng
```

### "wrk: command not found"
```bash
# Install wrk
git clone https://github.com/wg/wrk
cd wrk && make
```

### "Permission denied"
```bash
# Make scripts executable
chmod +x *.sh
```

## Contributing Benchmarks

Have a useful benchmark? Add it and submit a PR!

Guidelines:
- Clear documentation
- Reproducible results
- Minimal dependencies
- Cross-platform when possible

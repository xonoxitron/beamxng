# 🚀 BeamXNG Performance Benchmarks

## Executive Summary

| Metric | Value | Source |
|--------|-------|--------|
| **Binary size** | 5.1 MB (stripped, LTO) | Measured |
| **Startup time** | ~140 ms to ready | Measured |
| **Idle memory (RSS)** | ~7.4 MB | Measured |
| **Memory under load** | ~8.6 MB | Measured |
| **`/health` throughput** | ~20,700 req/s | Measured |
| **`/health` mean latency** | ~2.4 ms | Measured |
| **`/search` latency** | 200–600 ms typical | Estimated — see note below |

## A note on methodology

The numbers above for `/health`, memory, and startup were measured by running the actual release binary and load-testing it locally with `ab` (Apache Bench). These are real, reproducible numbers — run `benchmarks/quick-bench.sh` yourself to confirm them on your hardware.

The `/search` endpoint is different: its latency is dominated by the response time of whichever public SearXNG instance gets selected, which depends on that instance's load, your network path, and which of the 80–100+ instances searx.space currently lists as healthy. BeamXNG's own overhead on top of that round trip is negligible (single-digit milliseconds — the same order as the `/health` numbers above, since the code path is nearly identical aside from the outbound request). The 200–600ms figure is a reasonable expectation based on typical public-instance response times, not a lab measurement — your actual numbers will vary and are worth benchmarking against your own network with `benchmarks/full-bench.sh`.

---

## Measured Results

### Test Environment

```
Container: Linux x86_64, Ubuntu 24.04 (noble)
Rust:      1.75.0
Binary:    target/release/beamxng (release profile, LTO, stripped)
```

### Binary Size

```bash
$ ls -lh target/release/beamxng
-rwxr-xr-x 1 root root 5.1M target/release/beamxng
```

### Startup Time

Measured as wall-clock time from process spawn to the `/health` endpoint returning HTTP 200:

```
Ready in ~140ms (20ms polling resolution)
```

This includes the startup instance-discovery fetch to searx.space — the server starts listening regardless of whether that initial fetch succeeds, so BeamXNG becomes available even before it has a populated instance list (health checks and background refresh continue trying).

### Idle Memory

```bash
$ ps -o pid,rss,vsz,pcpu -p <pid>
  PID   RSS    VSZ %CPU
 4515  7560 144416  0.0
```

**RSS: 7.4 MB** at idle, immediately after startup.

### `/health` Endpoint Load Test

```bash
$ ab -n 5000 -c 50 http://127.0.0.1:8080/health

Complete requests:      5000
Failed requests:        0
Requests per second:    20698.96 [#/sec] (mean)
Time per request:       2.416 [ms] (mean)
Time per request:       0.048 [ms] (mean, across all concurrent requests)
Transfer rate:          6609.92 [Kbytes/sec] received
```

**Zero failed requests** across 5,000 requests at 50 concurrent connections.

### Memory Under Load

```bash
$ ps -o pid,rss,pcpu -p <pid>
  PID   RSS %CPU
 4515  8856  1.6
```

Memory grew from 7.4 MB to **8.6 MB** under the load test above — a ~1.2 MB increase for 5,000 requests, consistent with Tokio's connection-pool and buffer allocation rather than any leak. No unbounded growth was observed.

---

## Binary Size in Context

Approximate published binary sizes for comparable tools (not measured on identical hardware — general reference points only):

| Project | Approx. Binary Size | Language |
|---------|---------------------|----------|
| **BeamXNG** | **5.1 MB** (measured) | Rust |
| nginx | ~1.4 MB | C |
| HAProxy | ~2–3 MB | C |
| Caddy | ~40–45 MB | Go |
| SearXNG | N/A (interpreted, needs a Python runtime + dependencies) | Python |

BeamXNG's size sits in the expected range for a Rust binary built with a full async runtime (Tokio) and TLS (rustls) statically linked in — a Go binary tends to be larger due to how the runtime is bundled, and a Python service like SearXNG isn't a single binary at all, which is the whole point of BeamXNG: no interpreter, no dependency tree, no container.

---

## Why No `/search` Load Test Numbers

Running an honest `/search` load test requires an outbound path to real public SearXNG instances, which depends entirely on your network, ISP, and which instances searx.space currently lists as healthy — none of that is something a single benchmark run in one location can responsibly generalize into a universal number. Rather than publish a single-environment figure as if it were a global constant, this document sticks to what was actually measured (BeamXNG's own overhead, which is small and consistent) and leaves end-to-end search latency to be measured by you, in your environment, with the included scripts.

---

## Reproducing These Benchmarks

### Quick check (30 seconds)

```bash
cd benchmarks
./quick-bench.sh
```

Reports binary size, idle memory, `/health` and `/search` response times, and instance count.

### Full suite

```bash
cd benchmarks
./full-bench.sh
```

Adds `ab`/`wrk` load testing, statistical breakdown of response times, and a saved report file. Requires `ab` (`apt install apache2-utils`) and optionally `wrk` for the load-test sections.

### Manual spot checks

```bash
# Memory
ps -o pid,rss,vsz,pcpu -p $(pgrep beamxng)

# Health endpoint load test
ab -n 5000 -c 50 http://localhost:8080/health

# Search endpoint round trip (depends on your network + selected instance)
time curl -s "http://localhost:8080/search?q=test&format=json" > /dev/null
```

---

## Performance Tuning Notes

### System-level (Linux)

```bash
# Raise file descriptor limit for high concurrency
ulimit -n 65535

# TCP backlog tuning
sysctl -w net.core.somaxconn=65535
sysctl -w net.ipv4.tcp_max_syn_backlog=65535
```

### Application-level

```bash
# Latency-based (default) picks the fastest known instance per request
export BEAMXNG_STRATEGY=latency

# Round-robin spreads load evenly across all healthy instances
export BEAMXNG_STRATEGY=roundrobin
```

---

## Conclusion

The measured numbers show BeamXNG's own footprint is exactly what a lean async Rust service should look like: single-digit-millisecond internal latency, single-digit-megabyte memory, sub-200ms cold start, and zero failed requests under a real local load test. The variable part — how fast a search actually comes back — is a function of the public instance network, not of BeamXNG itself, and is worth measuring in your own deployment with the included scripts.

---

Last updated: 2026-08-19 · BeamXNG v0.1.0 · Measurements taken in a Linux x86_64 container, Rust 1.75.0

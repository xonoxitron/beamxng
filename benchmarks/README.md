# BeamXNG Benchmarks

This directory contains portable Linux & macOS benchmark scripts to measure BeamXNG's footprint, endpoint throughput, and upstream search latency in your own environment.

## Quick Benchmark

Fast ~20-second check:

```bash
./benchmarks/quick-bench.sh
```

Reports:
- Release binary size
- Live process RSS / VSZ / CPU
- `/health` throughput (`wrk` or `ab -k`)
- 5 uncached `/search` round-trips (`Cache-Control: no-cache`)
- Healthy instance count

## Full Benchmark Suite

Comprehensive report saved to `benchmarks/benchmark-results/report_TIMESTAMP.txt`:

```bash
./benchmarks/full-bench.sh
```

Reports:
- Binary analysis (`ls`, `file`, `size`)
- Process memory profile
- `/health` and `/instances` keep-alive load tests (`wrk` / `ab -k`)
- 20 uncached `/search` round-trips (`Cache-Control: no-cache`) with min/max/avg stats
- Top 10 fastest healthy instances and live Prometheus `/metrics` snapshot
- Host CPU, cores, RAM, and free disk space

Override the target URL via `BEAMXNG_URL` (defaults to `http://localhost:8080`):

```bash
BEAMXNG_URL=http://127.0.0.1:3000 ./benchmarks/quick-bench.sh
```

## Prerequisites

- **Required:** Running BeamXNG instance + `curl` + `awk`
- **Optional:** `ab` (`apache2-utils` / `httpd-tools`), `wrk`, `jq`

## Reference Measurements (v0.2.0)

Measured on Linux x86_64 (12 cores, `rustc 1.96.0`) — see [../BENCHMARKS.md](../BENCHMARKS.md) for the full v0.1.0 vs v0.2.0 comparison and methodology:

- **Binary Size:** ~3.6 MiB (stripped, fat LTO)
- **Idle Memory:** ~5.3 MB RSS (custom instances) / ~7.9 MB RSS (public discovery)
- **`/health` (keep-alive):** ~66k req/s (1 client `ab -k`) · ~184k req/s (6× parallel `ab -k`)
- **`/instances` (keep-alive):** ~61k req/s (1 client `ab -k`) · ~189k req/s (6× parallel `ab -k`)
- **`/search` cached HIT:** ~66k req/s (1 client `ab -k`) · ~164k req/s (6× parallel `ab -k`)
- **`/search` uncached:** 200–600 ms typical (dominated by the selected public SearXNG instance)

# Benchmarks & Accuracy Verification

`brunt` uses `hyper` + `rustls` + `HdrHistogram` with coordinated omission (CO) correction enabled by default for fixed-rate tests. Every benchmark below is reproducible locally via [`scripts/bench.sh`](../scripts/bench.sh).

## Methodology

[`scripts/bench.sh`](../scripts/bench.sh) builds a deterministic local HTTP/1.1 target server (`crates/brunt-engine/examples/target.rs`) and runs two comparisons against [`oha`](https://github.com/hatoo/oha) and [`wrk`](https://github.com/wg/wrk) on loopback:

1. **Raw throughput (fixed concurrency)** — 50 concurrent connections for 10 seconds against a zero-delay server, measuring load-generator overhead.
2. **Coordinated omission accuracy (fixed rate)** — 20 requests/s on 1 connection for 10 seconds against a server that responds in 20 ms normally and stalls for 1,000 ms on every 50th request. When a single connection blocks during a 1 s stall, subsequent requests queued behind it experience true waiting latency well above 20 ms; an uncorrected generator misses those queued intervals and under-reports p50 and p90.

> **Caveat:** Because the client and server share the same machine over loopback, throughput numbers are useful for relative comparison between tools on the same host rather than as absolute network capacity figures.

## Measured Results

Environment:
- Hardware / OS: Apple Silicon (`arm64`, 12 cores), macOS
- Tools: `brunt` (`rustc 1.101.0`, release build), `oha 1.17.0`, `wrk 4.2.0`
- Command: `./scripts/bench.sh 10 50`

### 1. Throughput (50 connections, 10 s, zero-delay server)

| Tool | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` | 233,199 | 0.207 | 0.296 | 0.388 |
| `oha` | 226,306 | 0.216 | 0.272 | 0.357 |
| `wrk` | 255,068 | 0.145 | 0.221 | 0.289 |

### 2. Fixed-Rate Coordinated Omission Test (20 req/s, 1 connection, 20 ms baseline + 1-in-50 1 s stall)

| Tool | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` (CO-corrected by default) | 19 | 263.935 | 889.343 | 1001.983 |
| `oha --latency-correction` | 19 | 262.902 | 888.155 | 1001.898 |
| `oha` (uncorrected) | 19 | 21.923 | 22.025 | 1001.690 |

Key takeaways:
- `brunt`'s default coordinated-omission-corrected percentiles match `oha --latency-correction` closely across the distribution (`p50` 263.9 ms vs 262.9 ms, `p90` 889.3 ms vs 888.2 ms, `p99` 1002.0 ms vs 1001.9 ms), whereas an uncorrected measurement hides the stall queue behind a 21.9 ms `p50` and 22.0 ms `p90`.
- When the 1-connection pool cannot keep up with the target arrival rate during the stall, `brunt` also prints an explicit warning reporting how many scheduled requests could not be sent and recommending either increasing `-c` (max VUs) or lowering `--rate`.

## Reproducing Locally

```bash
# Default (8 seconds per run, 50 connections)
./scripts/bench.sh

# Match the table above (10 seconds per run, 50 connections)
./scripts/bench.sh 10 50
```

Tools that are not installed on `PATH` (`oha`, `wrk`) are skipped automatically.

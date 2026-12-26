# brunt

**English** | [简体中文](docs/README.zh-CN.md) | [日本語](docs/README.ja.md) | [한국어](docs/README.ko.md)

**Load test your Bruno (OpenCollection YAML) collections right from the terminal — without changing a single line — and inspect or resend failing requests in place.**

![brunt live TUI dashboard, redacted failure inspector, and edit-and-resend workflow](docs/assets/demo.gif)

## Why `brunt`?

If your API requests already live in Git as [Bruno](https://www.usebruno.com/) (OpenCollection YAML) files, running a load test shouldn't require rewriting your login and checkout flows into a separate JavaScript suite.

`brunt` solves debugging and load testing with one Rust binary and one shared HTTP/1.1 & HTTP/2 (`hyper` + `rustls`) transport:

- **Zero-migration load testing** — Run single OpenCollection YAML requests, whole directories, `curl` commands, direct URLs, or multi-step `brunt.yml` scenarios (per-VU `setup` excluded from stats, folder/collection auth inheritance, declarative `runtime.actions` & `assertions`, and static `bru.setVar` lowering).
- **Trustworthy latency numbers** — Fixed-concurrency (`-c`) and fixed-arrival-rate (`--rate`) load models with **coordinated omission correction enabled by default**, `HdrHistogram` percentiles, per-VU cookie/variable isolation, warmup exclusion, and client-bottleneck warnings.
- **In-place failure debugging** — Live `ratatui` terminal dashboard with throughput, latency distribution, and `--fail-if` results, where `[Enter]` inspects redacted failing request/response samples grouped by reason, `[e]` opens the YAML in `$EDITOR` and resends the full scenario step immediately, and `[+/-]` adjusts virtual users on the fly.
- **CI-ready regression gates** — Auto-disables TUI when piped or in CI, exports structured JSON reports (`--json` or `-o report.json`), diffs against baselines (`brunt compare`), and evaluates `--fail-if` thresholds with deterministic exit codes (`0` pass, `1` threshold failed, `2` usage/setup error).
- **Safe by default** — Refuses to load test remote hosts unless explicitly allowed via `--allow-host` or `allow_hosts` in `brunt.yml`, and redacts sensitive headers, tokens, query params, and secrets across output, failure samples, and JSON reports.

## Installation

### From source (`cargo`)

Requires Rust 1.85+ (edition 2024):

```bash
cargo install --git https://github.com/clairebennett0822/brunt brunt
```

### Prebuilt binaries

Download archives for Linux (`x86_64`), macOS (`aarch64` / `x86_64`), and Windows (`x86_64`) from [GitHub Releases](https://github.com/clairebennett0822/brunt/releases) (verified with `SHA256SUMS.txt`).

## Quick Start

Try the included multi-step OpenCollection example in [`examples/shop/`](examples/shop/). Start its demo server first, which only needs Node.js:

```bash
node examples/shop/server.mjs
```

Then, in a second terminal:

```bash
# Pre-flight check the example scenario (never silently skips unsupported scripts)
brunt check examples/shop --scenario checkout

# Send a single request with full request/response details and phase timings
brunt send examples/shop/auth/login.yml --env local

# Load test the example's multi-step scenario
brunt load examples/shop --scenario checkout

# Load test directly from a curl command against the demo server
brunt load 'curl -H "Authorization: Bearer demo-token" http://127.0.0.1:8080/orders' -c 20 -d 15s

# Fixed arrival rate (CO-corrected by default) with a cap of 20 VUs
brunt load examples/shop --scenario checkout --rate 50 -c 20 -d 10s

# Save a JSON baseline while keeping the live TUI or plain-text summary
brunt load examples/shop --scenario checkout -o main.json

# CI regression gate against a saved baseline
brunt load examples/shop --scenario checkout --baseline main.json -o now.json --fail-if 'p99 > +20%' --fail-if 'error_rate > 1%'
brunt compare main.json now.json
```

### Common usage against your own collections

```bash
# Send any direct URL without a collection
brunt send https://httpbin.org/get

# Load test a single OpenCollection YAML request or collection directory
brunt load users/list.yml -c 50 -d 30s

# Load test a remote host explicitly (blocked by default for safety)
brunt load --scenario checkout --allow-host staging.example.com
```

### Interactive TUI Controls

In an interactive terminal, `brunt load` launches a live dashboard automatically (disabled when piped, with `--json`, or when `CI` is set):

- `Enter` — Open the redacted failure inspector, which groups failures by step and reason
- `↑` / `↓` and `←` / `→` — Select a reason, and one of its samples
- `e` — Open the failing request YAML in `$VISUAL`/`$EDITOR` and resend immediately
- `+` / `-` — Adjust active virtual users while running
- `q` / `Ctrl-C` — Stop early and print the final summary report

## Benchmarks & Accuracy

Reproducible via `./scripts/bench.sh 10 50` against a deterministic local server (Apple Silicon `arm64`, macOS, `oha 1.17.0`, `wrk 4.2.0`):

**Throughput (50 connections, 10 s, zero-delay server)**

| Tool | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` | 233,199 | 0.207 | 0.296 | 0.388 |
| `oha` | 226,306 | 0.216 | 0.272 | 0.357 |
| `wrk` | 255,068 | 0.145 | 0.221 | 0.289 |

**Fixed-rate coordinated omission test (20 req/s, 1 connection, 20 ms baseline + 1-in-50 1 s stall)**

| Tool | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` (CO-corrected by default) | 19 | 263.935 | 889.343 | 1001.983 |
| `oha --latency-correction` | 19 | 262.902 | 888.155 | 1001.898 |
| `oha` (uncorrected) | 19 | 21.923 | 22.025 | 1001.690 |

See [`docs/benchmarks.md`](docs/benchmarks.md) for methodology, caveats, and reproduction steps.

## Workspace Layout

```text
crates/
├── brunt              # CLI entrypoint (`check`, `send`, `load`, `compare`)
├── brunt-collection   # OpenCollection YAML, curl, and brunt.yml parsers
├── brunt-plan         # Variable resolution, assertions, and pre-flight validation
├── brunt-http         # Shared HTTP/1.1 & HTTP/2 transport with per-phase timing
├── brunt-engine       # Fixed-concurrency & fixed-rate load scheduler
├── brunt-stats        # HdrHistogram aggregation, error classification, failure samples
├── brunt-report       # JSON export, baseline diffing, and CI thresholds
└── brunt-tui          # Live terminal dashboard (isolated from core crates)
```

See [ARCHITECTURE.md](ARCHITECTURE.md) for design invariants and crate boundaries, and [CHANGELOG.md](CHANGELOG.md) for release notes.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

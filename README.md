# brunt

**Load test your Bruno (OpenCollection YAML) collections right from the terminal — without changing a single line — and inspect or resend failing requests in place.**

> **Status:** Early development (`v0.1.0-dev`). See the [Architecture](ARCHITECTURE.md) and open Issues for current progress.

## Why `brunt`?

If your API requests already live in Git as [Bruno](https://www.usebruno.com/) (OpenCollection YAML) files, running a quick load test shouldn't require rewriting your login and checkout flows into a separate JavaScript suite.

`brunt` aims to solve two problems with one binary and one shared HTTP transport:

1. **Zero-migration load testing** — Run single requests, directories, or multi-step scenarios (login once per VU, extract tokens, run assertions) directly from OpenCollection YAML or `curl`.
2. **Trustworthy numbers & in-place debugging** — Coordinated-omission-corrected latency percentiles (`HdrHistogram`), per-VU variable/cookie isolation, and a live terminal dashboard where you can inspect failing request/response samples, edit, and resend.

## Usage

```bash
# Send a single request with full request/response and phase timings
brunt send auth/login.yml --env staging

# Pre-flight check a collection for unsupported scripts or missing variables
brunt check collections/api/

# Load test a single request or directory
brunt load users/list.yml -c 50 -d 30s

# Load test a multi-step scenario defined in brunt.yml
brunt load --scenario checkout --allow-host staging.example.com

# Fixed rate instead of fixed concurrency, with at most 200 virtual users
brunt load users/list.yml --rate 500 -c 200

# CI regression gate against a saved baseline
brunt load --scenario checkout --json > main.json
brunt load --scenario checkout --baseline main.json --fail-if 'p99 > +20%'
brunt compare main.json now.json
```

In a terminal, `brunt load` shows a live dashboard: `Enter` inspects failures, `e` edits a failing request and sends it again, `+`/`-` change the virtual users, and `q` quits. If the output is piped, in CI, or with `--json`, it only prints the report.

## Workspace Layout

```text
crates/
├── brunt              # CLI entrypoint
├── brunt-collection   # OpenCollection YAML, curl, and brunt.yml parsers
├── brunt-plan         # Variable resolution, assertions, and pre-flight validation
├── brunt-http         # Shared HTTP/1.1 & HTTP/2 transport with per-phase timing
├── brunt-engine       # Fixed-concurrency & fixed-rate load scheduler
├── brunt-stats        # HdrHistogram aggregation, error classification, failure samples
├── brunt-report       # JSON export, baseline diffing, and CI thresholds
└── brunt-tui          # Live terminal dashboard (isolated from core crates)
```

See [ARCHITECTURE.md](ARCHITECTURE.md) for design invariants and crate boundaries.

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

`scripts/bench.sh` compares the load engine with [oha](https://github.com/hatoo/oha) and [wrk](https://github.com/wg/wrk), if they are installed, against a local server with known latency.

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

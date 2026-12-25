# Architecture

`brunt` is structured as a multi-crate Rust workspace with one hard invariant:

> **Single-request debugging (`brunt send`) and load testing (`brunt load`) MUST share the exact same HTTP sending crate (`brunt-http`).**

This guarantees that a request that succeeds during debugging behaves identically under load (same TLS stack, connection pooling, headers, cookie handling, and phase timing).

## Data Flow

```text
  OpenCollection YAML    curl command    brunt.yml / CLI flags
           \                  |                  /
            v                 v                 v
        [ brunt-collection ]  Parse inputs into a unified request model
                      |
                      v
        [    brunt-plan    ]  Compile execution plan (variables, actions,
                      |       assertions, pre-flight compatibility check)
             /--------+--------\
            v                   v
       Single Send      [ brunt-engine ]  VU lifecycle, fixed concurrency
            \                   |         or fixed rate (CO-corrected)
             \--------+--------/
                      v
        [    brunt-http    ]  Single shared transport (hyper + rustls,
                      |       connection reuse, per-phase timing)
                      v
        [    brunt-stats   ]  HdrHistogram merge, error taxonomy,
                      |       redacted failure sample buffer
             /--------+--------\
            v                   v
      [ brunt-tui ]      [ brunt-report ]
      Live dashboard     JSON report, baseline compare, exit codes
```

`brunt-http` depends on no other workspace crate. It defines the resolved `HttpRequest` it sends, and `brunt-plan` compiles templates, variables, and auth into that type.

## Crate Responsibilities

| Crate | Responsibility | GUI/TUI Deps |
| :--- | :--- | :--- |
| `brunt-collection` | Parses OpenCollection YAML, `curl` commands, and `brunt.yml` scenario configs into canonical Rust types. | None |
| `brunt-plan` | Resolves environment inheritance, variables, auth inheritance, declarative actions/assertions, and static `bru.setVar` patterns; fails fast on unsupported scripts. | None |
| `brunt-http` | Executes HTTP/1.1 & HTTP/2 requests over `hyper` + `rustls`, recording DNS, connect, TLS, TTFB, and total durations. | None |
| `brunt-engine` | Drives virtual users (VUs) with isolated variable/cookie state, warmup exclusion, `setup` phase exclusion, fixed-concurrency and fixed-rate scheduling with coordinated omission correction, and client-saturation detection. | None |
| `brunt-stats` | Aggregates latency histograms across workers, separates errors from success latency, classifies error causes, and retains redacted failure samples. | None |
| `brunt-report` | Emits human-readable text and JSON reports, compares runs against baselines, and evaluates `--fail-if` expressions for CI exit codes. | None |
| `brunt-tui` | Renders the live `ratatui` dashboard and interactive failure inspector (`[Enter]` inspect, `[e]` edit & resend, `[+/-]` adjust VUs). | `ratatui` |
| `brunt` | Thin CLI binary wiring subcommands (`send`, `load`, `check`, `compare`) and detecting TTY vs piped/CI output. | Via `brunt-tui` |

## Testing Strategy

- **Headless-first**: Only `brunt-tui` depends on `ratatui`; all protocol, planning, scheduling, and statistics logic is tested independently of a terminal.
- **Accuracy verification**: Load engine accuracy is verified against a deterministic local target server (known baseline latency plus periodic stalls) and compared reproducibly against `oha` and `wrk`.
- **Snapshot testing**: TUI layouts are verified against `ratatui`'s `TestBackend` with snapshot assertions.

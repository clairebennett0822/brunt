# Changelog

All notable changes to `brunt` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-27

### Fixed

- Detect single-file bundled OpenCollection manifests (`bundled: true` or top-level inline `items:`) and fail pre-flight with an actionable `unsupported_format` diagnostic instead of reporting an empty green check.
- Report `0.0%` instead of `100.0%` when `brunt check` discovers zero requests and fail pre-flight with an `empty_collection` error.

### Changed

- Distinguish requests blocked only by missing local/secret variables (`[VARS]` / `missing_variables`) from requests blocked by unsupported features (`[FAIL]` / `unsupported`) in `brunt check`, classify unsupported `{{$...}}` placeholders under `unsupported_dynamic_variable`, and print an actionable `--env` / `--var` hint when variables are missing.
- Document the supported OpenCollection HTTP subset, unsupported features, and single-request Quick Start workflow across `README.md` and translated READMEs.

## [0.1.0] - 2026-12-26

### Added

- **Collection & input parsers (`brunt-collection`)**:
  - OpenCollection YAML parser (`opencollection.yml`, `folder.yml`, request `.yml`, `environments/*.yml`) with collection/folder/request auth, header, and variable inheritance.
  - `curl` command parser supporting headers, cookies, basic auth, query/body/multipart flags, multi-line continuations, and quoting.
  - Optional `brunt.yml` scenario config (`setup`, `steps`, `load`, `fail_if`, `allow_hosts`).
  - Resilient handling for real-world Bruno OpenCollection exports (typed variable mappings, `extensions.ignore`, non-OpenCollection YAML skipping, and actionable legacy `.bru` guidance).
- **Execution planning & pre-flight checks (`brunt-plan`)**:
  - Variable template resolution, built-in Bruno dynamic placeholders (`{{$guid}}`, `{{$timestamp}}`, `{{$randomInt}}`, etc.), declarative `runtime.actions` & `assertions`, and static lowering for simple `bru.setVar` / `bru.setEnvVar` scripts.
  - Fail-fast `brunt check` diagnostics reporting unsupported scripts/features with file paths and line numbers.
- **Shared HTTP transport (`brunt-http`)**:
  - `hyper` + `rustls` HTTP/1.1 and HTTP/2 client shared identically by `brunt send` and `brunt load`.
  - Per-phase timings (DNS, TCP connect, TLS handshake, TTFB, total), per-session cookie jars, redirect limits, per-request timeout overrides, and remote-host allowlist enforcement.
- **Load engine & statistics (`brunt-engine`, `brunt-stats`)**:
  - Fixed-concurrency (`-c`) and fixed-arrival-rate (`--rate`) schedulers with coordinated omission correction enabled by default.
  - Per-VU variable/cookie isolation, `setup` exclusion, warmup exclusion, live VU scaling, client-bottleneck detection, and Windows high-resolution timer thread.
  - `HdrHistogram` latency aggregation (separating failures from success latency), structured error taxonomy, and secret-redacted failure sample buffers.
- **Live TUI & CLI (`brunt-tui`, `brunt-report`, `brunt`)**:
  - `ratatui` live dashboard with successful and failed requests per second, percentiles, latency by second and as a distribution, live `--fail-if` results, per-step table, `[Enter]` failure inspector that groups failures by step and reason, `[e]` edit-and-resend in `$EDITOR`, and `[+/-]` live VU adjustment.
  - Subcommands `brunt check`, `brunt send`, `brunt load` (including `-o/--output`, `--timeout`, `--connect-timeout`, `--max-redirects`, `--http1`/`--http2`, `--no-coordinated-omission`, `--show-secrets`), and `brunt compare`.
  - Structured JSON reports, baseline diffing, and `--fail-if` CI gates with deterministic exit codes (`0`, `1`, `2`).
- **Examples, benchmarks, and release tooling**:
  - Runnable multi-step example collection with a demo server in `examples/shop/`.
  - Script that records the README demo with VHS (`docs/assets/demo.tape`).
  - Reproducible benchmark harness (`scripts/bench.sh`) and documented results against `oha` and `wrk` (`docs/benchmarks.md`).
  - Cross-platform CI (`ubuntu-latest`, `macos-latest`, `windows-latest`, MSRV 1.85), release workflow, and Homebrew formula template.

[Unreleased]: https://github.com/clairebennett0822/brunt/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/clairebennett0822/brunt/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/clairebennett0822/brunt/releases/tag/v0.1.0

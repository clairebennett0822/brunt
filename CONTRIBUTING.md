# Contributing to `brunt`

Thank you for your interest in contributing to `brunt`!

## Getting Started

1. Ensure you have a recent Rust toolchain installed (MSRV `1.85`, Rust 2024 edition).
2. Clone the repository and run the test suite:
   ```bash
   cargo test --workspace
   ```
3. Pick an open issue (or open one first for larger changes) and create a focused branch:
   ```bash
   git checkout -b feat/short-description
   ```

## Engineering Guidelines

- **Respect crate boundaries**: Keep `brunt-tui` isolated; do not introduce terminal dependencies into core crates.
- **Single HTTP path**: All network requests must go through `brunt-http`.
- **Never silently skip unsupported features**: If an OpenCollection field or script is unsupported, surface an explicit diagnostic with file path and line number.
- **Keep PRs focused**: Prefer small, well-tested pull requests linked to an issue.
- **Clean checks before opening a PR**:
  ```bash
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```

## License

By contributing, you agree that your contributions will be dual-licensed under the MIT and Apache-2.0 licenses, as specified in `Cargo.toml`.

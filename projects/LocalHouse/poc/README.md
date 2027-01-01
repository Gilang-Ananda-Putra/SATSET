# LocalHouse Rust POC

This directory contains the Rust foundation and process-supervision proof of concept for LocalHouse.

## Current scope

- Axum API bound to `127.0.0.1:8787` only.
- Tokio-based bounded task admission and concurrency.
- Fixed worker executable. HTTP requests cannot choose arbitrary executable paths or shell commands.
- Cross-platform process-tree containment through `child-tree = 0.2.7`.
- Worker progress reported as JSON Lines.
- Job status and cancellation endpoints.
- Descendant-cleanup integration probes for cancellation, timeout, and normal parent exit.

## Security boundary

This is a development POC, not a deployable LAN server. It has no authentication, HTTPS, invitation flow, file upload, or authorization. It intentionally binds to loopback. Do not expose it to the LAN or public internet.

## Build and test

Rust toolchain is pinned in `rust-toolchain.toml`.

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

The GitHub Actions workflow runs build/lint/tests on Ubuntu, Windows, and macOS. The format check is temporarily non-blocking while the existing source is normalized; this does not mean formatting is approved.

## Process-tree containment

See [PROCESS_TREE_POC.md](docs/PROCESS_TREE_POC.md) for the backend guarantees and test plan.

The selected backend is stored in each job record. Do not assume all operating systems offer identical guarantees:
- Windows: Job Object.
- Linux: delegated cgroup v2 when available; otherwise process group.
- macOS: process group.

A process group can be escaped by a descendant that deliberately creates a new session/process group. Linux cgroup containment also documents an early-spawn race. Production requirements must account for those limits.

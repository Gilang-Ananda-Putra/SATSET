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
cargo build --bins
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Build all binaries together. On Unix process-group fallback and macOS, the server expects `localhouse-process-guardian` alongside the worker fixture in the Cargo target output. Do not copy or deploy only the server executable.

The GitHub Actions workflow runs a blocking format check (`cargo fmt --all -- --check`), Clippy, and tests on Ubuntu, Windows, and macOS. A rustfmt difference fails the platform job.

## Resource enforcement

See [POC_P3_3_REPORT.md](docs/POC_P3_3_REPORT.md) for BestEffort/Strict enforcement modes, per-resource capability reporting, and the cross-platform capability matrix. BestEffort remains the default; Strict only releases a worker when all explicitly required resource limits are reported as applied.

Earlier phase reports:
- [POC_P3_1_REPORT.md](docs/POC_P3_1_REPORT.md)
- [POC_P3_2_REPORT.md](docs/POC_P3_2_REPORT.md)

## OS-level resource verification

See [POC_P3_4_REPORT.md](docs/POC_P3_4_REPORT.md) for opt-in memory and process-count quota probes. These tests are intentionally excluded from ordinary CI stress execution and must only run on disposable Linux/Windows hosts.

## Supervisor stress validation

See [POC_P3_6_REPORT.md](docs/POC_P3_6_REPORT.md) for cross-platform stress coverage. CI #173 verifies 16 MiB stdout and stderr streams in one job, queue-capacity recovery after cancellation, four concurrent shutdown callers, and shutdown deadline expiry with eventual cleanup. The deadline test does not implement or prove a second hard-kill escalation stage.

P3.7 adds a deadline-expiry integration test: after a grandchild is confirmed running, `shutdown(Duration::ZERO)` returns a deadline error to the caller while the job task continues `ProcessTree::close()`; the grandchild marker remains absent. This passed on Ubuntu, macOS, and Windows in CI #177. See [POC_P3_7_REPORT.md](docs/POC_P3_7_REPORT.md). The test does not claim cleanup of descendants that escaped a process-group backend.

## Process-tree containment

See [PROCESS_TREE_POC.md](docs/PROCESS_TREE_POC.md) for the backend guarantees and test plan.

The selected backend is stored in each job record. Do not assume all operating systems offer identical guarantees:
- Windows: Job Object.
- Linux: delegated cgroup v2 when available; otherwise process group.
- macOS: process group.

A process group can be escaped by a descendant that deliberately creates a new session/process group. Linux cgroup containment also documents an early-spawn race. Production requirements must account for those limits.

## Crash recovery roadmap

See [POC_P3_5_REPORT.md](docs/POC_P3_5_REPORT.md) for crash recovery status. P3.5.1 task-abort cleanup, P3.5.2 Unix process-group guardian lease, P3.5.3 forced supervisor-owner exit, and P3.5.4 forced Axum server exit with an in-flight HTTP job are verified in GitHub Actions #113, #133, #139, and #144. P3.5.5 concurrent job-isolation and repeated server-crash tests passed on Ubuntu, macOS, and Windows in CI #150. Linux delegated-cgroup stale recovery also passed in dedicated CI #154: the runtime selected `linux_cgroup_v2` in a systemd delegated user scope with `cpu memory pids` controllers, selected one stale cgroup after owner termination, and prevented the grandchild marker. Concurrent/repeated delegated-cgroup owner-crash recovery passed the dedicated CI #161: four forced owner crashes across two rounds ran on `linux_cgroup_v2`, stale sweeps selected 2 and 4 cgroups, and no grandchild markers were written. The blocking rustfmt gate and cross-platform test matrix passed CI #168. Process-group fallback results are not a substitute.

# POC Report — Rust Foundation & Process Supervisor

## Objective

Validate the shape of a Rust-first LocalHouse backend using Axum + Tokio and prove the minimum process-supervision lifecycle without exposing arbitrary command execution.

## Implemented in source

- Axum HTTP server bound to loopback (127.0.0.1:8787).
- Health endpoint and job API.
- Fixed demo worker executable; API cannot select a path or pass arbitrary command arguments.
- Direct tokio::process::Command invocation without a shell.
- Bounded outstanding-job admission and semaphore-limited concurrent processes.
- In-memory job registry and progress updates from JSON Lines on stdout.
- Concurrent stderr draining.
- Queued/running cancellation, timeout, exit status handling, and graceful shutdown.
- Test cases for completion, progress, cancellation, queue capacity, timeout, and invalid parameters.

## Not implemented

- Authentication, invitations, HTTPS, LAN access, roles, SQLite persistence, upload, file storage, ALL24, FFmpeg, LibreOffice, OCR, and real conversion jobs.
- Process-tree termination via Unix process groups / Windows Job Objects.
- OS-level resource limits.

## Verification status

| Check | Status | Reason |
|---|---|---|
| Source files created | Done | Project files are present in this package |
| Rust compile | Not run | rustc/cargo not installed in authoring container |
| Toolchain install | Blocked | DNS resolution for sh.rustup.rs failed |
| Unit/integration tests | Not run | Requires Rust toolchain and Cargo dependency resolution |
| cargo fmt | Not run | Requires rustfmt |
| cargo clippy | Not run | Requires Clippy |
| Windows/Linux/macOS | Not run | Requires target-specific runners |

## Preliminary conclusion

The source POC demonstrates a plausible design for the Rust application core and a bounded child-process lifecycle. It is not a verified build and does not establish RAM/performance advantages. Compilation, tests, process-tree termination, and cross-platform verification remain mandatory before approving this architecture for production.

## Safety note

The prototype intentionally binds only to loopback and has no authentication or HTTPS. Do not expose it to a LAN or the public internet.

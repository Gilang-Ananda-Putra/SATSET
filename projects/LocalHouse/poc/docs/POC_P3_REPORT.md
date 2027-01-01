# POC-P3 — Resource Management & Supervisor Lifecycle

## Scope

POC-P3 adds bounded supervisor-side resource handling and graceful shutdown to the Rust POC. It does not yet provide OS-enforced CPU, RAM, disk, or network quotas.

## Implemented

- Supervisor admission freeze after shutdown begins.
- Graceful shutdown cancels active and queued jobs, then waits for terminal states and process-tree cleanup.
- Server handles Ctrl+C, drains HTTP requests through Axum graceful shutdown, then drains supervisor jobs with a 15-second deadline.
- Shutdown timeout exits non-zero rather than reporting successful shutdown.
- Resource policy exposes concurrency/outstanding job caps.
- Progress stdout parser caps each JSON line at 16 KiB and discards oversized lines without unbounded line allocation.
- Stderr is drained continuously into a fixed 4 KiB buffer; no unbounded stderr capture is retained.
- Added tests for shutdown of running/queued jobs, rejection of new work during shutdown, and resource policy defaults.

## Current defaults

| Resource | Default |
|---|---:|
| Concurrent jobs | 2 in server configuration |
| Outstanding jobs | 10 in server configuration |
| Progress JSON line | 16 KiB |
| Stderr reader buffer | 4 KiB |
| Retained stderr | 0 bytes |
| Job timeout | 30 seconds in server configuration |
| Graceful supervisor drain | 15 seconds |

The stderr byte limit is currently a policy/observability placeholder; the implementation drains stderr and does not retain it. It does not terminate a worker based on stderr volume.

## Lifecycle

1. Server stops accepting new HTTP requests via Axum graceful shutdown.
2. Supervisor marks itself as shutting down.
3. New job submissions return ShuttingDown.
4. Queued and running jobs receive cancellation.
5. Each running job closes its process tree using POC-P2 containment.
6. Supervisor waits for outstanding count to reach zero.
7. If the drain deadline expires, the server exits non-zero.

## Known limitations

- No OS-enforced CPU, memory, disk, I/O, or process-count limits.
- No persistent job journal or crash recovery after abrupt power loss.
- Tokio task panic/abort is not yet protected by an independent OS-level owner process.
- Unix process-group escape limitations from POC-P2 remain.
- Shutdown deadline currently returns an error but does not implement a second hard-kill escalation policy after deadline.
- The current server only handles Ctrl+C; service-manager termination signal coverage should be added per OS.
- No stress/benchmark test for sustained queue pressure or output floods.
- Rustfmt remains non-blocking in CI and must be normalized before release.

## Verification status

Source and tests have been pushed to SATSET. GitHub Actions is the source of truth for compile, Clippy, and test status. Do not mark POC-P3 passed until the latest commit's Windows, Linux, and macOS jobs all complete successfully.

## Next hardening candidates

1. Add OS-specific resource limits: Windows Job Object CPU/memory/process limits; Linux cgroup v2; macOS best-effort limits with explicit capability reporting.
2. Add independent supervisor guardian/recovery design for abrupt owner death.
3. Add stress tests for huge stdout/stderr, queue saturation, concurrent shutdown, and shutdown deadline expiry.
4. Add service-manager signal handling and lifecycle integration tests.

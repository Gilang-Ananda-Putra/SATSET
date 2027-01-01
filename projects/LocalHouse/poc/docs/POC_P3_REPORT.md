# POC-P3 — Resource Management & Supervisor Lifecycle

## Scope

POC-P3 adds bounded supervisor-side resource handling, output back-pressure protection, startup recovery hooks, and graceful shutdown to the Rust POC.

It does **not** yet provide portable, OS-enforced CPU and memory quotas on all three operating systems. The current resource guarantees are application-level admission/concurrency limits and bounded output handling.

## Implemented

- Supervisor admission freeze after shutdown begins.
- Graceful shutdown cancels active and queued jobs, then waits for terminal states and process-tree cleanup.
- Server handles Ctrl+C on all supported hosts and SIGTERM on Unix.
- Linux startup calls child-tree enable_subreaper() and sweep_stale_cgroups().
- Shutdown drains supervisor jobs with a 15-second deadline and exits non-zero on timeout.
- Resource policy exposes concurrency/outstanding job caps.
- Progress stdout parser reads in 4 KiB chunks and caps each JSON line at 16 KiB. Oversized lines are discarded until newline.
- Stderr is drained continuously using a fixed 4 KiB reader buffer.
- At most 256 KiB of stderr prefix is retained as a per-job diagnostic excerpt.
- Added output-flood fixture mode and an integration test writing 2 MiB to stdout and 2 MiB to stderr.
- Added tests for shutdown of running/queued jobs, rejection of new work during shutdown, and resource policy defaults.

## Current defaults

| Resource | Default |
|---|---:|
| Concurrent jobs | 2 in server configuration |
| Outstanding jobs | 10 in server configuration |
| Progress JSON line | 16 KiB |
| Stdout reader chunk | 4 KiB |
| Stderr reader buffer | 4 KiB |
| Retained stderr excerpt | 256 KiB |
| Job timeout | 30 seconds in server configuration |
| Graceful supervisor drain | 15 seconds |

The stderr limit controls retained diagnostic memory, not the total amount a worker may write. The stream continues to be drained so a full pipe cannot deadlock the child. A future policy may terminate a job after an output-volume threshold, but that behavior is not part of this POC.

## Lifecycle

1. Server stops accepting new HTTP requests through Axum graceful shutdown.
2. Supervisor marks itself as shutting down.
3. New job submissions return ShuttingDown and the API maps this to HTTP 503.
4. Queued and running jobs receive cancellation.
5. Each running job closes its process tree using POC-P2 containment.
6. Supervisor waits for outstanding count to reach zero.
7. If the drain deadline expires, the server exits non-zero.

On Linux, startup enables child-subreaper behavior and sweeps stale child-tree cgroups when supported. This only helps for matching PID/time namespaces and cgroup-managed trees. It is not a universal crash guardian.

## Resource enforcement boundary

| Resource | Windows | Linux | macOS |
|---|---|---|---|
| Concurrent jobs | Application semaphore | Application semaphore | Application semaphore |
| Outstanding queue | Application admission cap | Application admission cap | Application admission cap |
| Progress-line memory | Bounded parser | Bounded parser | Bounded parser |
| Retained stderr | 256 KiB/job | 256 KiB/job | 256 KiB/job |
| CPU quota | Not implemented | Not implemented | Not implemented |
| Memory quota | Not implemented | Not implemented | Not implemented |
| Process-count quota | Process tree containment only | Process tree containment only | Process tree containment only |
| Owner-crash recovery | Job Object kill-on-close if owner handle closes normally | Linux cgroup sweep + subreaper, subject to child-tree limitations | No independent guardian |

A semaphore limits the number of active jobs, not the CPU/RAM usage of each job. Do not describe it as a hard OS resource limit.

## Known limitations

- No OS-enforced CPU, memory, disk, I/O, or process-count quotas.
- No persistent job journal or crash recovery after abrupt power loss.
- Tokio task panic/abort is not yet protected by an independent guardian process.
- Unix process-group escape limitations from POC-P2 remain when cgroup fallback is used.
- Shutdown deadline currently returns an error but does not implement a second hard-kill escalation policy after deadline.
- Linux stale-cgroup sweep depends on host cgroup v2 configuration, permissions, and namespace visibility.
- Stress tests cover 2 MiB stdout/stderr streams, not sustained multi-gigabyte output or many concurrent users.
- Rustfmt remains non-blocking in CI and must be normalized before release.

## Verification

GitHub Actions is the source of truth for compile, Clippy, and integration tests. The latest P3 commit must pass Ubuntu, Windows, and macOS before POC-P3 is marked verified.

## Next hardening candidates

1. Add OS-specific CPU/memory/process quotas with runtime capability reporting: Windows Job Object extensions, Linux cgroup v2 controllers, and a documented macOS best-effort strategy.
2. Add an independent supervisor guardian/recovery design for abrupt owner death.
3. Add stress tests for huge output, queue saturation, concurrent shutdown, and shutdown deadline expiry.
4. Normalize rustfmt and make format validation blocking.

# POC-P3 — Resource Management & Supervisor Lifecycle

## Scope

POC-P3 adds bounded supervisor-side resource handling, output back-pressure protection, Linux cgroup quota support where available, startup recovery hooks, and graceful shutdown.

This is a development POC. It does not yet provide equivalent hard CPU/RAM quotas on all three operating systems, and the current Linux cgroup limits are applied immediately after spawn rather than before the first worker instruction.

## Implemented

- Supervisor admission freeze after shutdown begins.
- Graceful shutdown cancels active and queued jobs, then waits for terminal states and process-tree cleanup.
- Server handles Ctrl+C on all supported hosts and SIGTERM on Unix.
- Linux startup calls child-tree enable_subreaper() and sweep_stale_cgroups().
- Shutdown drains supervisor jobs with a 15-second deadline and exits non-zero on timeout.
- Resource policy exposes concurrency/outstanding-job caps and default per-job Linux cgroup values.
- Progress stdout parser reads in 4 KiB chunks and caps each JSON line at 16 KiB. Oversized lines are discarded until newline.
- Stderr is drained continuously using a fixed 4 KiB reader buffer.
- At most 256 KiB of stderr prefix is retained as a per-job diagnostic excerpt, with the decoded UTF-8 excerpt also truncated to the byte budget.
- Added output-flood fixture mode and an integration test writing 2 MiB to stdout and 2 MiB to stderr.
- Added cgroup-controller helper tests for complete and partial controller availability.
- Every job records a ResourceLimitInfo result so the UI/API can report the actual backend and whether the configured limits were applied.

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
| Linux cgroup memory.max | 1 GiB |
| Linux cgroup cpu.max | 200000 100000 (2 CPUs worth of quota per 100 ms period) |
| Linux cgroup pids.max | 64 |

## Resource enforcement by platform

| Resource | Windows | Linux | macOS |
|---|---|---|---|
| Job concurrency / queue | Application semaphore/admission | Application semaphore/admission | Application semaphore/admission |
| Progress-line memory | Bounded parser | Bounded parser | Bounded parser |
| Retained stderr | 256 KiB/job | 256 KiB/job | 256 KiB/job |
| CPU quota | Not implemented in POC | cgroup v2 cpu.max when delegated and writable | Not implemented in POC |
| Memory quota | Not implemented in POC | cgroup v2 memory.max when delegated and writable | Not implemented in POC |
| Process count | Process-tree containment only | cgroup v2 pids.max when delegated and writable | Process-tree containment only |
| Owner-crash recovery | Job Object kill-on-close if owner handle closes normally | child-tree stale-cgroup sweep + subreaper, subject to namespace/host limits | No independent guardian |

Linux quota setup is best-effort and reports each controller separately. When no delegated cgroup v2 is available, or a controller write is denied/missing, the job reports the process-group fallback or partial application. It must not claim that limits are active unless all writes succeeded.

**Timing limitation:** the worker process is spawned and moved into the child-tree cgroup before LocalHouse writes the limit files. This leaves a small interval in which the process may run before all limits are active. A production-grade design should configure resource controls before resuming/allowing worker execution, or use a launcher/guardian that can create the cgroup and set limits before exec.

POC-P3.1 now adds Windows nested Job Object limits and macOS RLIMIT_CPU. See docs/POC_P3_1_REPORT.md for exact semantics and remaining limitations. Windows nested-job assignment may be unavailable under restrictive host jobs; macOS RLIMIT_CPU is a cumulative CPU-time budget, not a throughput cap.

## Lifecycle

1. Server stops accepting new HTTP requests through Axum graceful shutdown.
2. Supervisor marks itself as shutting down.
3. New job submissions return ShuttingDown and the API maps this to HTTP 503.
4. Queued and running jobs receive cancellation.
5. Each running job closes its process tree using POC-P2 containment.
6. Supervisor waits for outstanding count to reach zero.
7. If the drain deadline expires, the server exits non-zero.

On Linux, startup enables child-subreaper behavior and sweeps stale child-tree cgroups when supported. This only helps for matching PID/time namespaces and cgroup-managed trees. It is not a universal crash guardian.

## Known limitations

- No persistent job journal or crash recovery after abrupt power loss.
- Tokio task panic/abort is not yet protected by an independent guardian process.
- Unix process-group escape limitations from POC-P2 remain when Linux cgroup fallback is used.
- The supervisor drain deadline bounds the caller's wait, not the lifetime of per-job cleanup. Cancellation invokes `ProcessTree::close()`; with pinned `child-tree` 0.2.7 this kills the backend-held tree before waiting for it to drain. P3.7 verifies that a grandchild is stopped even after a zero-deadline caller error. If tree cleanup itself fails, the job is marked `Failed`; there is no separate supervisor-level retry/recovery layer.
- Linux cgroup writes are post-spawn and depend on host delegation, enabled controllers, permissions, and namespace visibility.
- macOS aggregate memory and process-count quotas are not implemented; RLIMIT_CPU is a cumulative CPU-time budget rather than a CPU throughput cap.
- Windows native Job Object setup may fail when the host restricts nested jobs; the job report must be checked.
- P3.6 stress tests verify 16 MiB stdout and 16 MiB stderr streams in one job. Sustained multi-gigabyte output, longer-duration floods, and many concurrent users remain unverified.

## Verification

GitHub Actions is the source of truth for compile, blocking rustfmt, Clippy, and integration tests. P3.5's cross-platform lifecycle and cgroup crash-recovery evidence is recorded in [POC_P3_5_REPORT.md](POC_P3_5_REPORT.md); P3.6 supervisor stress evidence is recorded in [POC_P3_6_REPORT.md](POC_P3_6_REPORT.md); P3.7 deadline/process-tree cleanup evidence is recorded in [POC_P3_7_REPORT.md](POC_P3_7_REPORT.md). CI #173 passed P3.6 and CI #177 passed P3.7 format, Clippy, tests, and OS resource-stress jobs on Ubuntu, Windows, and macOS.

## Hardening status and remaining work

| Candidate | Status | Evidence |
|---|---|---|
| Production-required resource enforcement | Complete | P3.3 Strict worker-release gate |
| OS-specific resource-exhaustion tests | Complete within documented platform support | P3.4 report and Linux/Windows quota CI |
| Supervisor guardian and crash recovery | Complete within documented platform guarantees | P3.5 report, CI #150, #154, and #161 |
| Huge-output, queue, concurrent-shutdown, and deadline stress tests | Complete for the bounded scenarios listed in P3.6 | P3.6 report and CI #173 |
| Deadline expiry still closes a managed process tree | Complete for backend-held descendants | P3.7 report and CI #177 |
| Rust formatting normalization and blocking format gate | Complete | CI #168 and #173 |

### Remaining hardening candidates

- Add supervisor-level diagnostics/recovery for `ProcessTree::close()` failures, and test the process-group escape boundary where descendants can leave the backend's containment scope.
- Extend output stress beyond 16 MiB per stream and evaluate sustained output over longer durations.
- Test queue behavior under many concurrent clients and longer-running mixed workloads.
- Consider resource and lifecycle telemetry under sustained load before increasing production concurrency defaults.

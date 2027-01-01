# POC-P3.1 — Native OS Resource Enforcement

## Objective

Move from supervisor-side admission controls to operating-system enforcement. A job must not begin its actual workload until the platform resource setup has been attempted and its capability result recorded.

## Implemented

- Added a worker start gate using a private stdin release byte. The worker blocks before its workload until it receives the exact release byte.
- The supervisor establishes process-tree containment, configures supported native resource controls, records the result, and only then releases the worker.
- If the release channel fails, the supervisor closes the process tree and marks the job failed.
- The gate applies to demo, output-flood, and process-tree fixture modes.
- Windows: creates a per-job nested Job Object, configures job-wide committed-memory limit (1 GiB), CPU hard cap (50% of system CPU capacity), active-process limit (64), and assigns the waiting worker before release. The Job Object handle is retained for the worker lifetime and has kill-on-close enabled. Assignment can fail where nested jobs are restricted; this is reported and never represented as applied.
- Linux: writes cgroup v2 memory.max (1 GiB), cpu.max (2 CPUs worth of quota), and pids.max (64) before release when a delegated cgroup is available. Each controller is reported separately.
- macOS: sets RLIMIT_CPU to 60 seconds in the child pre-exec hook, before exec. This is a cumulative CPU-time budget inherited by descendants, not a CPU throughput cap.

## Enforcement status by platform

| Platform | Native mechanism | Enforced limits | Important gaps |
|---|---|---|---|
| Windows 8+ | Nested Job Object | 1 GiB job committed memory, 50% CPU hard cap, 64 active processes | Nested-job assignment may be blocked by an enclosing host job; capability result reports failure |
| Linux | Delegated cgroup v2 | 1 GiB memory, 2 CPU quota, 64 processes | Requires writable delegated controllers; child-tree cgroup containment has its documented spawn/escape limitations |
| macOS | POSIX RLIMIT_CPU | 60 seconds cumulative CPU time per process, inherited by descendants | No aggregate job memory quota or process-count quota in this backend; RLIMIT_CPU is not a CPU-rate cap |

## Start-gate boundary

The worker executable itself starts and waits on stdin before doing useful work. Linux cgroup and Windows Job Object controls are installed before the release byte. On macOS, RLIMIT_CPU is installed in pre_exec before the worker executable begins. The bootstrap supervisor/worker handshake is not a full suspended-process sandbox.

## Security and correctness notes

- Resource enforcement is not a complete security sandbox. It does not isolate filesystem access, network access, credentials, syscalls, or user identity.
- Windows Job Object CPU rate is a percentage of total system CPU capacity. The configured 50% hard cap is not equivalent to Linux's 2-core quota.
- Windows job-wide memory limit measures committed memory, not resident working set.
- macOS RLIMIT_CPU limits cumulative CPU seconds. It does not guarantee a maximum percentage of CPU usage over time.
- Linux cgroup controller writes are best-effort unless a future production-required policy is enabled. Partial controller application is surfaced explicitly.
- The Windows Job Object handle remains alive for the worker lifetime so kill-on-close does not terminate it prematurely.
- macOS RLIMIT_NPROC is intentionally not used because it is per real user and could affect unrelated processes.

## Verification

CI must compile, lint, and test on Ubuntu, Windows, and macOS. CI integration assertions validate each platform's capability report. Separate stress tests are still required to prove each OS rejects workloads that exceed the configured resource limits.

## Remaining work

1. Add a production-required enforcement mode that refuses to release a worker unless the selected platform's mandatory limits are all active.
2. Add resource-exhaustion fixtures: allocate memory above the limit, exceed process count, and run CPU-bound work beyond the configured budget.
3. Add Windows integration tests that verify job accounting and termination on memory/process/CPU limit violations.
4. Add Linux integration tests against a delegated cgroup v2 runner and verify actual controller values.
5. Add macOS tests proving RLIMIT_CPU delivery and explicitly document the absence of aggregate memory/process caps.
6. Add live resource usage telemetry and an operator-visible capability matrix.

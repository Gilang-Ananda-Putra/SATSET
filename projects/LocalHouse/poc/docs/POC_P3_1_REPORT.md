# POC-P3.1 — Native OS Resource Enforcement

## Objective

Move from supervisor-side admission controls to operating-system enforcement. A job must not begin its actual workload until the platform resource setup has been attempted and its capability result recorded.

## Implemented in the first P3.1 increment

- Added a worker start gate using a private stdin release byte.
- The supervisor spawns the worker with stdin piped and passes `--wait-for-release`.
- The worker blocks before entering its workload until it receives the exact release byte.
- The supervisor establishes process-tree containment, applies the existing Linux cgroup v2 controls, records the result, and only then releases the worker.
- If the release channel fails, the supervisor closes the process tree and marks the job failed.
- The gate applies to demo, output-flood, and process-tree fixture modes, so test workloads do not run ahead of resource setup.

## Enforcement status by platform

| Platform | Mechanism | P3.1 status |
|---|---|---|
| Linux | cgroup v2: memory.max, cpu.max, pids.max | Existing best-effort limits are now configured before fixture workload release |
| Windows | Job Object memory, CPU-rate and active-process limits | Not implemented yet |
| macOS | POSIX resource limits / documented capability boundary | Not implemented yet |

Linux controller availability remains dependent on delegated cgroup v2, enabled controllers, and permissions. The supervisor records partial or unavailable controller results; it does not report full application unless all three controller writes succeed.

## Important boundary

The worker executable itself starts and waits on stdin before doing useful work. This is a workload gate, not a fully suspended process. It avoids running the actual file-processing task before limits are applied, but the tiny bootstrap process can execute briefly before the controls are configured.

## Next increments

1. Windows: configure a dedicated nested Job Object for each worker and set job-wide memory, CPU hard-cap, and active-process limits before sending the release byte. Fail closed if nested job assignment or any required limit is rejected.
2. Linux: add an explicit required-enforcement mode for production jobs. If cgroup v2 or any required controller is unavailable, do not release the worker.
3. macOS: apply supported per-process rlimits before exec where appropriate, and clearly report that macOS does not provide a direct cgroup-equivalent per-job aggregate memory/CPU quota in this design.
4. Add resource-stress fixtures and integration tests that demonstrate actual enforcement, not merely successful API calls.
5. Expose effective limits and per-controller failures through job diagnostics.

## Verification

This increment must pass the LocalHouse Rust POC CI matrix on Ubuntu, Windows, and macOS. Passing compile/tests proves the start-gate lifecycle, not native enforcement on platforms whose backend is still marked unimplemented.

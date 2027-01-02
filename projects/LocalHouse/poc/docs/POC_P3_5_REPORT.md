# POC-P3.5: Crash Recovery & Supervisor Lifecycle Safety

## Status

**P3.5.1 and P3.5.2 implemented and verified in GitHub Actions. P3.5 is not complete.** The Unix process-group guardian, its pre-release handshake, lease-loss behavior, and task-abort behavior pass the current Ubuntu/macOS/Windows CI matrix. Forced termination of the entire LocalHouse server process has not yet been tested. Linux delegated-cgroup owner-crash recovery and Windows Job Object forced-owner-exit evidence also remain open.

P3.5 follows the P3 hardening candidate for independent supervisor guardian/recovery after P3.4 established OS resource-enforcement evidence.

## Objective

Prevent worker processes and descendants from being unintentionally left running when the LocalHouse server process exits abnormally, while preserving:

- the worker start gate;
- native resource setup and Strict-mode fail-closed behavior;
- per-job process-tree containment;
- accurate, platform-specific capability reporting;
- the rule that cleanup failure is never reported as successful cleanup.

Task abort and abrupt server-process exit are separate failure modes. They must have separate tests.

## Current platform behavior

| Platform/backend | Implemented owner-crash behavior | Remaining verification |
|---|---|---|
| Windows Job Object | Existing Job Object kill-on-close behavior remains the native mechanism. No Unix guardian is used. | Forced server-owner exit test is pending. |
| Linux delegated cgroup v2 | Existing cgroup resource enforcement and startup stale-cgroup sweep remain in place. P3.5.2 guardian is not used for this backend. | Verify recovery on a host with delegated cgroup v2; distinguish cgroup recovery from process-group fallback. |
| Linux process-group fallback | Per-job guardian joins the worker's process group, anchors its PGID, and kills the group when its private lease reaches EOF or receives unexpected input. | Forced server-owner exit test is pending. Descendants that leave the original group can escape. |
| macOS process group | Uses the same per-job guardian lease and process-group anchor as the Unix fallback. | Forced server-owner exit test is pending. Descendants that leave the original group can escape. |

The guardian does not make a process-group backend equivalent to a cgroup or Job Object. A descendant that deliberately creates a new session/process group may still escape a process-group-only recovery mechanism.

## Failure model

| Failure | Required behavior |
|---|---|
| Graceful server shutdown | Stop admission, cancel jobs, close each tree, then allow guardian processes to exit and be reaped. |
| Job task abort or panic while server remains alive | Dropping the guardian lease triggers group cleanup; the task-abort integration test checks that descendants do not survive to write their marker. |
| Abrupt server termination | Guardian lease EOF should trigger cleanup of the anchored process group. The full server-owner-exit scenario is not yet directly tested. |
| Guardian exits unexpectedly while server remains alive | Supervisor observes guardian exit, closes the worker tree, and marks the job Failed. |
| Guardian setup or readiness failure | The supervisor closes the worker release channel, cleans the process tree, records failure, and does not release the workload. |
| Server restart | Linux stale-cgroup startup recovery remains a separate mechanism and needs host-specific validation. |
| Host reboot or power loss | Kernel process teardown is relied upon; durable post-reboot job recovery is out of scope. |

## P3.5.2 implementation

### 1. Per-job Unix guardian

The implementation adds:

- `src/guardian.rs`: the `ProcessGroupGuardian` owner/lease wrapper.
- `src/bin/process-guardian.rs`: the small Unix guardian process.
- A Cargo binary target named `localhouse-process-guardian`.

For the `unix_process_group` containment backend, the supervisor launches one guardian for the worker process group. The guardian is deliberately an additional member of the worker's process group, not a separate-session daemon. Its live membership anchors the PGID while the lease is active.

The supervisor passes the worker PGID and a unique job UUID to the guardian. The guardian validates its actual process group and the job UUID, then writes this exact readiness format:

```text
LOCALHOUSE-PG-GUARDIAN/1 READY <pgid> <job_id>
```

The supervisor waits up to three seconds for the exact acknowledgement. The worker remains blocked on its existing stdin release gate until resource setup and guardian readiness have completed.

### 2. Lease behavior and identity boundary

The guardian receives a private stdin pipe as its lease. It accepts no executable paths, shell commands, network requests, or user-selected process identifiers.

- EOF, unexpected input, or a read error closes the lease.
- On lease loss, the guardian calls `kill(-pgid, SIGKILL)`, targeting the anchored process group including itself.
- Because the guardian remains a group member until it issues the kill, the PGID cannot disappear and be reused while the guardian is still waiting on that lease.
- The supervisor monitors the guardian process. Unexpected guardian exit causes the supervisor to close the worker process tree and report a failed job.
- Normal tree cleanup kills the guardian with the other group members; the supervisor then closes the lease and reaps the guardian child.

The anchor is a live process-group membership, not a long-lived PID/PGID registration database. The guardian must not act on a PGID after it has exited. This mechanism protects only the original process group: descendants that deliberately leave that group remain outside this guarantee.

### 3. Fail-closed integration

Guardian startup occurs after native resource-control setup but before the worker release byte.

If the guardian executable is missing, spawning fails, readiness times out, or the acknowledgement does not match the expected PGID/job UUID:

1. The supervisor closes the worker's release pipe.
2. The supervisor attempts to close the process tree.
3. The job is marked Failed.
4. The worker workload is not released.

The supervisor persists the native resource capability report before attempting guardian startup. This preserves diagnostic information when guardian setup fails.

Windows continues using Job Object ownership and kill-on-close behavior. Linux delegated cgroup v2 continues using its existing cgroup path and startup stale-cgroup sweep; the Unix process-group guardian is only used when the selected backend is `unix_process_group`.

### 4. Build requirements

Build all POC binaries together:

```bash
cargo build --bins
```

The server, worker fixture, and `localhouse-process-guardian` must be deployed from the same build output. On Unix process-group fallback/macOS, the supervisor locates the guardian executable beside the Cargo target binaries. Building only the server or only the integration-test target does not guarantee that the guardian executable is present.

## Verification

### Tests added

- `aborting_task_drops_process_tree_and_kills_descendants`: aborts the Tokio task owning the process-tree guard and checks that the grandchild does not write its delayed marker.
- `guardian_lease_eof_kills_worker_and_grandchild_process_group`: starts a worker and grandchild in one process group, starts the guardian in that same group, confirms readiness, closes the lease, and checks that the worker, guardian, and grandchild are terminated before the delayed marker can be written.

The second test verifies the guardian's lease-EOF behavior. It is not a substitute for forcibly terminating the complete LocalHouse server process.

### CI verification: run #113, P3.5.1

- Commit: `7070baab0975322c6710cf636e652fd66549e7b4`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53251315601
- Overall conclusion: `success`.
- Ubuntu, Windows, and macOS build/Clippy/test jobs passed.
- The task-abort integration test passed on all three operating-system runners.

### CI verification: run #133, P3.5.2

- Commit: `d4f3e67d7344745a77150c99c16f75c9065753d5`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53253224931
- Overall conclusion: `success`.
- Ubuntu: Clippy passed; 18 integration tests passed, including task-abort and guardian lease-EOF tests.
- macOS: Clippy passed; 19 integration tests passed, including task-abort and guardian lease-EOF tests.
- Windows: Clippy passed; 18 integration tests passed. The Unix-only lease-EOF integration test is not compiled on Windows; the task-abort test passed.
- Windows Job Object memory quota stress test: passed.
- Windows Job Object active-process quota stress test: passed.
- Linux cgroup stress job: both test functions passed with explicit safe SKIP messages because the GitHub-hosted runner did not provide delegated cgroup v2. Strict mode kept the worker gated. This is not proof of Linux quota exhaustion or cgroup owner-crash recovery.

The workflow's `cargo fmt --all -- --check` step remains non-blocking. Its success state must not be interpreted as a clean formatting pass.

## Acceptance criteria

- [x] Task-abort cleanup has an integration test distinct from owner-process crash tests (CI #113, all three OS runners).
- [x] Unix guardian readiness is acknowledged before the worker release byte.
- [x] Guardian readiness validates the expected PGID and unique job UUID.
- [x] Guardian membership anchors the process group while the lease is active.
- [x] Guardian setup failure keeps the worker gated and records a failed job.
- [x] Unexpected guardian exit is monitored and causes supervisor tree cleanup.
- [x] Linux process-group fallback and macOS process-group lease-EOF tests pass on their respective CI runners (CI #133).
- [x] Existing Windows Job Object stress probes still pass (CI #133).
- [ ] Force-terminate the whole LocalHouse server after worker release and verify Linux process-group guardian cleanup.
- [ ] Force-terminate the whole LocalHouse server after worker release and verify macOS process-group guardian cleanup.
- [ ] Verify Windows Job Object kill-on-close behavior with a forced server-owner exit test.
- [ ] Verify Linux delegated-cgroup stale recovery on a host with delegated cgroup v2.
- [ ] Verify guardian/task cleanup behavior under concurrent jobs and repeated abrupt exits.
- [ ] Make rustfmt a blocking CI gate after the existing source formatting is normalized.

## Explicit non-goals

- Turning process-tree containment into a complete security sandbox.
- Preventing a privileged or deliberately escaping descendant from leaving a process group.
- Guaranteeing cleanup after host power loss or kernel failure.
- Claiming equivalent memory, CPU, or process-count enforcement across operating systems.
- Replacing the existing Strict resource worker-release gate.

## Next implementation step: P3.5.3

P3.5.1 and P3.5.2 are complete as implemented and CI-verified slices. The next slice is forced owner-process-exit verification:

1. Launch a disposable LocalHouse server process.
2. Submit a worker with a delayed descendant marker.
3. Wait until the worker confirms the descendant is active.
4. Terminate the server process without graceful shutdown.
5. Verify the guardian or native OS backend stops the worker tree before the marker is written.
6. Repeat for each platform/backend and record separate evidence.

Linux delegated-cgroup recovery requires a separate delegated-cgroup host test and must not be conflated with process-group guardian verification. Do not mark P3.5 complete until the remaining acceptance criteria have explicit results.

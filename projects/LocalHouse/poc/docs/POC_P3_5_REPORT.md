# POC-P3.5: Crash Recovery & Supervisor Lifecycle Safety

## Status

**P3.5.1 through P3.5.4 implemented and verified in GitHub Actions. P3.5 is not fully complete.** Task abort, Unix guardian lease behavior, forced termination of a process hosting `ProcessSupervisor`, and forced termination of the actual Axum `localhouse-server` process with an in-flight HTTP-submitted worker now pass on Ubuntu/macOS/Windows runners. Linux delegated-cgroup owner-crash recovery and concurrent/repeated crash testing remain open.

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
| Windows Job Object | Existing Job Object kill-on-close behavior remains the native mechanism. No Unix guardian is used. Forced supervisor-owner and Axum server process termination with an active HTTP job passed (CI #139 and #144). | Concurrent/repeated owner-crash tests remain open. |
| Linux delegated cgroup v2 | Existing cgroup resource enforcement and startup stale-cgroup sweep remain in place. P3.5.2 guardian is not used for this backend. The Axum test uses a safe cancellation path if this backend is selected. | Verify recovery on a host with delegated cgroup v2; distinguish cgroup recovery from process-group fallback. |
| Linux process-group fallback | Per-job guardian joins the worker's process group, anchors its PGID, and kills the group when its private lease reaches EOF or receives unexpected input. Forced supervisor-owner and Axum server process termination with an active HTTP job passed on the hosted process-group fallback runner (CI #139 and #144). | Concurrent/repeated crash tests remain open. Descendants that leave the original group can escape. |
| macOS process group | Uses the same per-job guardian lease and process-group anchor as the Unix fallback. Forced supervisor-owner and Axum server process termination with an active HTTP job passed (CI #139 and #144). | Concurrent/repeated crash tests remain open. Descendants that leave the original group can escape. |

The guardian does not make a process-group backend equivalent to a cgroup or Job Object. A descendant that deliberately creates a new session/process group may still escape a process-group-only recovery mechanism.

## Failure model

| Failure | Required behavior |
|---|---|
| Graceful server shutdown | Stop admission, cancel jobs, close each tree, then allow guardian processes to exit and be reaped. |
| Job task abort or panic while server remains alive | Dropping the guardian lease triggers group cleanup; the task-abort integration test checks that descendants do not survive to write their marker. |
| Abrupt supervisor-owner termination | The forced owner fixture terminates the process that owns `ProcessSupervisor`; guardian lease EOF or Job Object handle close must stop the worker tree. This passed in CI #139 on the process-group backends and Windows. The Axum server executable itself is not yet the fixture. |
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

## P3.5.4: Axum server owner-crash test path

The actual server entry point supports two test-only environment settings:

- `LOCALHOUSE_BIND_ADDR`: overrides the listen address only when the parsed address is loopback. Non-loopback addresses are rejected.
- `LOCALHOUSE_ENABLE_TEST_ENDPOINTS=1`: mounts `POST /jobs/test-tree`. This route is not mounted during normal runs.

The integration test starts the `localhouse-server` binary on an ephemeral loopback port, waits for `GET /health`, submits a tree probe through HTTP, and polls `GET /jobs/{id}` until the worker reports that its grandchild is active. The test then terminates the actual server process without graceful shutdown and checks that the grandchild's delayed marker is not written.

On a Linux host selecting delegated cgroup v2, the test cancels the job normally and reports a safe skip rather than intentionally orphaning a cgroup-managed worker. That branch does not establish cgroup crash-recovery behavior. The hosted CI Linux runner used the process-group fallback path; delegated-cgroup recovery still needs a separately delegated host.

## Verification

### Tests added

- `aborting_task_drops_process_tree_and_kills_descendants`: aborts the Tokio task owning the process-tree guard and checks that the grandchild does not write its delayed marker.
- `guardian_lease_eof_kills_worker_and_grandchild_process_group`: starts a worker and grandchild in one process group, starts the guardian in that same group, confirms readiness, closes the lease, and checks that the worker, guardian, and grandchild are terminated before the delayed marker can be written.
- `abrupt_owner_process_exit_stops_worker_and_grandchild`: starts the dedicated `localhouse-owner-crash-fixture`, waits until its `ProcessSupervisor` reports an active grandchild, then forcibly terminates the owner process. The test verifies that the delayed grandchild marker is not written on Linux process-group fallback, macOS process group, and Windows Job Object.
- If a Linux host selects delegated cgroup v2 instead of process-group fallback, the fixture uses a bounded safe-skip path and cleans up normally. That branch is not counted as cgroup crash-recovery evidence.

The P3.5.3 forced-owner test verifies the process that owns the `ProcessSupervisor` instance and its native backend handles. P3.5.4 separately launches and forcibly terminates the actual Axum `localhouse-server` executable through an active HTTP job.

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

### CI verification: run #139, P3.5.3

- Commit: `ebfd28a61821ba5a1d8a8d1871cc100a4af7935e`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53253783685
- Overall conclusion: `success`; all five workflow jobs passed.
- Ubuntu: Clippy passed; 19 integration tests passed, including `abrupt_owner_process_exit_stops_worker_and_grandchild`. The hosted runner selected Linux process-group fallback, so this verifies the guardian owner-lease path, not delegated cgroup recovery.
- macOS: Clippy passed; 20 integration tests passed, including forced owner termination, task abort, and guardian lease-EOF.
- Windows: Clippy passed; 19 integration tests passed, including forced owner termination while the Windows Job Object handle was owned by the supervisor fixture.
- Windows Job Object memory and active-process stress tests both passed.
- Linux delegated-cgroup memory and pids stress checks remained safe SKIPs because the hosted runner did not delegate cgroup v2 controllers. The worker remained gated.

The P3.5.3 forced-owner fixture process hosts `ProcessSupervisor` directly; P3.5.4 supplements it with a separate test that starts the actual Axum server and submits an in-flight job over HTTP.

### CI verification: run #144, P3.5.4

- Commit: `2e57a2c7023c085f49f30e4952e23022c9c56395`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53254139076
- Overall conclusion: `success`; all five workflow jobs passed.
- Ubuntu: Clippy passed; 20 integration tests passed, including abrupt Axum server termination with an active HTTP-submitted worker.
- macOS: Clippy passed; 21 integration tests passed, including the Axum server crash test, task-abort, and guardian lease-EOF tests.
- Windows: Clippy passed; 20 integration tests passed, including Axum server termination with an active HTTP-submitted worker and Windows Job Object kill-on-close behavior.
- Windows Job Object memory and active-process stress tests both passed.
- Linux delegated-cgroup memory and pids stress checks remained safe SKIPs because the hosted runner did not delegate cgroup v2 controllers. The worker remained gated. The Axum crash test also contains a safe cancellation path if a Linux host selects delegated cgroup v2; that path is not evidence of cgroup crash recovery.

## Acceptance criteria

- [x] Task-abort cleanup has an integration test distinct from owner-process crash tests (CI #113, all three OS runners).
- [x] Unix guardian readiness is acknowledged before the worker release byte.
- [x] Guardian readiness validates the expected PGID and unique job UUID.
- [x] Guardian membership anchors the process group while the lease is active.
- [x] Guardian setup failure keeps the worker gated and records a failed job.
- [x] Unexpected guardian exit is monitored and causes supervisor tree cleanup.
- [x] Linux process-group fallback and macOS process-group lease-EOF tests pass on their respective CI runners (CI #133).
- [x] Existing Windows Job Object stress probes still pass (CI #133).
- [x] Forcibly terminate the process hosting `ProcessSupervisor` and verify Linux process-group guardian cleanup (CI #139).
- [x] Forcibly terminate the process hosting `ProcessSupervisor` and verify macOS process-group guardian cleanup (CI #139).
- [x] Verify Windows Job Object kill-on-close behavior with a forced supervisor-owner exit test (CI #139).
- [x] Exercise forced termination through the actual Axum `localhouse-server` executable with an in-flight HTTP job on Ubuntu process-group fallback, macOS process group, and Windows Job Object (CI #144).
- [ ] Verify Linux delegated-cgroup stale recovery on a host with delegated cgroup v2.
- [ ] Verify guardian/task cleanup behavior under concurrent jobs and repeated abrupt exits.
- [ ] Make rustfmt a blocking CI gate after the existing source formatting is normalized.

## Explicit non-goals

- Turning process-tree containment into a complete security sandbox.
- Preventing a privileged or deliberately escaping descendant from leaving a process group.
- Guaranteeing cleanup after host power loss or kernel failure.
- Claiming equivalent memory, CPU, or process-count enforcement across operating systems.
- Replacing the existing Strict resource worker-release gate.

## Next implementation step: P3.5.5

P3.5.1 through P3.5.4 are implemented and CI-verified. Remaining work:

1. Validate Linux delegated-cgroup stale recovery on a host that actually delegates cgroup v2 memory/pids controllers.
2. Add concurrent-job and repeated-crash tests to check that one guardian lease cannot affect another job.
3. Keep Linux process-group fallback evidence separate from Linux delegated-cgroup evidence.

Do not mark P3.5 complete until these remaining acceptance criteria have explicit results.

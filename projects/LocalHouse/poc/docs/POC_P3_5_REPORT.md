# POC-P3.5: Crash Recovery & Supervisor Lifecycle Safety

## Status

**P3.5 crash recovery and supervisor lifecycle acceptance is complete.** Fallback and Windows coverage passed in CI #150; single-owner delegated-cgroup recovery passed in CI #154; concurrent/repeated delegated-cgroup owner-crash recovery passed in CI #161; and the blocking `rustfmt` gate passed across Ubuntu, macOS, and Windows in CI #168.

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
| Windows Job Object | Existing Job Object kill-on-close behavior remains the native mechanism. No Unix guardian is used. Forced supervisor-owner and Axum server process termination with an active HTTP job passed (CI #139 and #144). Concurrent job isolation and repeated abrupt server-exit tests also passed (CI #150). | Delegated-cgroup verification does not apply to Windows. |
| Linux delegated cgroup v2 | Existing cgroup resource enforcement and startup stale-cgroup sweep remain in place. P3.5.2 guardian is not used for this backend. Single-owner stale recovery passed in CI #154. Concurrent/repeated owner crashes passed in CI #161: two owners per round, two rounds, backend `linux_cgroup_v2`, stale sweep selected 2 and 4 groups, and no grandchild markers were written. | Make the rustfmt CI gate blocking after source formatting is normalized. |
| Linux process-group fallback | Per-job guardian joins the worker's process group, anchors its PGID, and kills the group when its private lease reaches EOF or receives unexpected input. Forced owner/server crash tests (CI #139 and #144), concurrent job isolation, and repeated abrupt server exits (CI #150) passed on the hosted process-group fallback runner. | Delegated-cgroup behavior is separate. Descendants that leave the original group can escape. |
| macOS process group | Uses the same per-job guardian lease and process-group anchor as the Unix fallback. Forced owner/server crash tests (CI #139 and #144), concurrent job isolation, and repeated abrupt server exits (CI #150) passed. | Descendants that leave the original group can escape. |

The guardian does not make a process-group backend equivalent to a cgroup or Job Object. A descendant that deliberately creates a new session/process group may still escape a process-group-only recovery mechanism.

## Failure model

| Failure | Required behavior |
|---|---|
| Graceful server shutdown | Stop admission, cancel jobs, close each tree, then allow guardian processes to exit and be reaped. |
| Job task abort or panic while server remains alive | Dropping the guardian lease triggers group cleanup; the task-abort integration test checks that descendants do not survive to write their marker. |
| Abrupt supervisor-owner termination | The forced owner fixture terminates the process that owns `ProcessSupervisor`; guardian lease EOF or Job Object handle close must stop the worker tree. This passed in CI #139. P3.5.4 separately terminates the actual Axum server executable with an active HTTP-submitted job (CI #144); P3.5.5 adds concurrent/repeated server crash coverage (CI #150). |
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
- `opt_in_linux_cgroup_concurrent_repeated_owner_crashes_are_swept`: starts two cgroup-backed supervisor owners concurrently, forcibly terminates both, sweeps stale cgroups, and checks both delayed markers. It repeats the cycle twice (four forced owner crashes total) and rejects process-group fallback.
- If a Linux host selects delegated cgroup v2 instead of process-group fallback, the standard cross-platform fixture uses a bounded safe-skip path and cleans up normally. The separately opt-in delegated-cgroup tests require `linux_cgroup_v2` and do not accept fallback.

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

At the time of this historical CI run, the `cargo fmt --all -- --check` step was non-blocking. It was later made blocking after source normalization and passed in CI #168.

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

### CI verification: run #150, P3.5.5

- Commit: `67b2cc805c7949944c49c1995ed5787ef56a84b5`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53256642555
- Overall conclusion: `success`; all five workflow jobs passed.
- Ubuntu: Clippy passed; all test targets passed. The new recovery integration target reported three passing test functions, including concurrent cancellation and repeated server crashes. The opt-in delegated-cgroup recovery function returned its guarded SKIP because `LOCALHOUSE_RUN_CGROUP_RECOVERY` was not set.
- macOS: Clippy passed; all test targets passed. The two process-group recovery tests passed: concurrent cancellation isolation and repeated abrupt server exits.
- Windows: Clippy passed; all test targets passed. Windows Job Object memory and active-process stress tests also passed.
- Linux cgroup memory and pids stress jobs completed with safe SKIP messages because the GitHub-hosted runner had no delegated cgroup v2 controllers; the worker remained gated. These successful job conclusions do not count as cgroup enforcement or stale-recovery evidence.
- At the time of this historical run, the format audit was non-blocking. CI #168 later normalized all Rust sources and verified `cargo fmt --all -- --check` as a blocking gate.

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
- [x] Verify Linux delegated-cgroup stale recovery on a delegated user scope with `cpu memory pids` controllers (dedicated CI #154; one stale cgroup selected and grandchild marker prevented).
- [x] Verify per-job isolation under concurrent cancellation and repeated abrupt server exits on Linux process-group fallback, macOS process group, and Windows Job Object (CI #150).
- [x] Verify concurrent/repeated forced owner crashes on delegated cgroup v2 (CI #161; four forced owner crashes across two rounds, stale sweeps selected 2 and 4 cgroups, all grandchild markers absent).
- [x] Normalize Rust formatting across the 8 POC source/test files and make `cargo fmt --all -- --check` a blocking CI gate (CI #168; passed Ubuntu, macOS, and Windows).

## Explicit non-goals

- Turning process-tree containment into a complete security sandbox.
- Preventing a privileged or deliberately escaping descendant from leaving a process group.
- Guaranteeing cleanup after host power loss or kernel failure.
- Claiming equivalent memory, CPU, or process-count enforcement across operating systems.
- Replacing the existing Strict resource worker-release gate.

## P3.5.5: Concurrent Crash Recovery & Delegated-cgroup Validation

**Implementation status: fallback/Windows tests passed in CI #150; single-owner delegated-cgroup stale recovery passed in CI #154; concurrent/repeated delegated-cgroup owner-crash recovery passed in CI #161; blocking rustfmt validation passed in CI #168.**

### 1. Concurrent job isolation

A new integration test starts two HTTP-submitted jobs under the same Axum server, waits until both grandchildren are active, then cancels only the first job. It verifies that:

- the cancelled job's grandchild never writes its delayed marker;
- the concurrent sibling continues running and writes its own marker;
- the sibling can then be cancelled and reaped independently.

This checks per-job containment isolation at the actual supervisor/API boundary, rather than testing two guardian processes only in isolation.

### 2. Repeated abrupt server exits

A second integration test performs two consecutive crash rounds using fresh Axum server processes. The first round has two concurrent HTTP-submitted jobs; the second has one active job. On Linux process-group fallback, macOS process groups, and Windows Job Objects, each server is forcibly terminated and every delayed grandchild marker must remain absent.

If Linux selects delegated cgroup v2, the test cleans up jobs through normal cancellation and explicitly skips forced owner-crash claims. That backend requires the separate stale-cgroup test below.

### 3. Opt-in Linux delegated-cgroup stale recovery test

The owner-crash fixture accepts the flag --force-cgroup-owner-crash only when LOCALHOUSE_RUN_CGROUP_RECOVERY=1 is also present. The opt-in integration test:

1. starts a disposable supervisor owner and waits until its cgroup-backed worker and grandchild are active;
2. forcibly terminates the owner;
3. invokes child_tree::linux::sweep_stale_cgroups() from the restarted test process;
4. requires the sweep to select at least one stale cgroup;
5. verifies that the grandchild cannot write its delayed marker.

The single-owner test safely skips when the environment variable is absent. When opted in, it requires the `linux_cgroup_v2` backend; process-group fallback is a test failure. A normal GitHub-hosted runner without delegated cgroup v2 is not counted as cgroup recovery evidence.

Run the cgroup-specific test from this directory on a Linux host with a delegated cgroup v2 scope:

~~~bash
systemd-run --user --scope -p Delegate=yes env LOCALHOUSE_RUN_CGROUP_RECOVERY=1 cargo test --test recovery opt_in_linux_cgroup_owner_crash_recovery_is_swept_on_startup -- --exact --nocapture
~~~

The child-tree recovery function is designed to sweep cgroups left by dead owners and retries cleanup; it kills remaining members only when the recorded owner and current process share PID and time namespaces. See the [API documentation](https://docs.rs/child-tree/latest/child_tree/linux/fn.sweep_stale_cgroups.html).

### CI verification: run #154, delegated-cgroup stale recovery

- Commit: `1ba3b315f89b9f3e06f64a77fa07adeca516a06b` on branch `validation/delegated-cgroup-recovery`.
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53257135685
- Dedicated job: `Linux delegated cgroup v2 stale recovery`, conclusion `success`.
- The runner confirmed a unified cgroup v2 mount and ran the test inside a systemd delegated user scope.
- Runtime evidence: `backend=linux_cgroup_v2`; scope `/sys/fs/cgroup/user.slice/user-1001.slice/user@1001.service/app.slice/run-p3040-i4741.scope`; available controllers `cpu memory pids`.
- After the owner process was forcibly terminated, `child_tree::linux::sweep_stale_cgroups()` selected **1 stale cgroup**. The grandchild's delayed marker remained absent.
- Exact test result: `1 passed; 0 failed` in 2.53 seconds.
- This is real delegated-cgroup stale-recovery evidence. It is not the previous safe-skip result and is not inferred from the Linux process-group fallback run.
- The workflow run contains other cross-platform jobs; this entry records the dedicated delegated-cgroup job specifically, not an overall run conclusion.

### 4. Concurrent/repeated delegated-cgroup owner crashes

A second opt-in integration test starts **two independent `ProcessSupervisor` owner processes concurrently**, waits until both report active cgroup-backed workers and grandchildren, forcibly terminates both owners, and invokes the stale-cgroup sweep. It requires at least two stale groups to be selected and verifies that neither grandchild writes its delayed marker. The complete cycle is repeated twice, giving four forced owner crashes across two concurrent rounds. Every owner must report `linux_cgroup_v2`; process-group fallback is a hard failure. The test runs in its own `systemd-run --user --scope -p Delegate=yes` step in the dedicated workflow.

Run locally from this directory on a delegated Linux cgroup v2 host:

~~~bash
systemd-run --user --scope -p Delegate=yes env LOCALHOUSE_RUN_CGROUP_RECOVERY=1 cargo test --test recovery opt_in_linux_cgroup_concurrent_repeated_owner_crashes_are_swept -- --exact --nocapture
~~~



### CI verification: run #161, concurrent/repeated delegated-cgroup owner crashes

- Commit: `ddf0e704d0d90ad1db86ecf653f123852fdfc8dd` on branch `validation/delegated-cgroup-concurrent-crash`.
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53258776359
- Dedicated job: `Linux delegated cgroup v2 stale recovery`, conclusion `success`.
- Both test functions passed in delegated user scopes. The single-owner test selected `1` stale cgroup and prevented the marker.
- The concurrent/repeated test reported `backend=linux_cgroup_v2` for all four owners; each round started two owners before terminating either.
- Round 1 selected `2` stale groups; round 2 selected `4` stale groups. All four grandchild markers remained absent.
- Exact new-test result: `1 passed; 0 failed` in 5.10 seconds.
- Overall run conclusion: `success`; all six jobs passed, including Ubuntu/macOS/Windows check-test, Linux quota stress, Windows Job Object stress, and the delegated-cgroup recovery job.



### CI verification: run #168, blocking rustfmt gate

- Commit: `3bd33ab53a2d91b215204080869c43018b02a5bb` on branch `maintenance/localhouse-rustfmt-normalization`.
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53259271986
- The workflow now runs `cargo fmt --all -- --check` as a blocking step; `continue-on-error` was removed and the one-off formatter job was removed after normalization.
- Format check passed on Ubuntu, macOS, and Windows. Clippy and test suites also passed on all three operating systems.
- Linux cgroup v2 quota stress and Windows Job Object memory/process-count stress jobs passed.
- Overall run conclusion: `success`.
- The eight files normalized in formatter commit `f256f4fa7a5c7ab2ab23ab4f9c3edd794da2c1f1` are `src/bin/owner-crash-fixture.rs`, `src/bin/process-guardian.rs`, `src/bin/worker-fixture.rs`, `src/guardian.rs`, `src/main.rs`, `src/supervisor.rs`, `tests/recovery.rs`, and `tests/supervisor.rs`.

### 5. CI result and acceptance criteria

- [x] Concurrent job cancellation leaves a sibling job running and able to complete on Linux process-group fallback, macOS process group, and Windows Job Object (CI #150).
- [x] Two consecutive abrupt Axum server exits are tested; the first round contains two concurrent jobs (CI #150).
- [x] A separately gated Linux delegated-cgroup owner-crash recovery test is implemented.
- [x] Ubuntu, macOS, and Windows Clippy and test jobs passed (CI #150).
- [x] Windows Job Object memory and active-process stress tests passed (CI #150).
- [x] Run the opt-in stale-cgroup test on a delegated Linux cgroup v2 host (CI #154; `linux_cgroup_v2`, one stale cgroup selected, marker prevented). The standard CI execution leaves the opt-in environment variable unset and therefore safely skips this test.
- [x] Verify concurrent/repeated delegated-cgroup owner crashes in the dedicated Linux delegated-scope CI job (CI #161; two owners per round across two rounds, stale sweep selected 2 and 4 cgroups, no markers written).
- [x] Normalize Rust formatting across the 8 POC source/test files and make `cargo fmt --all -- --check` a blocking CI gate (CI #168; passed Ubuntu, macOS, and Windows).

P3.5 acceptance criteria are complete. No open acceptance items remain in this phase; subsequent work belongs to the next hardening phase.

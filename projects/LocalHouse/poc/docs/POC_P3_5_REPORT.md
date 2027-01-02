# POC-P3.5: Independent Crash Guardian & Recovery Design

## Status

**Design baseline only.** This document defines the failure model, platform boundaries, protocol requirements, and acceptance tests for the next implementation slice. It does not claim that an independent guardian has been implemented or that abrupt-owner-crash cleanup is already verified on every platform.

P3.5 follows the P3 hardening candidate for independent supervisor guardian/recovery after P3.4 established OS resource-enforcement evidence.

## Objective

Prevent worker processes and descendants from being unintentionally left running when the LocalHouse server process exits abnormally, while preserving:

- the worker start gate;
- native resource setup and Strict-mode fail-closed behavior;
- per-job process-tree containment;
- accurate, platform-specific capability reporting;
- the rule that cleanup failure is never reported as successful cleanup.

The design must cover both an abrupt server-process exit and cancellation/abort of an individual Tokio job task. These are separate failure modes and must have separate tests.

## Current baseline

The current implementation already has several useful protections:

- The process-tree guard is kept inside `run_job` through the normal wait and cleanup path.
- The worker is held at the stdin release gate while the supervisor configures resource controls.
- Linux startup enables subreaper behavior and calls `sweep_stale_cgroups()`.
- Windows uses the Job Object backend and stores the selected owner-crash behavior in `ContainmentInfo`.
- The server attempts graceful supervisor shutdown with a bounded drain deadline.

The current cross-platform containment contract is not equivalent on every operating system:

| Platform/backend | Abrupt owner exit behavior | Current recovery boundary |
|---|---|---|
| Windows Job Object | Job members are expected to stop when the last owning Job Object handle closes with kill-on-close active | OS handle lifetime |
| Linux delegated cgroup v2 | Members may remain after owner exit | Stale cgroup recovery is attempted when a later server starts |
| Linux process-group fallback | Descendants may remain | No independent recovery owner |
| macOS process group | Descendants may remain | No independent recovery owner |

A Tokio task abort while the server remains alive is different: dropping the process-tree guard initiates tree termination, but the supervisor does not await that drop-triggered cleanup. P3.5 must verify this behavior and distinguish it from a full owner-process crash.

## Failure model

P3.5 uses the following failure classes.

| Failure | Required behavior |
|---|---|
| Graceful server shutdown | Stop admission, cancel jobs, close each tree, then release guardian registrations |
| Job task abort or panic while server remains alive | Dropping the tree must initiate cleanup; the job must not be reported as successfully cleaned until cleanup is observed |
| Abrupt server termination | An independent recovery owner must detect loss of the server lease and stop the process trees it owns |
| Guardian termination while server remains alive | The supervisor must detect the lost guardian and must not release new workers whose required recovery protection is unavailable |
| Server restart | Startup recovery must be idempotent and must not target unrelated or reused process identifiers |
| Host reboot or power loss | Kernel process teardown is relied upon; durable post-reboot job recovery is out of scope |

The test suite must simulate owner termination, not merely call the regular cancellation endpoint or graceful shutdown method.

## Proposed architecture

### 1. Independent guardian lease

A per-job guardian is started as an additional member of the worker's process group, using a private inherited control pipe as its lease. It is deliberately not placed in a separate process group: while the guardian remains a member, the worker PGID cannot disappear and be reused for an unrelated process group. On lease EOF or invalid control data, the guardian sends SIGKILL to the whole group, including itself. This avoids retaining a stale numeric PGID after the guardian exits.

- The guardian is not exposed through an HTTP or LAN endpoint.
- The guardian joins the worker's already-created process group before the worker release byte is sent.
- The guardian validates its actual process group and emits a versioned readiness acknowledgement.
- End-of-file on the private control pipe means the supervisor owner or job task has lost its lease.
- On lease loss, the guardian kills its own group. Its membership anchors the PGID until the kill syscall is issued.
- Normal tree cleanup kills the guardian with the rest of the group; the supervisor then reaps the guardian child.

This is an anchor-and-lease mechanism, not a separate-session daemon. It protects only members of the original process group. A descendant that deliberately leaves that group remains outside this recovery boundary. The forced owner-process-exit test is still required to verify the actual runtime behavior.

### 2. Registration before workload release

The existing worker start gate is the central race-control boundary and must remain in place.

Proposed per-job order:

1. Spawn the worker into its process-tree containment. The worker is still waiting for the release byte.
2. Configure native resource controls and build the capability report.
3. Register the exact process-tree identity with the guardian and receive an acknowledgement.
4. Evaluate the existing BestEffort/Strict policy.
5. Release the worker only if the existing policy permits it.
6. On normal completion, close the tree and confirm cleanup before unregistering it.
7. If setup, registration, or release fails, close the release channel, clean the tree, and reconcile the guardian registration.

A worker must never start its useful workload before the guardian registration has been acknowledged when guardian protection is required.

If the owner exits before registration, the worker is still behind the stdin gate; EOF on its release pipe must make it exit without starting its workload.

### 3. Identity-safe registrations

A process-group number or PID alone is not a sufficient long-lived identity. Numeric identifiers can be reused.

Before implementation, select and verify an OS-specific identity strategy that prevents the guardian from killing an unrelated process after a stale registration:

- Linux and macOS process-group fallback: keep the guardian itself inside the target PGID for the entire lease. Never persist a PGID after the guardian exits. The live guardian membership is the identity anchor; it is included in the group kill on lease loss.
- Linux delegated cgroup v2: use the existing cgroup backend identity and startup sweep separately. The process-group anchor is not claimed to recover descendants that have moved out of the original process group while remaining in the cgroup.
- Windows: keep the existing Job Object ownership model; a separate Unix-style guardian is not required when the Job Object crash behavior is active.

Registrations need unique lease/job tokens, explicit acknowledgements, bounded message sizes, duplicate handling, and idempotent unregister semantics. Guardian input must never contain executable paths, shell commands, or arbitrary user-controlled process identifiers.

### 4. Platform policy

| Platform/backend | P3.5 strategy | Claim permitted after verification |
|---|---|---|
| Windows Job Object | Retain kill-on-close ownership and test abrupt owner termination | Job members stop when the owner process exits and the Job Object handle is closed |
| Linux delegated cgroup v2 | Retain startup stale-cgroup recovery; evaluate guardian-assisted immediate cgroup cleanup only with verified cgroup identity and permissions | Only the behavior demonstrated by cgroup-specific crash tests |
| Linux process-group fallback | Use the independent guardian for registered process groups; retain the documented process-group escape limitation | Registered members of the original process group are stopped after lease loss |
| macOS process group | Use the independent guardian for registered process groups; retain the documented process-group escape limitation | Registered members of the original process group are stopped after lease loss |

The guardian does not make a process-group backend equivalent to a cgroup or Job Object. A descendant that deliberately creates a new session/process group may still escape a process-group-only recovery mechanism.

## Protocol requirements

The guardian protocol must satisfy all of the following before it is accepted:

- Private local IPC only; no TCP listener.
- Versioned messages and strict parsing.
- Registration acknowledgement before worker release.
- Unique per-job token and identity validation.
- Explicit unregister acknowledgement after tree cleanup.
- Duplicate register/unregister is safe and idempotent.
- Unknown, malformed, oversized, or unsupported messages fail closed.
- Lease EOF triggers cleanup of registered trees and a bounded guardian exit.
- A guardian crash is observable by the supervisor.
- No stale registration may target a new process that reused a PID or PGID.
- No guardian action may target a process outside the exact registered tree identity.

## Verification plan

### Unit tests

- Parse valid and invalid protocol messages.
- Enforce message-size and version limits.
- Test duplicate registration and idempotent unregister.
- Ensure stale identity tokens are rejected.
- Ensure one job's registration cannot affect another job.
- Verify that guardian failure prevents worker release when protection is mandatory.

### Integration tests

1. **Task abort:** abort the Tokio task managing a running worker and descendant; confirm tree-drop cleanup begins and confirm no delayed marker is written.
2. **Crash before registration:** terminate the owner after spawn but before registration; the gated worker must exit without running its workload.
3. **Crash after registration, before release:** terminate the owner; the guardian must clean the registered gated worker.
4. **Crash immediately after release:** terminate the owner while the worker and grandchild are active; the guardian or platform-native mechanism must stop them.
5. **Normal completion:** close the tree, unregister it, then terminate the owner; confirm an unrelated process reusing an identifier is not affected.
6. **Concurrent jobs:** register multiple independent trees, terminate the owner, and verify that all and only the registered trees are cleaned.
7. **Guardian failure:** terminate the guardian while the server remains alive and verify that new protected work is not released.
8. **Restart recovery:** verify Linux stale-cgroup recovery is idempotent and does not remove unrelated cgroups.

### CI evidence

The regular matrix must continue to compile, lint, and test on Ubuntu, Windows, and macOS. Dedicated crash tests must emit explicit evidence identifying the active backend and whether cleanup was confirmed. A skipped test is not platform proof.

## Acceptance criteria

- [ ] Failure classes and cleanup guarantees are represented in the job/guardian status model.
- [x] Task-abort cleanup has an integration test distinct from owner-process crash tests (CI #113, all three OS runners).
- [ ] Unix guardian survives the tested abrupt server termination modes.
- [ ] Worker registration is acknowledged before release.
- [ ] Guardian registrations are identity-safe against PID/PGID reuse.
- [ ] Windows Job Object owner-crash behavior is verified by a forced owner-exit test.
- [ ] Linux delegated-cgroup recovery is tested on a host with delegated cgroup v2.
- [ ] Linux process-group fallback recovery is tested separately from cgroup recovery.
- [ ] macOS process-group recovery is tested on a macOS runner.
- [ ] Guardian failure and stale-registration behavior fail closed.
- [ ] Documentation reports only the guarantees demonstrated by CI or host-specific tests.

## Explicit non-goals

- Turning process-tree containment into a complete security sandbox.
- Preventing a privileged or deliberately escaping descendant from leaving a process group.
- Guaranteeing cleanup after host power loss or kernel failure.
- Claiming equivalent memory, CPU, or process-count enforcement across operating systems.
- Replacing the existing Strict resource worker-release gate.

## P3.5.1: Task-abort cleanup baseline

### Implemented

- Added `aborting_task_drops_process_tree_and_kills_descendants` to the cross-platform supervisor integration tests.
- The test starts a worker behind the existing release gate, waits until the grandchild confirms startup, then aborts the Tokio task that owns the process-tree guard.
- The test verifies that the delayed grandchild does not write its marker after the task has been aborted.
- This is intentionally separate from API cancellation, timeout, graceful shutdown, and abrupt server-process termination.

### Evidence boundary

The test is a direct verification of the process-tree guard's drop behavior under task abort. It does not prove that a detached guardian exists, that the entire server can crash safely, or that all process-group escape cases are contained.

### CI verification: run #113

- Commit: `7070baab0975322c6710cf636e652fd66549e7b4`
- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53251315601
- Overall conclusion: `success`.
- Ubuntu, Windows, and macOS compile/Clippy/test matrix jobs: all `success`.
- Linux cgroup and Windows Job Object stress jobs: both workflow jobs `success`. The Linux stress tests can still report a safe SKIP when delegated cgroup v2 is unavailable; workflow success alone is not Linux quota-exhaustion proof.

P3.5.1 task-abort integration test is therefore verified on all three CI OS runners. The owner-process crash tests and guardian protocol remain unimplemented.

## Implementation sequencing

P3.5 should be implemented in small, independently verifiable slices:

1. P3.5.1: task-abort/drop cleanup tests and exact platform owner-crash baseline.
2. P3.5.2: guardian protocol and identity-safe Unix implementation.
3. P3.5.3: supervisor integration, pre-release registration, and failure-closed behavior.
4. P3.5.4: forced owner-exit CI tests on Ubuntu, Windows, and macOS; update the final recovery matrix.

Do not mark P3.5 complete until all acceptance criteria that are feasible on the supported runners have explicit results. Host-specific delegated-cgroup checks must remain separately identified.

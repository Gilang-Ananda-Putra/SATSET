# POC-P3.7: Shutdown Deadline & Process-Tree Cleanup

## Scope

P3.7 verifies the relationship between the supervisor's global shutdown deadline and per-job process-tree cleanup.

The key distinction is:
- `ProcessSupervisor::shutdown(drain_timeout)` dispatches cancellation first, then bounds how long this caller waits for outstanding jobs to reach zero.
- A `run_job` task retains ownership of its process tree after the caller's drain future returns a deadline error.
- With the repository's pinned `child-tree = 0.2.7`, Tokio `Tree::close()` kills every process still held by the selected containment backend before waiting for the tree to drain. The configured tree drain limit is three seconds.

The upstream API describes `Tree::close()` as killing the remaining tree and waiting up to its drain limit; `Tree::kill()` itself is an immediate, non-waiting tree-wide kill. See the [child-tree 0.2.7 Tokio Tree API](https://docs.rs/child-tree/0.2.7/child_tree/tokio/struct.Tree.html).

## Implementation

- Added an explicit comment to `ProcessSupervisor::shutdown()` stating that the global deadline bounds the caller's drain wait, not the background lifetime of job cleanup.
- Added an explicit comment at the `tree.close()` call documenting that the pinned dependency kills the managed process tree before waiting.
- No runtime shutdown policy or timeout default was changed. The change makes the existing ownership and timeout semantics explicit and tests them.

## Test added

`shutdown_deadline_error_does_not_leave_a_grandchild_running`:

1. Starts a contained process-tree probe with a grandchild configured to write a delayed marker.
2. Waits until the worker confirms the grandchild is running.
3. Calls `shutdown(Duration::ZERO)` and verifies the caller receives `Err(SubmitError::ShuttingDown)`.
4. Waits for the job to reach `Cancelled` and for outstanding count to return to zero.
5. Waits beyond the grandchild's marker delay and verifies that the marker was never created.

This confirms that returning a deadline error does not cancel the job task's already-issued process-tree cleanup.

## CI verification

GitHub Actions **run #177** passed:

- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53260579552
- Commit: `6c0feafb0bba25329d9760ebba41e453dd7da299`
- Ubuntu: blocking format check, Clippy, and tests passed; `tests/supervisor.rs`: 24 passed, 0 failed.
- macOS: blocking format check, Clippy, and tests passed; `tests/supervisor.rs`: 25 passed, 0 failed.
- Windows: blocking format check, Clippy, and tests passed; `tests/supervisor.rs`: 24 passed, 0 failed.
- Linux cgroup v2 quota stress job: passed.
- Windows Job Object memory and active-process quota stress job: passed.
- The dedicated stale delegated-cgroup job was skipped by its workflow condition; the P3.5 delegated-cgroup verification remains recorded in [POC_P3_5_REPORT.md](POC_P3_5_REPORT.md).

The new deadline/grandchild test passed on all three operating systems.

## Guarantees and limitations

- A zero or expired supervisor deadline can still be returned to the caller while per-job cleanup continues in the job task.
- `Tree::close()` issues a tree-wide kill to processes held by the selected backend before waiting for drain.
- If `Tree::close()` returns an error, the job is marked `Failed` with a cleanup-failure message. P3.7 does not add a supervisor-level retry controller after that failure.
- A process-group backend cannot stop a descendant that deliberately escapes the group (for example, by creating a new session). This remains a documented backend limitation, not a guarantee made by this test.
- The test proves the managed-grandchild path for the CI backends; it does not prove cleanup of an escaped descendant or a process the OS refuses to terminate.

## Acceptance

- [x] Audit the exact pinned `child-tree 0.2.7` Tokio `Tree::close()` implementation.
- [x] Document the distinction between caller drain deadline and job-task cleanup lifetime.
- [x] Verify deadline error after a grandchild is confirmed running.
- [x] Verify the grandchild marker remains absent after cleanup.
- [x] Pass blocking format-check, Clippy, and tests on Ubuntu, macOS, and Windows (CI #177).
- [x] Pass Linux cgroup v2 and Windows Job Object quota-stress jobs (CI #177).

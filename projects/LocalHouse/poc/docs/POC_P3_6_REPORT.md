# POC-P3.6: Supervisor Stress & Shutdown Hardening

## Scope

P3.6 adds cross-platform stress coverage for four existing supervisor behaviors:

1. Large stdout/stderr streams must not deadlock the worker or supervisor readers.
2. Outstanding queue capacity must reject excess work and become available again when a job reaches a terminal state.
3. Multiple callers may request supervisor shutdown concurrently without leaving queued or running jobs behind.
4. A shutdown deadline expiry must be reported to the caller while cancellation cleanup continues and submissions remain closed.

This phase adds integration tests only. It does not change supervisor runtime defaults, output-retention limits, queue limits, or shutdown escalation policy.

## Tests added or expanded

### 1. Large output streams

`large_output_streams_do_not_deadlock_and_stderr_excerpt_is_bounded` increases the existing output-flood fixture from 2 MiB to **16 MiB on stdout and 16 MiB on stderr in the same job**.

Assertions:
- The job reaches `Completed` within its 15-second job timeout.
- The retained stderr excerpt is exactly `MAX_STDERR_BYTES` (256 KiB).
- The retained prefix contains the expected stderr byte.
- The worker's later progress JSON is still consumed and the job reaches 100% progress.

The test exercises concurrent pipe draining and the bounded stderr-retention path. It is not a multi-gigabyte or long-duration throughput benchmark.

### 2. Queue-capacity recovery

`queue_capacity_recovers_after_a_job_reaches_terminal_state` configures one running slot and one queued slot:
- The first job starts and the second job occupies the outstanding queue allowance.
- A third submission is rejected with `SubmitError::QueueFull`.
- Cancelling the first job and waiting for its terminal state reduces the outstanding count.
- A replacement submission is accepted into the newly available capacity.
- Shutdown then brings the remaining jobs to terminal states and outstanding count to zero.

This checks both admission rejection and capacity recovery, not just the initial full-queue condition.

### 3. Concurrent shutdown

`concurrent_shutdown_calls_share_one_drain` submits four long-running jobs to a supervisor configured for two concurrent workers and two queued jobs. After both worker slots are active, four cloned supervisor handles call `shutdown` concurrently.

Assertions:
- All four shutdown calls return success.
- All four jobs reach `Cancelled`.
- Outstanding count returns to zero.
- The supervisor remains marked as shutting down.

### 4. Shutdown deadline expiry

`shutdown_deadline_expiry_reports_error_and_background_cleanup_finishes` starts a running job and calls `shutdown(Duration::ZERO)`.

Assertions:
- The caller receives `Err(SubmitError::ShuttingDown)`.
- The supervisor remains in shutdown mode and rejects new submissions.
- The already-issued cancellation continues after the caller receives the deadline error.
- The job eventually reaches `Cancelled` and outstanding count returns to zero.

**Important boundary:** this verifies deadline reporting and continued cancellation cleanup. It does not prove a second hard-kill escalation, and no such escalation was implemented in P3.6.

## CI verification

GitHub Actions **run #173** passed:

- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53259975196
- Commit: `3d97a11dff123dde53f058522121b69c1f8c93a6`
- Ubuntu: blocking format check, Clippy, and all tests passed. `tests/supervisor.rs`: 23 passed, 0 failed.
- macOS: blocking format check, Clippy, and all tests passed. `tests/supervisor.rs`: 24 passed, 0 failed.
- Windows: blocking format check, Clippy, and all tests passed. `tests/supervisor.rs`: 23 passed, 0 failed.
- Linux cgroup v2 quota stress job: passed.
- Windows Job Object memory and active-process quota stress job: passed.
- Dedicated delegated-cgroup stale-recovery job: skipped by its workflow condition; P3.5 delegated-cgroup evidence is recorded separately in [POC_P3_5_REPORT.md](POC_P3_5_REPORT.md).

All four P3.6 tests passed on Ubuntu, macOS, and Windows.

## Known limitations and follow-up

- The output stress ceiling is 16 MiB per stream per job; multi-gigabyte and sustained multi-user workloads remain unverified.
- Queue stress covers the configured two-running/two-queued scenario, not a large population of concurrent clients.
- Shutdown deadline expiry still has no second hard-kill escalation stage. The server's existing policy is to report shutdown failure and exit non-zero after the deadline.
- No runtime resource policy or default capacity was changed in this phase.

## Acceptance

- [x] Verify simultaneous 16 MiB stdout and stderr without deadlock.
- [x] Verify stderr excerpt remains bounded at 256 KiB and later progress is observed.
- [x] Verify QueueFull rejection and capacity recovery after a terminal job.
- [x] Verify four concurrent shutdown callers drain running and queued jobs.
- [x] Verify zero-deadline error, closed admission, and eventual cancellation cleanup.
- [x] Pass blocking rustfmt, Clippy, and test matrices on Ubuntu, macOS, and Windows (CI #173).
- [x] Pass Linux cgroup v2 and Windows Job Object quota-stress jobs (CI #173).

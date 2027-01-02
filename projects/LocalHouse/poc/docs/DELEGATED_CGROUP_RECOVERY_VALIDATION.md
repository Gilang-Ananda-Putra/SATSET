# Delegated cgroup v2 stale-recovery validation

This validation is intentionally separate from ordinary Linux process-group fallback tests.

## Required execution context

Run the integration test inside a systemd-managed user scope marked as delegated:

```bash
systemd-run --user --scope -p Delegate=yes \
  env LOCALHOUSE_RUN_CGROUP_RECOVERY=1 \
  cargo test --test recovery opt_in_linux_cgroup_owner_crash_recovery_is_swept_on_startup -- --exact --nocapture
```

The GitHub Actions workflow has a dedicated job for this test. It is enabled by manual workflow dispatch or a commit message containing `[run-delegated-cgroup-recovery]`.

## Strict pass conditions

With `LOCALHOUSE_RUN_CGROUP_RECOVERY=1`, fallback is not accepted:

1. The owner fixture must report `linux_cgroup_v2`.
2. The test prints the current delegated scope path and its available controllers.
3. The test forcibly terminates the process that owns `ProcessSupervisor`.
4. `child_tree::linux::sweep_stale_cgroups()` must select at least one stale cgroup.
5. The grandchild's delayed marker must remain absent after the sweep.

A process-group fallback, missing unified cgroup v2 mount, missing delegated scope, zero stale cgroups selected, or a surviving marker is a test failure. Only a run satisfying all five conditions is evidence of delegated-cgroup crash recovery.

Without the opt-in environment variable, the integration test reports a safe skip and makes no recovery claim.

## Execution result: PASS

- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53257135685
- Branch/commit: `validation/delegated-cgroup-recovery` / `1ba3b315f89b9f3e06f64a77fa07adeca516a06b`
- Dedicated job: `Linux delegated cgroup v2 stale recovery` completed successfully.
- Unified hierarchy: `cgroup2fs`.
- Selected backend: `linux_cgroup_v2`.
- Delegated scope: `/sys/fs/cgroup/user.slice/user-1001.slice/user@1001.service/app.slice/run-p3040-i4741.scope`.
- Controllers: `cpu memory pids`.
- Stale sweep selected: `1` cgroup.
- Delayed grandchild marker: absent after recovery.
- Test result: `1 passed; 0 failed`.

This proves the stale-cgroup recovery path on a delegated cgroup v2 runner. It does not prove concurrent/repeated abrupt owner crashes on this backend; that remains a separate acceptance item.


## Concurrent/repeated owner-crash test

The dedicated workflow also runs this stricter scenario: two independent owners are started concurrently, both are forcibly terminated after their cgroup-backed workers are active, and one stale-cgroup sweep must select at least two stale groups. Neither grandchild may write its delayed marker. The scenario repeats for a second round (four forced owner crashes total).

```bash
systemd-run --user --scope -p Delegate=yes \
  env LOCALHOUSE_RUN_CGROUP_RECOVERY=1 \
  cargo test --test recovery opt_in_linux_cgroup_concurrent_repeated_owner_crashes_are_swept -- --exact --nocapture
```

The opt-in test rejects any backend other than `linux_cgroup_v2`. Its CI result is tracked separately from the already-passed single-owner run #154.


## Execution result: concurrent/repeated owner-crash recovery PASS

- Run: https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53258776359 (CI #161).
- Commit: `ddf0e704d0d90ad1db86ecf653f123852fdfc8dd`.
- Dedicated delegated-cgroup job: `success`.
- Four owner fixtures selected `linux_cgroup_v2` inside the delegated scope with `cpu memory pids` available.
- Round 1: two concurrent owner crashes; stale sweep selected `2` groups; both delayed markers were absent.
- Round 2: two concurrent owner crashes; stale sweep selected `4` groups; both delayed markers were absent.
- New test result: `1 passed; 0 failed` in 5.10 seconds.
- Overall workflow: all six jobs succeeded.

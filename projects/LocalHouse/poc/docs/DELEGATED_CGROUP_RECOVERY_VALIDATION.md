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

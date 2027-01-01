# POC-P2 Report — Cross-platform Process Tree Supervisor

## Objective

Verify that LocalHouse's Rust process supervisor can stop a worker and its descendants on Windows, Linux, and macOS. A root process exiting must not leave a helper process running unnoticed.

## Implementation

- Added `child-tree = 0.2.7` with its Tokio integration, pinned exactly in Cargo.toml.
- Added `process_tree.rs` as a narrow adapter around the containment library.
- Windows containment uses a Job Object.
- Linux automatically prefers a delegated cgroup v2 when available and otherwise reports process-group fallback.
- macOS uses a process group.
- Each job records the actual containment backend, descendant-escape guarantee, owner-crash behavior, and Linux fallback reason.
- Supervisor keeps the tree guard through completion, cancellation, and timeout.
- After the root worker exits, supervisor explicitly closes the tree before marking the job terminal.
- Process-tree drain is bounded to three seconds.
- Added a worker fixture that launches a delayed grandchild which would write a marker file if it survives.
- Added integration tests for descendant cleanup after cancellation, timeout, and normal parent exit.

## Important containment limits

The implementation does not claim identical guarantees on every operating system:

| Platform | Backend | Descendant escape behavior | Owner crash |
|---|---|---|---|
| Windows | Job Object | Job contains descendants unless a permitted breakaway mechanism is used | Job kill-on-close |
| Linux with delegated cgroup v2 | cgroup v2 | Strong containment, with a documented early-spawn race | Requires startup stale-cgroup handling for crash recovery |
| Linux without delegation | Process group | A descendant can escape by creating another session/process group | Descendants may remain after owner crash |
| macOS | Process group | A descendant can escape by creating another session/process group | Descendants may remain after owner crash |

The process-tree backend is reported in each job record. LocalHouse must not silently describe the process-group fallback as equivalent to Windows Job Objects or a delegated Linux cgroup.

## API / behavior

- Existing demo-job submission remains restricted to the fixed worker executable.
- No shell command string, executable path, or arbitrary process arguments are accepted from HTTP clients.
- Job cancellation and timeout converge on explicit process-tree cleanup.
- The POC server remains bound to 127.0.0.1. It has no authentication or HTTPS and must not be exposed to LAN.

## Verification status

| Check | Status | Evidence |
|---|---|---|
| Source changes pushed | Done | GitHub main branch |
| Cross-platform CI workflow | Configured | Windows, Ubuntu, macOS matrix |
| Rust compilation | Pending CI | No local Rust toolchain in authoring environment |
| cargo fmt | Pending CI | Previous POC CI stopped at fmt; P2 run must verify |
| cargo clippy | Pending CI | Must pass with warnings denied |
| Existing supervisor tests | Pending CI | Run with P2 test suite |
| Descendant cancellation test | Pending CI | Grandchild delayed marker must never be created |
| Descendant timeout test | Pending CI | Grandchild delayed marker must never be created |
| Descendant normal-exit test | Pending CI | Parent exits while grandchild remains; supervisor must still close tree |
| Windows/Linux/macOS execution | Pending CI | Requires completed matrix run |

## Known gaps before production

- No OS-level CPU, memory, disk, or I/O limits.
- Linux cgroup behavior depends on host delegation and must be observed at runtime.
- Unix process groups cannot stop descendants that deliberately escape the group.
- Abrupt owner-crash cleanup on Linux/macOS requires additional recovery policy.
- Cancellation of the supervisor task itself is not yet covered by a dedicated drop-guard test.
- Process-tree termination is not a sandbox; engine processes still need restricted permissions and sanitized arguments.
- CI completion is required before this POC can be marked tested.

## Preliminary conclusion

POC-P2 has been implemented at source level using a dedicated cross-platform containment library rather than custom unsafe Win32/Unix process-control code. It is ready for compile, lint, and integration verification in GitHub Actions. It is **not yet marked passed** until all three OS jobs complete successfully.

## References

- child-tree 0.2.7: https://github.com/fujimogn/child-tree/tree/v0.2.7
- child-tree process-containment guarantees: https://github.com/fujimogn/child-tree/blob/v0.2.7/docs/reference.md
- Tokio process API: https://docs.rs/tokio/1.55.1/tokio/process/

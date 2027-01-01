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

## CI verification — completed

GitHub Actions run: [#21 — POC-P2 verification](https://github.com/Gilang-Ananda-Putra/SATSET/actions/runs/53158551128)

Commit tested: `7c34585c93f2166168a577ab4b30ea550eeb052f`

| OS runner | Compile / Clippy | Integration tests | Result |
|---|---|---|---|
| Ubuntu | Passed | 8 passed, 0 failed | PASS |
| Windows | Passed | 8 passed, 0 failed | PASS |
| macOS | Passed | 8 passed, 0 failed | PASS |

The eight tests include:
1. Normal worker completion and progress reporting.
2. Cancellation of a running worker.
3. Bounded queue capacity.
4. Timeout of a long-running worker.
5. Validation of demo parameters.
6. Cancellation terminates a grandchild before its delayed marker write.
7. Normal parent exit still closes the remaining grandchild.
8. Timeout terminates a grandchild before its delayed marker write.

**Formatting status:** the `cargo fmt --all -- --check` step is currently configured as non-blocking because existing source formatting has not yet been normalized. The workflow step completed, but this must not be interpreted as a clean formatting pass. Formatting cleanup remains open.

## Important containment limits

| Platform | Backend | Descendant escape behavior | Owner crash |
|---|---|---|---|
| Windows | Job Object | Descendants remain in the Job unless a permitted breakaway mechanism is used | Job kill-on-close |
| Linux with delegated cgroup v2 | cgroup v2 | Strong containment with a documented early-spawn race and cgroup migration limits | Requires startup stale-cgroup handling |
| Linux without delegation | Process group | A descendant that creates another session/process group can escape | Descendants may remain after owner crash |
| macOS | Process group | A descendant that creates another session/process group can escape | Descendants may remain after owner crash |

The process-tree backend is recorded in each job. LocalHouse must not describe process-group fallback as equivalent to Windows Job Objects or a delegated Linux cgroup.

## Security and scope

- The POC server remains bound to `127.0.0.1:8787`.
- It has no authentication, invitation flow, HTTPS, upload, or file authorization.
- The API only invokes a fixed fixture executable; it does not accept arbitrary command paths or shell strings.
- Process supervision is not a sandbox. Engine processes still need least privilege, validated arguments, restricted working directories, and separate OS resource controls.

## Remaining gaps before production

- No CPU/RAM/I/O limits.
- No complete Unix owner-crash recovery.
- Linux delegated cgroup behavior depends on host/systemd configuration.
- Process-group fallback cannot stop deliberately escaping descendants.
- Cancellation when the supervisor task itself is aborted still needs a dedicated drop-guard/panic-safety test.
- No resource benchmark has been run.
- Formatting needs normalization before the check can become blocking.

## Preliminary conclusion

**POC-P2 passed compile, Clippy, and all eight integration tests on Ubuntu, Windows, and macOS in GitHub Actions.** This verifies the current process-tree integration on the three tested GitHub-hosted runners. It does not prove every Linux distribution, kernel/cgroup configuration, unusual Job Object nesting, or deliberately escaping process is contained.

The POC is suitable as the process-supervision foundation for the next LocalHouse engineering phase, subject to the remaining production gaps above.

## References

- child-tree 0.2.7: https://github.com/fujimogn/child-tree/tree/v0.2.7
- child-tree process-containment guarantees: https://github.com/fujimogn/child-tree/blob/v0.2.7/docs/reference.md
- Tokio process API: https://docs.rs/tokio/1.55.1/tokio/process/

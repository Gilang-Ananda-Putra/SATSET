# LocalHouse

Private, LAN-oriented file and media utility workspace.

This directory stores the LocalHouse product planning and Rust-first proof-of-concept artifacts.

## Project status

- Product Blueprint: v0.1 (planning baseline)
- Technical Feasibility Audit: v0.1 (architecture assessment; not a runtime benchmark)
- Rust Process Supervisor POC: POC-P3.1/P3.2 verified; POC-P3.3 strict resource enforcement also passes GitHub Actions run #88 on Ubuntu, Windows, and macOS
- No production application implementation is claimed.

## Artifacts

- `docs/LocalHouse_Product_Blueprint_v0.1.md`
- `docs/LocalHouse_Technical_Feasibility_Audit_v0.1.md`
- `poc/LocalHouse_Rust_POC_v0.1.zip` - complete POC source archive, including Cargo manifest, Rust source, tests, and POC notes.
- `poc/LocalHouse_Rust_POC_v0.1.sha256` - SHA-256 checksum for the POC archive.

## Important verification note

POC-P3.3 CI run #88 completed successfully on Ubuntu, Windows, and macOS, including the final worker-gate safety update. These CI results verify build, Clippy, and automated tests, not real OS resource-exhaustion telemetry. The workflow's format audit is non-blocking and should not be interpreted as a strict rustfmt pass.

## Security note

The POC is intended for local development and binds to loopback. It has no production authentication or LAN security controls. Do not expose it to a network without implementing and reviewing those controls.

# LocalHouse

Private, LAN-oriented file and media utility workspace.

This directory stores the LocalHouse product planning and Rust-first proof-of-concept artifacts.

## Project status

- Product Blueprint: v0.1 (planning baseline)
- Technical Feasibility Audit: v0.1 (architecture assessment; not a runtime benchmark)
- Rust Process Supervisor POC: POC-P3.1/P3.2 verified by GitHub Actions on Ubuntu, Windows, and macOS; POC-P3.3 implementation pushed and awaiting its CI verification
- No production application implementation is claimed.

## Artifacts

- `docs/LocalHouse_Product_Blueprint_v0.1.md`
- `docs/LocalHouse_Technical_Feasibility_Audit_v0.1.md`
- `poc/LocalHouse_Rust_POC_v0.1.zip` - complete POC source archive, including Cargo manifest, Rust source, tests, and POC notes.
- `poc/LocalHouse_Rust_POC_v0.1.sha256` - SHA-256 checksum for the POC archive.

## Important verification note

The latest POC-P3.2 CI run (#76) completed successfully on Ubuntu, Windows, and macOS. POC-P3.3 adds strict resource enforcement and per-resource capability reporting; its latest CI result must be checked before treating that phase as verified. These CI results verify build, lint, and automated tests, not real OS resource-exhaustion telemetry.

## Security note

The POC is intended for local development and binds to loopback. It has no production authentication or LAN security controls. Do not expose it to a network without implementing and reviewing those controls.

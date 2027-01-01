# LocalHouse

Private, LAN-oriented file and media utility workspace.

This directory stores the LocalHouse product planning and Rust-first proof-of-concept artifacts.

## Project status

- Product Blueprint: v0.1 (planning baseline)
- Technical Feasibility Audit: v0.1 (architecture assessment; not a runtime benchmark)
- Rust Process Supervisor POC: v0.1 (source archive; compilation and integration tests not yet verified)
- No production application implementation is claimed.

## Artifacts

- `docs/LocalHouse_Product_Blueprint_v0.1.md`
- `docs/LocalHouse_Technical_Feasibility_Audit_v0.1.md`
- `poc/LocalHouse_Rust_POC_v0.1.zip` - complete POC source archive, including Cargo manifest, Rust source, tests, and POC notes.
- `poc/LocalHouse_Rust_POC_v0.1.sha256` - SHA-256 checksum for the POC archive.

## Important verification note

The POC was prepared as source code. It has not been confirmed to compile or pass tests in the authoring environment. Run the commands in the POC README on a machine with the pinned Rust toolchain before treating it as verified.

## Security note

The POC is intended for local development and binds to loopback. It has no production authentication or LAN security controls. Do not expose it to a network without implementing and reviewing those controls.

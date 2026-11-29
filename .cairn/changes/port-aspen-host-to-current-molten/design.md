## Context

The CI host composes Aspen's native system-extension host, durability, content store and gossip with Kiln's pinned extension protocol. Its reviewed cohort is Molten `22f8ded2` plus Kiln `69afc269`. Aspen has since renamed the native host (`Supervisor`), reshaped execution templates and value ports, and replaced the content-store command surface.

## Goals and Success Contract

- The host links one current Molten revision and its admitted Aspen profile names that revision.
- Native admission, journal recovery, acknowledgement replay, uncertainty reconciliation and content identity behave as before, proven by the existing positive and negative tests and native drills.
- No mixed cohort: the CI host and the migration bridge may use different Molten revisions only while each records its own.

## Decisions

### Decision: A separate change, not part of the migration bridge

**Choice:** Track the port here; ship the migration bridge in its own runtime first.

**Rationale:** The port changes CI semantics and needs its own qualification. The bridge needs only Aspen's direct-stream API.

### Decision: Port against the Aspen revision the parent selects

**Choice:** Target the Aspen revision that carries Iroh 1.1.0 (operator decision 5) once it is pushed to `molten`.

**Rationale:** One later bump avoids porting twice.

## Risks / Trade-offs

- Journal and value-store formats may have changed; recovery of existing state roots must be decided (migrate or refuse) and tested.
- Repinning the Kiln protocol cohort touches the extension executable identity and the host qualification receipts.

## Verification Strategy

The host's `cargo test --workspace --all-targets --all-features`, Clippy, `checks.x86_64-linux.kiln-aspen-host-package` and `-octet-deny-all`, regenerated Aspen fixtures, and the native qualification drills recorded in the host README.

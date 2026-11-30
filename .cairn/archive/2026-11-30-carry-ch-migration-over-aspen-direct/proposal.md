## Why

Kiln #54 asks for one VM-specific Cloud Hypervisor migration bridge over the admitted Aspen/Molten Iroh stream: protected source CH Unix socket, Iroh stream, protected destination CH Unix socket, precopy, one connection, no memfds and no postcopy. Kiln's own `kiln-adapter-iroh::migration` endpoint carries the bytes but is not Aspen's admitted profile, and the selected host runtime's Molten `22f8ded2` has no cross-host stream. Aspen's `admit-direct-lan-streams` profile (Aspen #15, Molten `9065a4fa8`) now supplies authenticated peer binding, an operation preface, bounded framed copying with per-frame acknowledgement, cancellation and canonical evidence through the public `ProtectedSocketService` API.

Operator decision 5 (2026-11-29) selects that composition: Iroh **1.1.0** is the qualified Iroh version, Aspen moves to it in parallel, and the two-host Cloud Hypervisor v54 precopy run is britton-desktop (192.168.1.252) to aspen3 (192.168.1.132) once the operator opens the firewall port.

## What Changes

- Add the standalone runtime `runtime/kiln-migration-bridge` with one Molten pin. It implements Aspen's `ProtectedSocketService` for one admitted `kiln-microvm::bridge` plan and ships a per-host CLI (`kiln-migration-bridge source|target`).
- Replace Kiln's own Iroh migration endpoint: delete `kiln-adapter-iroh::migration` and the adapter's `kiln-microvm` dependency. The bounded workflow exchange in `kiln-adapter-iroh` is unchanged.
- Add a Nix package and Octet check for the new runtime.
- Document the bridge, the selected cohort and the exact two-host CH v54 precopy runbook in `docs/migration-bridge.md`.
- Track the CI host's stale Aspen pin separately in `port-aspen-host-to-current-molten`.

## Capabilities

### Modified Capabilities

- `migration-bridge`: the admitted plan is carried over Aspen's direct-stream profile through protected local sockets.

## Impact

`runtime/kiln-migration-bridge` (new), `crates/kiln-adapter-iroh` (migration module removed), `flake.nix`, `docs/migration-bridge.md`, the `migration-bridge` spec and `integrate-retained-mobility` task 3.3 linkage. `runtime/kiln-aspen-host` stays on Molten `22f8ded2`. No deployment, placement authority, destination resume or live-migration enablement.

Depends on, outside Kiln: Aspen `admit-direct-lan-streams` at `molten` `7d1cbbb9f08895742bd7b82598a4148010e99913` (Iroh 1.1.0; first built against `9065a4fa8`, then `6bda6255`), onix-core's declared UDP 47923 on aspen3, and the operator's aspen1 → aspen3 run (design "Qualified cohort").

# Change: Derive-the-World Wave 12 — Kernel-Agnostic Multi-OS & Fleet Generation Continuum (Kiln)

## Why

Integrates Wave 12's multi-kernel OS & fleet generation pipeline across `onixcomputer/OnixOS` (`TargetProfile`, `ServiceIR`, `CapabilityContract`, fail-closed `SubstrateCapabilityMatrix`, `NetworkPolicyIR` lowering to `nftables`/`pf`, `BootGenerationIR`, `composefs`, zero-exclusion whole-generation sealing), `onixcomputer/onix-core` (multi-arch `x86_64`/`aarch64` `mantle-fleet`), `dots-onixos`, and `OnixResearch/basalt` (`content-identity-core`, mandatory policy-projection admission, bound-action approval matrix & execution brakes).

Note on Rising-Tide claim hygiene: `onixresearch/onixos .cairn` is currently held by Kiln Raft claim `35383a28ec3020905dc9bb8afdee28f7c4876b6434f608d26e6938b8d9996b50` (`antigravity-e2105b03`); Wave 12 anchors its upstream Cairn change cleanly in `OnixResearch/basalt` without colliding and tracks the `onixos` peer link for follow-up once released.

## What Changes

- Register `derive-world-multi-kernel-os-fleet` in Kiln's `derive-world` Cairn DAG linked onto `derive-world-onixos-intent-recipes`, `derive-world-kiln-autonomous-factory`, `derive-world-aspen-silicon-to-world`, `derive-world-chaoscontrol-hypervisor`, and `derive-world-proof-cutoff-continuum`.
- Add 9-node typed Lattice workflow `workflows/derive-world-wave12-multi-kernel-os.ncl` gated on `GENERATION_SEAL=ZERO_EXCLUSION`.
- Upstream peer change: `OnixResearch/basalt/.cairn/changes/derive-world-multi-kernel-os-fleet`.

## Impact

- **Repos**: `OnixResearch/kiln`, `OnixResearch/basalt`, `OnixResearch/onixos`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave12-multi-kernel-os.ncl`.

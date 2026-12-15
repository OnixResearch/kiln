## Why

Waves 0–8 unify source derivations, builds, vaults, fleet configs, proofs, Lattice DAGs, Cairn governance, Vein convergence, Mantle Hyper-Store, and Kiln's autonomous factory — yet bare-metal signing-key custody/boot measurements and live running stateful services remain outside the derivation continuum.

`brittonr/aspen` (`molten@4084f0133`, 66 zero-cycle `#![forbid(unsafe_code)]` crates at 100% core determinism) ALREADY owns `molten-world-*`, `molten-prolly-map`, `molten-cells` (`storage-migration-recipe-v1`), `aspen-vault` (`threshold.rs` GF(256) Shamir $k$-of-$n$ KEK unseal + `uki_attest.rs` `ApprovedUkiHash`), `molten-dag-sync` + `molten-raft-runtime`, `molten-executable-extent` + `molten-spacewasm` + `molten-catalog-upgrades-core`, and deterministic multi-node replay (`molten-fabric-time` + `molten-distributed-multinode-core`). Connecting these into Kiln completes **Wave 9: Silicon-to-World Version Control**.

## What Changes

- Consume upstream `brittonr/aspen/.cairn/changes/derive-world-aspen-silicon-to-world` across `kiln-adapter-aspen`, `kiln-aspen-extension`, `kiln-fleet`, and `kiln-ci-core`:
  1. Advance live Molten worlds via `molten-world-commit-merge` + `molten-world-witness` (`FreshAdmission`) + `molten-world-promotion`, backed by history-independent $O(\log N)$ `molten-prolly-map` state and floating `molten-cells` `storage-migration-recipe-v1` derivations.
  2. Gate Mantle Ed25519 builder quorum keys, Noble LMS/HSS signing keys, and Lattice `Approval` UCAN signers on `aspen-vault` GF(256) $k$-of-$n$ threshold unseal + `ApprovedUkiHash` (`measured_uki_blake3` matching OnixOS `UkiGeneration.uki_blake3`, `UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED`).
  3. Replicate world commits, Prolly subtrees, and Derive-the-World proof graphs via `molten-dag-sync` + `molten-dedupe` + `molten-raft-runtime`, validate live upgrades in shadow `molten-executable-extent` / `molten-spacewasm` worlds, and run whole-cluster `molten-world-replay` over `molten-fabric-time` prior to Kiln `canary_rollout.rs`.

## Impact

- **Upstream**: `brittonr/aspen/.cairn/changes/derive-world-aspen-silicon-to-world` (`molten`).
- **Kiln Crates & Workflows**: `crates/kiln-adapter-aspen`, `crates/kiln-aspen-extension`, `crates/kiln-fleet`, `crates/kiln-ci-core`, `workflows/derive-world-wave9-aspen-world.ncl`, `workflows/derive-world-master.ncl`.
- **Dependencies**: Depends on `derive-world-aspen-policy-rebase`, `derive-world-noble-proof-commits`, `derive-world-mantle-hyperstore`, and `derive-world-kiln-autonomous-factory`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave9-aspen-world.ncl` and `workflows/derive-world-master.ncl`.

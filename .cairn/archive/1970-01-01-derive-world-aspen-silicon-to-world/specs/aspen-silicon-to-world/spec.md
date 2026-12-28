# Kiln Wave 9: Aspen Silicon-to-World Version Control Specification Delta

## Purpose

Close the Derive-the-World chain hash from bare-metal TPM2/UKI boot and GF(256) threshold key custody (`aspen-vault`) all the way up to witnessed live distributed worlds (`molten-world-*`, `molten-prolly-map`, `molten-cells`, `molten-dag-sync`, `molten-executable-extent`, and deterministic whole-cluster replay).

## ADDED Requirements

### Requirement: Fleet signing keys require measured OnixOS UKI attestation and GF(256) threshold unseal

r[derive.w9.uki_threshold] Kiln MUST require `UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED` from `aspen-vault` (`ApprovedUkiHash` matching `UkiGeneration.uki_blake3` plus `k`-of-`n` GF(256) Shamir shares) before releasing Ed25519 builder quorum, Noble LMS/HSS, or Lattice UCAN signing keys.

### Requirement: Live services advance via witnessed world commits, Prolly early cutoff, and floating cell migrations

r[derive.w9.world_prolly_cells] `kiln-adapter-aspen` MUST promote live service/vat state only through `molten-world-commit-merge` + `molten-world-witness` (`FreshAdmission`), backed by history-independent `molten-prolly-map` subtrees and reversible `molten-cells` `storage-migration-recipe-v1` derivations.

### Requirement: Linearizable DAG replication, shadow live upgrades, and whole-cluster replay gate canary rollout

r[derive.w9.dag_shadow_upgrade] World commits and evidence proofs MUST replicate via `molten-dag-sync` + `molten-dedupe` + `molten-raft-runtime`, and live code upgrades MUST pass shadow `molten-executable-extent` + `molten-spacewasm` + `molten-world-verification` checks.

r[derive.w9.cluster_replay_gate] Kiln `canary_rollout.rs` MUST execute whole-cluster deterministic `molten-world-replay` over `molten-fabric-time` + `molten-distributed-multinode-core` before admitting Wave 0 canary (`aspen2`).

#### Scenario: Unattested UKI or failed cluster replay blocks canary admission

- GIVEN a canary rollout candidate lacking `UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED` or failing deterministic cluster replay
- WHEN Kiln evaluates Wave 0 canary admission for `aspen2`
- THEN key release and canary promotion fail closed without mutating live services

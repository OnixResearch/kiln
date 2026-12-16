## Phase 1: UKI-Threshold Vault Binding & Witnessed World-Commit Promotion

- [x] [serial] Bind `aspen-vault` (`uki_attest.rs` `ApprovedUkiHash` + `threshold.rs` GF(256) $k$-of-$n$ unseal, `UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED`) to Mantle Ed25519 quorum, Noble LMS/HSS, and Lattice UCAN signers in `kiln-fleet` / `kiln-adapter-aspen`. r[derive.w9.uki_threshold]
- [x] [parallel] Wire `molten-world-commit-merge`, `molten-world-witness` (`FreshAdmission`), `molten-prolly-map` early cutoff, and floating `molten-cells` `storage-migration-recipe-v1` derivations into `kiln-adapter-aspen` / `kiln-aspen-extension`. r[derive.w9.world_prolly_cells]

## Phase 2: Linearizable DAG Mesh, Shadow Live Upgrades & Whole-Cluster Pre-Canary Replay

- [x] [parallel] Replicate world commits, Prolly subtrees, and proof receipts via `molten-dag-sync` + `molten-dedupe` + `molten-raft-runtime` and gate live service upgrades on shadow `molten-executable-extent` + `molten-spacewasm` + `molten-reliability-model-core` verification. r[derive.w9.dag_shadow_upgrade]
- [ ] [serial] Gate Kiln `canary_rollout.rs` on whole-cluster `molten-world-replay` over `molten-fabric-time` + `molten-distributed-multinode-core`, then pass `workflows/derive-world-wave9-aspen-world.ncl` and the 10-wave `workflows/derive-world-master.ncl`. r[derive.w9.cluster_replay_gate]

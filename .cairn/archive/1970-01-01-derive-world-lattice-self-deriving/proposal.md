## Why

Even after source trees, proofs, vaults, and fleet configs become pure derivations, two mutable seams remain: (1) FOD agent commits are not cryptographically bound to Lattice's immutable Agent Revision lifecycle (so revoking a broken harness/prompt cannot cascade across historical FOD commits), and (2) the orchestration workflows (`workflows/derive-world-*.ncl`) are still hand-authored shell graphs rather than typed, self-deriving plans compiled directly from Cairn obligation DAGs with durable `Approval` bypass and statically checked Role Protocols.

## What Changes

- **Agent-Revision-Bound FODs & Revocation Cascades**: Bind `lattice.agent-revision-lifecycle.v1` (`lattice-worker-profile-revision-v2`, `qualification_ref`, `session_pin`) into Kiln FOD commits so `lattice replay --upgrade-agent-revision` upgrades branches against `agent_evaluation` oracles and revoking an Agent Revision triggers an org-wide Kiln remediation sweep.
- **Conditional Durable `Approval` Bypass**: Wire Lattice's native `Approval` node (`choregraph.lifecycle.durable-suspension.v1`, Basalt/UCAN, `prohibit_self_approval: true`) behind `cairn.verify_recipe`: `verified_derived` commits and `.text` early-cutoff commits skip `Approval` cleanly into `Merge`, while `irreducible_delta`, `fod_pinned_boundary`, and `.text`-changing `noble` commits durably suspend for non-self signed approval.
- **Typed Operations, Noble `pure-inet`, & Trellis Role Protocols**: Replace shell orchestration nodes with first-class typed Lattice Operation profiles (`mantle.vcs.replay`, `cairn.verify_recipe`, `egglog.saturate`, `noble.triple_kernel_check`, `chaoscontrol.explore`, `pure-inet`) and compile the multi-host Coordinator/Author/Verifier/Signer handshake as a Trellis Role Protocol.
- **Self-Deriving Workflows (`Cairn -> Lattice -> Mantle`)**: Close the `Cairn #12/#14 -> Lattice #26 -> Kiln #83` loop so `lattice workflow-intent compile` derives canonical execution DAGs directly from Cairn obligation graphs, with `lattice workflow-intent compare` gating owner readmission on any obligation drift.

## Impact

- **Upstream**: `OnixResearch/lattice/.cairn/changes/derive-world-lattice-fabric`, `OnixResearch/cairn` (`#12`/`#14`), `OnixResearch/choregraph`, `OnixResearch/noble-lang` (`pure-inet`).
- **Kiln Crates**: `crates/kiln-adapter-lattice`, `crates/kiln-adapter-cairn`, `crates/kiln-adapter-basalt`, `crates/kiln-review-service`, `crates/kiln-fleet`.
- **Dependencies**: Depends on `derive-world-lattice-wasm-memo`, `derive-world-noble-proof-commits`, `derive-world-campaign-frontier-fod`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave4-lattice-fabric.ncl` and `workflows/derive-world-master.ncl`.
